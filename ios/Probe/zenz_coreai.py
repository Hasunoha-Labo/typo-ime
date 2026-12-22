"""Converts a zenz-v3.2 GGUF file into the Core AI models the zenz probe runs ("Zenz on the
phone" in docs/experiments.md). For measurements only: nothing here ships in the keyboard.

    python -I ios/Probe/zenz_coreai.py MODEL.gguf POOLS.json OUTDIR NAME

It writes OUTDIR/NAME-dyn.aimodel (tokens int32 [1, S], S from 1 to 64, to logits fp16
[1, S, 6000]) and OUTDIR/NAME-b8.aimodel (tokens int32 [8, 48] to logits fp16 [8, 48, 6000]).
First it checks the PyTorch model's scores of the first 120 pools of POOLS.json (from
`typo-ime rescore --bench --pools-out`) against llama.cpp's, in fp32 and in fp16.

zenz-v3.2 is published only as GGUF, so the weights are dequantized with gguf-py into a
PyTorch GPT-2. Run with these versions, which are not dependencies of the keyboard:
Python 3.12.12, torch 2.13.0, coreai-torch 0.4.3 (with coreai-core 1.0.0b3), gguf 0.19.0
and numpy 2.4.6, for example in a uv environment:

    uv venv --python 3.12 VENV
    uv pip install --python VENV torch==2.13.0 coreai-torch==0.4.3 gguf==0.19.0 numpy==2.4.6
"""

import json
import sys
from pathlib import Path

import gguf
import numpy as np
import torch
import torch.nn.functional as F
from torch import nn


def load_gguf(path):
    r = gguf.GGUFReader(path)
    meta = {}
    for k, v in r.fields.items():
        if k.startswith("gpt2."):
            meta[k[5:]] = v.contents()
    w = {}
    for t in r.tensors:
        a = gguf.quants.dequantize(t.data, t.tensor_type)
        w[t.name] = torch.from_numpy(np.ascontiguousarray(a, dtype=np.float32))
    return meta, w


class Block(nn.Module):
    def __init__(self, d, h, ff, eps):
        super().__init__()
        self.h = h
        self.ln1 = nn.LayerNorm(d, eps=eps)
        self.qkv = nn.Linear(d, 3 * d)
        self.proj = nn.Linear(d, d)
        self.ln2 = nn.LayerNorm(d, eps=eps)
        self.up = nn.Linear(d, ff)
        self.down = nn.Linear(ff, d)

    def forward(self, x):
        b, s, d = x.shape
        q, k, v = self.qkv(self.ln1(x)).split(d, dim=-1)
        q = q.view(b, s, self.h, d // self.h).transpose(1, 2)
        k = k.view(b, s, self.h, d // self.h).transpose(1, 2)
        v = v.view(b, s, self.h, d // self.h).transpose(1, 2)
        a = F.scaled_dot_product_attention(q, k, v, is_causal=True)
        x = x + self.proj(a.transpose(1, 2).reshape(b, s, d))
        return x + self.down(F.gelu(self.up(self.ln2(x)), approximate="tanh"))


class GPT2(nn.Module):
    def __init__(self, meta, vocab):
        super().__init__()
        d, h = int(meta["embedding_length"]), int(meta["attention.head_count"])
        ff, eps = int(meta["feed_forward_length"]), float(meta["attention.layer_norm_epsilon"])
        self.wte = nn.Embedding(vocab, d)
        self.wpe = nn.Embedding(int(meta["context_length"]), d)
        self.blocks = nn.ModuleList(Block(d, h, ff, eps) for _ in range(int(meta["block_count"])))
        self.ln_f = nn.LayerNorm(d, eps=eps)
        self.head = nn.Linear(d, vocab, bias=False)

    def forward(self, tokens):
        s = tokens.shape[1]
        pos = torch.arange(s, dtype=torch.int64).unsqueeze(0)
        x = self.wte(tokens.to(torch.int64)) + self.wpe(pos)
        for blk in self.blocks:
            x = blk(x)
        return self.head(self.ln_f(x))


def build(path):
    meta, w = load_gguf(path)
    vocab = w["token_embd.weight"].shape[0]
    m = GPT2(meta, vocab)
    sd = {
        "wte.weight": w["token_embd.weight"],
        "wpe.weight": w["position_embd.weight"],
        "ln_f.weight": w["output_norm.weight"],
        "ln_f.bias": w["output_norm.bias"],
        "head.weight": w.get("output.weight", w["token_embd.weight"]),
    }
    names = {
        "ln1": "attn_norm",
        "qkv": "attn_qkv",
        "proj": "attn_output",
        "ln2": "ffn_norm",
        "up": "ffn_up",
        "down": "ffn_down",
    }
    for i in range(len(m.blocks)):
        for ours, theirs in names.items():
            sd[f"blocks.{i}.{ours}.weight"] = w[f"blk.{i}.{theirs}.weight"]
            sd[f"blocks.{i}.{ours}.bias"] = w[f"blk.{i}.{theirs}.bias"]
    m.load_state_dict(sd)
    return m.eval(), meta, vocab


@torch.no_grad()
def check(model, pools, dtype, limit=120):
    """The absolute differences from llama.cpp's score of each conversion, and in how many pools
    both pick the same best top8 conversion."""
    model = model.to(dtype)
    diffs, same = [], 0
    for p in pools[:limit]:
        scores = []
        for c in p["candidates"]:
            seq = torch.tensor([p["prompt"] + c["tokens"][:-1]], dtype=torch.int32)
            lp = torch.log_softmax(model(seq).float(), dim=-1)[0]
            start = len(p["prompt"]) - 1
            scores.append(sum(lp[start + j, t].item() for j, t in enumerate(c["tokens"])))
        diffs += [abs(s - c["score"]) for s, c in zip(scores, p["candidates"])]
        top8 = [i for i, c in enumerate(p["candidates"]) if c["top8"]]
        ours = max(top8, key=lambda i: scores[i])
        theirs = max(top8, key=lambda i: p["candidates"][i]["score"])
        same += ours == theirs
    model.float()
    return sorted(diffs), same, min(limit, len(pools))


def export(model, out, dynamic):
    import coreai_torch
    from coreai_torch import TorchConverter

    model = model.half().eval()
    if dynamic:
        s = torch.export.Dim("seq", min=1, max=64)
        example = (torch.zeros((1, 16), dtype=torch.int32),)
        ep = torch.export.export(model, example, dynamic_shapes=({1: s},))
    else:
        example = (torch.zeros((8, 48), dtype=torch.int32),)
        ep = torch.export.export(model, example)
    ep = ep.run_decompositions(coreai_torch.get_decomp_table())
    converter = TorchConverter().add_exported_program(
        ep, input_names=["tokens"], output_names=["logits"]
    )
    converter.to_coreai().save_asset(Path(out))
    model.float()


def main():
    path, pools_path, outdir, name = sys.argv[1:5]
    pools = json.load(open(pools_path))["pools"]
    model, meta, vocab = build(path)
    shape = {k: meta[k] for k in ("block_count", "embedding_length", "attention.head_count")}
    params = sum(p.numel() for p in model.parameters())
    print(name, shape, "vocab", vocab, "params", params)
    for dtype in (torch.float32, torch.float16):
        diffs, same, n = check(model, pools, dtype)
        at = lambda q: diffs[round((len(diffs) - 1) * q)]
        print(
            f"  torch {dtype}: |score - llama.cpp| over {len(diffs)} conversions of {n} pools:"
            f" median {at(0.5):.3f}, p90 {at(0.9):.3f}, max {diffs[-1]:.3f} nats;"
            f" same best top8 in {same}"
        )
    Path(outdir).mkdir(parents=True, exist_ok=True)
    for dynamic, suffix in ((True, "dyn"), (False, "b8")):
        out = Path(outdir) / f"{name}-{suffix}.aimodel"
        export(model, out, dynamic)
        size = sum(f.stat().st_size for f in out.rglob("*") if f.is_file())
        print(f"  wrote {out} ({size / 1e6:.1f} MB)")


if __name__ == "__main__":
    main()
