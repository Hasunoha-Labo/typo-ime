//! The decodes the parity fixture records: every dev sample as typed so far (final=false) and
//! committed (final=true), then every hand-written case, each with its result.
//!
//! eval/parity/python-dev.jsonl first held what the Python decoder gave for them before it was
//! removed, and holds the results of the last intended change since (docs/experiments.md has
//! both). A row whose non-final result equals its final one, auto_apply aside, is stored as
//! `{"id", "final": false, "as_final": true}`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use typo_ime::{Candidate, DecodeResult, Decoder, Keystroke};

use crate::data::{Result, cases_path, load_cases, load_samples, synthetic_path};

pub const LIMIT: usize = 8;

pub fn fixture_path(root: &Path) -> PathBuf {
    root.join("eval/parity/python-dev.jsonl")
}

pub struct Input {
    pub id: String,
    pub keys: Vec<Keystroke>,
    pub final_: bool,
}

pub fn inputs(root: &Path) -> Result<Vec<Input>> {
    let mut inputs = Vec::new();
    for sample in load_samples(&synthetic_path(root), "dev")? {
        for final_ in [false, true] {
            inputs.push(Input {
                id: sample.id.clone(),
                keys: sample.keys.clone(),
                final_,
            });
        }
    }
    for (_, cases) in load_cases(&cases_path(root))? {
        for case in cases {
            inputs.push(Input {
                id: case.id.clone(),
                keys: case.keystrokes(),
                final_: case.final_,
            });
        }
    }
    Ok(inputs)
}

pub fn decode(decoder: &Decoder, input: &Input) -> Result<DecodeResult> {
    decoder
        .decode(&input.keys, input.final_, LIMIT)
        .map_err(|e| format!("{}: {e:?}", input.id).into())
}

/// A result in full, segments spelled out.
pub fn full_row(input: &Input, result: &DecodeResult) -> Value {
    let candidate = |c: &Candidate| {
        json!({
            "surface": c.surface,
            "reading": c.reading,
            "romaji": c.romaji,
            "cost": c.cost,
            "channel": c.channel,
            "segments": c.segments.iter()
                .map(|s| json!([s.surface, s.reading, s.romaji, s.observed, s.edited]))
                .collect::<Vec<_>>(),
        })
    };
    json!({
        "id": input.id,
        "final": input.final_,
        "preedit": result.preedit,
        "pending": result.pending,
        "auto_apply": result.auto_apply,
        "baseline": result.baseline.as_ref().map(candidate),
        "candidates": result.candidates.iter().map(candidate).collect::<Vec<_>>(),
    })
}

/// A result as the fixture stores it: segments by the length of each field, in characters.
pub fn compact_row(id: &str, final_: bool, result: &DecodeResult) -> Value {
    let len = |s: &str| s.chars().count();
    let candidate = |c: &Candidate| {
        json!([
            c.surface,
            c.reading,
            c.romaji,
            c.cost,
            c.channel,
            c.segments
                .iter()
                .map(|s| json!([
                    len(&s.surface),
                    len(&s.reading),
                    len(&s.romaji),
                    len(&s.observed),
                    u8::from(s.edited)
                ]))
                .collect::<Vec<_>>(),
        ])
    };
    json!({
        "id": id,
        "final": final_,
        "preedit": result.preedit,
        "pending": result.pending,
        "auto_apply": result.auto_apply,
        "baseline": result.baseline.as_ref().map(candidate),
        "candidates": result.candidates.iter().map(candidate).collect::<Vec<_>>(),
    })
}

/// The fixture's rows with every `as_final` row spelled out from its final row.
pub fn expand(rows: Vec<Value>) -> Result<Vec<Value>> {
    let mut expanded = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        if row.get("as_final").and_then(Value::as_bool) != Some(true) {
            expanded.push(row.clone());
            continue;
        }
        let id = &row["id"];
        let final_row = rows
            .get(i + 1)
            .filter(|next| &next["id"] == id && next["final"] == json!(true))
            .ok_or_else(|| format!("{id}: an as_final row must precede its final row"))?;
        let mut copy = final_row.clone();
        copy["final"] = json!(false);
        copy["auto_apply"] = json!(false);
        expanded.push(copy);
    }
    Ok(expanded)
}

/// Rows the other way: a non-final row that only repeats the next, final one shrinks.
pub fn shrink(rows: Vec<Value>) -> Vec<Value> {
    let mut out = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        let next = rows.get(i + 1);
        let same = row["final"] == json!(false)
            && next.is_some_and(|next| {
                next["id"] == row["id"] && next["final"] == json!(true) && {
                    let mut a = row.clone();
                    let mut b = next.clone();
                    for v in [&mut a, &mut b] {
                        v["final"] = json!(null);
                        v["auto_apply"] = json!(null);
                    }
                    a == b
                }
            });
        out.push(if same {
            json!({"id": row["id"], "final": false, "as_final": true})
        } else {
            row.clone()
        });
    }
    out
}
