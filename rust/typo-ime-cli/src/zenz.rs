//! zenz-v3.2, the GPT-2 kana-kanji model of azooKey's Zenzai, through llama.cpp. The
//! prompt is Zenzai's v3 candidate evaluation one: `\u{EE00}` and the reading in katakana, then
//! `\u{EE01}` and the conversion, which ends with the end-of-sequence token.

use std::num::NonZeroU32;
use std::path::Path;

use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::params::kv_overrides::ParamOverrideValue;
use llama_cpp_2::token::LlamaToken;
use llama_cpp_2::{LlamaBackendDeviceType, list_llama_ggml_backend_devices};

use crate::data::Result;
use crate::rescore::{Entry, Scorer, katakana};

const INPUT: char = '\u{EE00}';
const OUTPUT: char = '\u{EE01}';
const CONTEXT: char = '\u{EE02}';

/// Sequences one batched call holds besides the prompt's.
const SEQUENCES: usize = 15;

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub threads: i32,
    /// Bounds the KV cache and a decode call: the prompt and the longest candidate, or with
    /// `batched` the prompt and the candidates of one call.
    pub n_ctx: u32,
    /// llama.cpp splits a call into pieces of this many tokens, n_ctx when None.
    pub n_ubatch: Option<u32>,
    /// Score a pool in one decode call, each candidate in its own sequence after the shared
    /// prompt, instead of one call per candidate.
    pub batched: bool,
    /// Every layer on Metal.
    pub gpu: bool,
}

pub struct Zenz {
    name: String,
    model: &'static LlamaModel,
    ctx: LlamaContext<'static>,
    batch: LlamaBatch<'static>,
    n_ctx: usize,
    eos: LlamaToken,
    /// Score a pool in one decode call, each candidate in its own sequence after the shared
    /// prompt, instead of one call per candidate.
    pub batched: bool,
    /// Text before the conversion, as Zenzai passes the 20 characters before the cursor.
    pub left: Option<String>,
}

fn log_softmax_at(logits: &[f32], token: LlamaToken) -> f64 {
    let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let sum: f64 = logits.iter().map(|&l| f64::from(l - max).exp()).sum();
    f64::from(logits[token.0 as usize] - max) - sum.ln()
}

/// The token zenz ends a conversion with. The files' eos_token_id names `<s>`, one off.
fn end_token(model: &LlamaModel) -> LlamaToken {
    let vocab = model.vocab();
    (0..vocab.n_tokens())
        .map(LlamaToken)
        .find(|&t| vocab.text(t).is_some_and(|text| text.to_bytes() == b"</s>"))
        .unwrap_or_else(|| vocab.eos())
}

impl Zenz {
    pub fn open(path: &Path, options: &Options) -> Result<Zenz> {
        let Options {
            threads,
            n_ctx,
            n_ubatch,
            batched,
            gpu,
        } = *options;
        let backend: &'static LlamaBackend = Box::leak(Box::new(LlamaBackend::init()?));
        let devices: Vec<usize> = list_llama_ggml_backend_devices()
            .into_iter()
            .filter(|d| gpu || d.device_type == LlamaBackendDeviceType::Cpu)
            .map(|d| d.index)
            .collect();
        // Without gpu only the CPU, as a keyboard extension was assumed to need; the Mac build
        // would otherwise use Metal.
        let mut params = std::pin::pin!(
            LlamaModelParams::default()
                .with_n_gpu_layers(if gpu { u32::MAX } else { 0 })
                .with_devices(&devices)?
        );
        // The files name a pre-tokenizer only azooKey's fork of llama.cpp knows. The fork splits
        // it with GPT-2's expression, which upstream calls gpt-2.
        let mut pre = [0 as std::os::raw::c_char; 128];
        for (i, b) in b"gpt-2".iter().enumerate() {
            pre[i] = *b as std::os::raw::c_char;
        }
        params
            .as_mut()
            .append_kv_override(c"tokenizer.ggml.pre", ParamOverrideValue::Str(pre));
        let model: &'static LlamaModel = Box::leak(Box::new(LlamaModel::load_from_file(
            backend, path, &params,
        )?));
        let ctx_params = LlamaContextParams::default()
            .with_n_ctx(NonZeroU32::new(n_ctx))
            .with_n_batch(n_ctx)
            .with_n_ubatch(n_ubatch.unwrap_or(n_ctx).min(n_ctx))
            .with_n_seq_max(if batched { SEQUENCES as u32 + 1 } else { 1 })
            // Copying the prompt's cache to other sequences needs one buffer for all of them.
            .with_kv_unified(batched)
            .with_n_threads(threads)
            .with_n_threads_batch(threads)
            .with_offload_kqv(gpu);
        let ctx = model.new_context(backend, ctx_params)?;
        Ok(Zenz {
            name: format!(
                "zenz:{}",
                path.file_stem().and_then(|s| s.to_str()).unwrap_or("model")
            ),
            eos: end_token(model),
            model,
            ctx,
            batch: LlamaBatch::new(
                n_ctx as usize,
                if batched { SEQUENCES as i32 + 1 } else { 1 },
            ),
            n_ctx: n_ctx as usize,
            batched,
            left: None,
        })
    }

    /// Spaces become ideographic ones and newlines go, as Zenzai feeds its tokenizer.
    fn tokens(&self, text: &str, special: bool) -> Vec<LlamaToken> {
        let text = text.replace(' ', "\u{3000}").replace('\n', "");
        self.model.vocab().tokenize(text.as_bytes(), special, false)
    }

    pub fn prompt(&self, reading: &str) -> String {
        let mut prompt = String::new();
        if let Some(left) = self.left.as_deref().filter(|l| !l.is_empty()) {
            prompt.push(CONTEXT);
            prompt.extend(
                left.chars()
                    .rev()
                    .take(20)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev(),
            );
        }
        prompt.push(INPUT);
        prompt.push_str(&katakana(reading));
        prompt.push(OUTPUT);
        prompt
    }

    pub fn prompt_tokens(&self, reading: &str) -> Vec<LlamaToken> {
        self.tokens(&self.prompt(reading), true)
    }

    /// The tokens a conversion is scored over: its own and the end-of-sequence token.
    pub fn surface_tokens(&self, surface: &str) -> Vec<LlamaToken> {
        let mut toks = self.tokens(surface, false);
        toks.push(self.eos);
        toks
    }

    /// Decodes the prompt into sequence 0 and returns the log-probabilities after it.
    fn start(&mut self, prompt: &[LlamaToken]) -> Result<Vec<f32>> {
        self.ctx.clear_kv_cache();
        self.batch.clear();
        for (i, &t) in prompt.iter().enumerate() {
            self.batch.add(t, i as i32, &[0], i + 1 == prompt.len())?;
        }
        self.ctx.decode(&mut self.batch)?;
        Ok(self.ctx.get_logits_ith(prompt.len() as i32 - 1).to_vec())
    }

    /// Each surface's log-probability with the end-of-sequence token, one decode call per
    /// surface after the shared prompt.
    fn score_each(&mut self, prompt: &[LlamaToken], surfaces: &[&str]) -> Result<Vec<f64>> {
        let after_prompt = self.start(prompt)?;
        let p = prompt.len();
        let mut out = Vec::with_capacity(surfaces.len());
        for surface in surfaces {
            let toks = self.surface_tokens(surface);
            let mut lp = log_softmax_at(&after_prompt, toks[0]);
            if toks.len() > 1 {
                self.ctx.kv_cache_seq_rm(0, Some(p as u32), None)?;
                self.batch.clear();
                for (j, &t) in toks[..toks.len() - 1].iter().enumerate() {
                    self.batch.add(t, (p + j) as i32, &[0], true)?;
                }
                self.ctx.decode(&mut self.batch)?;
                for j in 0..toks.len() - 1 {
                    lp += log_softmax_at(self.ctx.get_logits_ith(j as i32), toks[j + 1]);
                }
            }
            out.push(lp);
        }
        Ok(out)
    }

    /// The same in one decode call: the prompt's cache is copied to one sequence per surface.
    fn score_batched(&mut self, prompt: &[LlamaToken], surfaces: &[&str]) -> Result<Vec<f64>> {
        let after_prompt = self.start(prompt)?;
        let p = prompt.len();
        let mut all: Vec<Vec<LlamaToken>> = Vec::new();
        for surface in surfaces {
            all.push(self.surface_tokens(surface));
        }
        let mut out = vec![0.0; surfaces.len()];
        // As many candidates per call as the context holds next to the prompt.
        let mut chunks: Vec<Vec<usize>> = Vec::new();
        let mut used = p;
        for (i, toks) in all.iter().enumerate() {
            let need = toks.len() - 1;
            let full = chunks
                .last()
                .is_none_or(|c| c.len() == SEQUENCES || used + need > self.n_ctx);
            if full {
                chunks.push(Vec::new());
                used = p;
            }
            used += need;
            chunks.last_mut().expect("a chunk").push(i);
        }
        for chunk in &chunks {
            self.ctx.kv_cache_seq_rm(0, Some(p as u32), None)?;
            for slot in 0..chunk.len() {
                let seq = slot as u32 + 1;
                self.ctx.clear_kv_cache_seq(Some(seq), None, None)?;
                self.ctx
                    .copy_kv_cache_seq(0, seq as i32, None, Some(p as u32))?;
            }
            self.batch.clear();
            let mut index: Vec<(usize, usize)> = Vec::new();
            for (slot, &i) in chunk.iter().enumerate() {
                let seq = slot as i32 + 1;
                let toks = &all[i];
                for (j, &t) in toks[..toks.len() - 1].iter().enumerate() {
                    self.batch.add(t, (p + j) as i32, &[seq], true)?;
                    index.push((i, j));
                }
            }
            if self.batch.n_tokens() > 0 {
                self.ctx.decode(&mut self.batch)?;
            }
            for &i in chunk {
                out[i] = log_softmax_at(&after_prompt, all[i][0]);
            }
            for (b, &(i, j)) in index.iter().enumerate() {
                out[i] += log_softmax_at(self.ctx.get_logits_ith(b as i32), all[i][j + 1]);
            }
        }
        Ok(out)
    }

    /// Zenzai's own conversion of the reading, decoded greedily.
    pub fn greedy(&mut self, reading: &str, max: usize) -> Result<String> {
        let prompt = self.prompt_tokens(reading);
        let mut logits = self.start(&prompt)?;
        let mut pos = prompt.len();
        let mut out: Vec<u8> = Vec::new();
        for _ in 0..max {
            let best = logits
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .map(|(i, _)| LlamaToken(i as i32))
                .ok_or("no logits")?;
            if best == self.eos {
                break;
            }
            out.extend(self.model.vocab().token_to_piece(best, false, None));
            self.batch.clear();
            self.batch.add(best, pos as i32, &[0], true)?;
            self.ctx.decode(&mut self.batch)?;
            logits = self.ctx.get_logits_ith(0).to_vec();
            pos += 1;
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
}

impl Scorer for Zenz {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn score(&mut self, reading: &str, pool: &[Entry]) -> Result<Vec<f64>> {
        let prompt = self.prompt_tokens(reading);
        let surfaces: Vec<&str> = pool.iter().map(|e| e.surface.as_str()).collect();
        if self.batched {
            self.score_batched(&prompt, &surfaces)
        } else {
            self.score_each(&prompt, &surfaces)
        }
    }
}
