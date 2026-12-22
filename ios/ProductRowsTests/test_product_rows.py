"""Exercise the JSONL executable with generated taps and independent processes."""

import itertools
import json
import random
import subprocess
import sys
import tempfile
import time
from pathlib import Path


SEED = 20261130
LEARNED = "採取テストの学習語"


def typing(sample_id, keys, live, before="", **options):
    taps = []
    for key in keys:
        if key.isupper():
            taps.append({"key": key.lower(), "shift": True})
        elif key == "。":
            taps.append({"key": key, "layer": "ja-numbers"})
        else:
            taps.append({"key": key})
    return {"id": sample_id, "before": before, "settings": {"live_conversion": live}, "taps": taps, **options}


def run(binary, typings):
    payload = b"".join(json.dumps(sample).encode() + b"\n" for sample in typings)
    output = subprocess.run([binary, "/dev/stdin"], input=payload, stdout=subprocess.PIPE, check=True).stdout
    groups = [(sample_id, list(lines)) for sample_id, lines in
              itertools.groupby(output.splitlines(), key=lambda line: json.loads(line)["id"])]
    assert [sample_id for sample_id, _ in groups] == [sample["id"] for sample in typings]
    return dict(groups)


def check_reading(reading, pending):
    if reading is None:
        assert pending is None
    else:
        assert type(reading) is str and type(pending) is str and pending in reading


def check_shape(sample, rows):
    assert len(rows) == len(sample["taps"]) + 1
    assert rows[0] == {
        "id": sample["id"], "prefix": 0, "before": sample["before"], "marked": "",
        "field": sample["before"], "field_reading": None, "field_reading_pending_romaji": None,
        "strip": [], "enter": {"text": "\n", "reading": None},
    }
    for prefix, row in enumerate(rows):
        assert row.keys() == rows[0].keys() and row["id"] == sample["id"]
        assert type(row["prefix"]) is int and row["prefix"] == prefix
        assert all(type(row[key]) is str for key in ("before", "marked", "field"))
        assert row["field"] == row["before"] + row["marked"]
        check_reading(row["field_reading"], row["field_reading_pending_romaji"])
        assert type(row["strip"]) is list
        for choice in row["strip"]:
            assert choice.keys() == {"text", "reading", "reading_pending_romaji", "enabled"}
            assert type(choice["text"]) is str and type(choice["enabled"]) is bool
            check_reading(choice["reading"], choice["reading_pending_romaji"])
        enter = row["enter"]
        assert enter.keys() == {"text", "reading"} and type(enter["text"]) is str
        assert enter["reading"] is None or type(enter["reading"]) is str
        if prefix:
            previous = rows[prefix - 1]
            after_symbol = prefix >= 2 and sample["taps"][prefix - 2]["key"] == "。"
            if sample["settings"]["live_conversion"] and after_symbol:
                assert row["before"] == previous["before"] + previous["enter"]["text"]
            else:
                assert row["before"] == previous["before"]


def check(binary, learning):
    rng = random.Random(SEED)
    samples = []
    for live in (False, True):
        samples.extend([
            typing(f"learned-{live}", "kan", live, learning=str(learning)),
            typing(f"clean-{live}", "kan", live),
            typing(f"symbol-{live}", rng.choice(("ka", "ko", "sa")) + "。na", live, "既存。"),
        ])
    for index in range(12):
        keys = "".join(rng.choices(("ka", "na", "shi", "k", "Pdf", "n"), k=rng.randint(0, 3)))
        samples.append(typing(f"generated-{index}", keys, rng.choice((False, True)), rng.choice(("", "前。"))))
    samples.extend([typing("pending-english", "zoom", True), typing("pending-kana", "kak", True),
                    typing("pending-symbol-on", "k。", True), typing("pending-symbol-off", "k。", False),
                    typing("empty", "", False)])

    baseline = run(binary, samples)
    rows_by_id = {sample_id: [json.loads(line) for line in rows] for sample_id, rows in baseline.items()}
    for sample in samples:
        check_shape(sample, rows_by_id[sample["id"]])
    for live in (False, True):
        assert any(choice["text"] == LEARNED for choice in rows_by_id[f"learned-{live}"][-1]["strip"])
        assert all(choice["text"] != LEARNED for choice in rows_by_id[f"clean-{live}"][-1]["strip"])

    assert any(choice["reading_pending_romaji"] == "m" for choice in rows_by_id["pending-english"][-1]["strip"])
    assert rows_by_id["pending-kana"][-1]["field_reading_pending_romaji"] == ""
    assert rows_by_id["pending-symbol-on"][-1]["field_reading_pending_romaji"] == "k"
    for setting in ("on", "off"):
        strip = rows_by_id[f"pending-symbol-{setting}"][-1]["strip"]
        assert any(choice["reading"] == "k。" and choice["reading_pending_romaji"] == "k" for choice in strip)

    shuffled = rng.sample(samples, k=len(samples))
    assert shuffled != samples
    assert run(binary, shuffled) == baseline
    assert run(binary, shuffled[::2]) | run(binary, shuffled[1::2]) == baseline
    print(f"product-rows: seed={SEED} samples={len(samples)} rows={sum(map(len, baseline.values()))}, "
          "shape and byte equality passed (shuffled and split across two processes)")


def main():
    binary = Path(sys.argv[1]).resolve()
    learning = Path(tempfile.mkdtemp(prefix="product-rows-test-", dir=binary.parent))
    try:
        day = time.time_ns() // (86_400 * 10**9)
        fixture = learning / "learning.json"
        initial = json.dumps({"version": 1, "entries": [{
            "words": [[LEARNED, "かん", 1, 1, 0]], "needed": 10000, "count": 4, "used": day, "updated": day,
        }]}).encode()
        fixture.write_bytes(initial)
        check(binary, learning)
        sample = typing("commit-learned", "kan。a", True, learning=str(learning))
        rows = run(binary, [sample])[sample["id"]]
        assert json.loads(rows[-1])["before"] == LEARNED + "。"
        assert fixture.read_bytes() == initial, "replay wrote to learning.json"
    finally:
        subprocess.run(["/usr/bin/trash", "-s", learning], check=True)


if __name__ == "__main__":
    main()
