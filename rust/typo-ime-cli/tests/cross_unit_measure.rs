//! On/off evidence for the cross-unit search, over an explicitly supplied evaluation set.

use serde::Deserialize;
use serde_json::{Value, json};
use std::fs::File;
use std::hint::black_box;
use std::io::{BufRead, BufReader};
use std::time::Instant;
use typo_ime::romaji::default_table;
use typo_ime::{DecodeResult, Decoder, DecoderParams, Keystroke, keystrokes};
use typo_ime_cli::{data, eval};

#[derive(Deserialize)]
struct Input {
    set: String,
    group: String,
    id: String,
    fold: usize,
    keys: String,
    taps: Vec<(char, Option<f64>, Option<f64>)>,
    expected: String,
    intended_keys: String,
    edits: Vec<data::Edit>,
}

impl Input {
    fn strokes(&self) -> Vec<Keystroke> {
        self.taps
            .iter()
            .map(|&(key, x, y)| Keystroke { key, x, y })
            .collect()
    }
}

fn inputs() -> data::Result<Vec<Input>> {
    let path = std::env::var("CROSS_UNIT_INPUTS")?;
    BufReader::new(File::open(path)?)
        .lines()
        .map(|line| Ok(serde_json::from_str::<Input>(&line?)?))
        .collect()
}

fn decoders() -> data::Result<[Decoder; 2]> {
    let base = data::open_decoder(&data::root(), DecoderParams::default(), None)?;
    Ok([false, true].map(|cross_unit_transposition| {
        base.with_params(DecoderParams {
            cross_unit_transposition,
            ..DecoderParams::default()
        })
    }))
}

fn summary(r: &DecodeResult, append_pending: bool) -> Value {
    let strip: Vec<_> = r
        .candidates
        .iter()
        .map(|c| {
            let pending = if append_pending && !c.english {
                r.pending.as_str()
            } else {
                ""
            };
            (
                format!("{}{pending}", c.reading),
                format!("{}{pending}", c.surface),
                c.corrected,
            )
        })
        .collect();
    json!({"strip":strip,"fallback":r.preedit,"pending":r.pending,"auto":r.auto_apply})
}

fn reference(d: &Decoder, s: &Input) -> Option<Value> {
    let composed = default_table().compose(&s.intended_keys, true);
    let seams: Vec<_> = s
        .edits
        .iter()
        .filter(|e| {
            e.kind == "transposition" && composed.chunks.iter().any(|c| c.start == e.pos + 1)
        })
        .map(|e| e.pos + 1)
        .collect();
    if seams.is_empty() {
        return None;
    }
    let clean = d.decode(&keystrokes(&s.intended_keys), true, 8).unwrap();
    let boundaries: Vec<Vec<usize>> = clean
        .candidates
        .iter()
        .filter(|c| !c.corrected && c.reading == s.expected)
        .map(|c| {
            c.segments
                .iter()
                .scan(0, |at, x| {
                    *at += x.observed.chars().count();
                    Some(*at)
                })
                .collect()
        })
        .collect();
    Some(json!({"seams":seams,"reference_word_ends":boundaries}))
}

#[test]
#[ignore = "Pairs current and cross-unit decodes over the dev-only evidence inputs"]
fn measure_cross_unit_effects() -> data::Result<()> {
    let ds = decoders()?;
    for s in inputs()? {
        let strokes = s.strokes();
        let only_prefix = s.set == "prefix";
        let modes = [false, true].map(|final_| {
            ds.each_ref()
                .map(|d| summary(&d.decode(&strokes, final_, 8).unwrap(), !final_))
        });
        if matches!(s.set.as_str(), "prefix" | "dev_clean") {
            for [off, on] in &modes {
                assert_eq!(off["strip"][0], on["strip"][0], "{} {}", s.id, s.keys);
            }
        }
        println!(
            "{}",
            json!({"set":s.set,"group":s.group,"id":s.id,"keys":s.keys,
            "fold":s.fold,"expected":s.expected,"has_transposition":s.edits.iter().any(|e|e.kind=="transposition"),
            "partial":modes[0],"final":modes[1],
            "word_reference":if only_prefix {None} else {reference(&ds[0],&s)} })
        );
    }
    Ok(())
}

#[test]
#[ignore = "Compares the heads and expected outcomes of the handwritten cases"]
fn measure_handwritten_transposition() -> data::Result<()> {
    use data::CaseKind;
    let ds = decoders()?;
    for (kind, cases) in data::load_cases(&data::cases_path(&data::root()))? {
        for case in cases {
            let strokes = case.keystrokes();
            let modes = ds.each_ref().map(|d| {
                let r = d.decode(&strokes, case.final_, 8).unwrap();
                let score = eval::check_case(kind, &case, &r);
                let first = match kind {
                    CaseKind::Ambiguous => None,
                    CaseKind::English | CaseKind::EnglishTypo | CaseKind::Deliberate => {
                        score.surface_top1
                    }
                    _ => score.top1,
                };
                json!({"first":first,"pass":score.pass,"decode":summary(&r,false)})
            });
            println!(
                "{}",
                json!({"class":kind.name(),"id":case.id,"keys":case.keys,
                "final":case.final_,"results":modes})
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "Alternates release decode measurements by fold, length and finality"]
fn time_cross_unit_effects() -> data::Result<()> {
    let ds = decoders()?;
    let ds = ds.each_ref();
    let samples: Vec<_> = inputs()?
        .into_iter()
        .filter(|r| r.set == "dev_slip")
        .collect();
    for n in [10, 20, 30] {
        for fold in [0, 1] {
            let by_len: Vec<_> = samples
                .iter()
                .filter(|r| r.fold == fold && r.taps.len() >= n)
                .collect();
            let selected: Vec<_> = by_len.iter().step_by((by_len.len() / 24).max(1)).collect();
            for d in ds {
                for final_ in [false, true] {
                    let s = selected[0].strokes();
                    assert!(!d.decode(&s[..n], final_, 8).unwrap().preedit.is_empty());
                }
            }
            for round in 0..5 {
                for (i, s) in selected.iter().enumerate() {
                    let s_taps = s.strokes();
                    for final_ in [false, true] {
                        for enabled in [(round + i) % 2, (round + i + 1) % 2] {
                            let start = Instant::now();
                            let r = black_box(ds[enabled].decode(&s_taps[..n], final_, 8).unwrap());
                            let ns = start.elapsed().as_nanos();
                            println!(
                                "{}",
                                json!({"round":round,"id":s.id,"n":n,"fold":fold,"final":final_,
                                "enabled":enabled,"ns":ns,"text":r.commit_text()})
                            );
                        }
                    }
                }
            }
        }
    }
    Ok(())
}
