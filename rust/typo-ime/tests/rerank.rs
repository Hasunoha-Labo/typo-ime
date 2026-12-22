//! The rerank by a character n-gram, on the Mozc dictionary that `just lexicon` builds and small
//! models counted here.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use typo_ime::decoder::{rerank_choice, rerank_group};
use typo_ime::learning::{self, Memory};
use typo_ime::ngram::{self, NGram};
use typo_ime::{Candidate, DecodeResult, Decoder, DecoderParams, Lexicon, keystrokes};

const DAY: u32 = 20_380;

fn lexicon() -> Arc<Lexicon> {
    static LEXICON: OnceLock<Arc<Lexicon>> = OnceLock::new();
    LEXICON
        .get_or_init(|| {
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/lexicon/mozc.tlex");
            let lexicon = Lexicon::open(&path)
                .unwrap_or_else(|e| panic!("{}: {e}; run `just lexicon`", path.display()));
            Arc::new(lexicon)
        })
        .clone()
}

fn model(name: &str, sentences: &[&str]) -> Arc<NGram> {
    let path = std::env::temp_dir().join(format!("rerank-{}-{name}.tng", std::process::id()));
    ngram::build(sentences, 5, 1, [0; 32], &path).unwrap();
    Arc::new(NGram::open(&path).unwrap())
}

/// A model that has seen 漢字 and 帰る often and the decoder's own first choices never.
fn kanji_model() -> Arc<NGram> {
    static MODEL: OnceLock<Arc<NGram>> = OnceLock::new();
    MODEL
        .get_or_init(|| model("kanji", &["漢字", "漢字を書く", "漢字", "家に帰る", "帰る"]))
        .clone()
}

fn params(rerank: bool) -> DecoderParams {
    DecoderParams {
        rerank,
        rerank_lambda: 0.0,
        rerank_tau: 0.0,
        ..DecoderParams::default()
    }
}

fn decoder(rerank: bool) -> Decoder {
    Decoder::new(lexicon(), params(rerank)).with_ngram(Some(kanji_model()))
}

fn decode(decoder: &Decoder, keys: &str) -> DecodeResult {
    decoder.decode(&keystrokes(keys), true, 8).unwrap()
}

fn surfaces(result: &DecodeResult) -> Vec<&str> {
    result
        .candidates
        .iter()
        .map(|c| c.surface.as_str())
        .collect()
}

#[test]
fn the_rule_switches_only_past_its_margin() {
    let lm = [-10.0, -7.0, -6.0];
    let delta = [0, 700, 2100];
    assert_eq!(rerank_choice(&lm, &delta, 0.0, 0.0, 700.0), 2);
    // At lambda 1, 7.0 + 1 beats 6.0 + 3, a gain of 2 nats.
    assert_eq!(rerank_choice(&lm, &delta, 1.0, 1.9, 700.0), 1);
    assert_eq!(rerank_choice(&lm, &delta, 1.0, 2.0, 700.0), 0);
    assert_eq!(rerank_choice(&[-3.0, -3.0], &[0, 0], 0.0, 0.0, 700.0), 0);
}

#[test]
fn only_the_first_reading_is_reranked_and_it_stays_as_typed() {
    let off = decode(&decoder(false), "kanji");
    let on = decode(&decoder(true), "kanji");
    assert_eq!(surfaces(&off)[0], "感じ");
    assert_eq!(on.candidates[0].surface, "漢字");
    assert_eq!(on.candidates[0].reading, off.candidates[0].reading);
    assert_eq!(on.auto_apply, off.auto_apply);
    assert_eq!(on.baseline, off.baseline);
    // The two swap places, so the other readings keep their slots.
    let swapped = off
        .candidates
        .iter()
        .position(|c| c.surface == "漢字")
        .unwrap();
    let mut expected = surfaces(&off);
    expected.swap(0, swapped);
    assert_eq!(surfaces(&on), expected);
}

#[test]
fn a_correction_keeps_its_reading_and_its_gate() {
    let off = decode(&decoder(false), "yoroshikuonehaidmaus");
    let on = decode(&decoder(true), "yoroshikuonehaidmaus");
    assert!(off.auto_apply && on.auto_apply);
    assert_eq!(on.candidates[0].reading, off.candidates[0].reading);
}

#[test]
fn the_group_holds_the_first_reading_and_correction_in_a_strip_of_eight() {
    let result = decode(&decoder(false), "kanji");
    let group = rerank_group(&result.candidates, result.baseline.as_ref());
    assert_eq!(group[0], 0);
    for &i in &group {
        assert!(i < 8);
        assert_eq!(result.candidates[i].reading, "かんじ");
        assert!(!result.candidates[i].corrected);
    }
    assert!(group.len() >= 3, "{:?}", surfaces(&result));

    // A correction leading with the baseline past the eighth slot: the strip of eight shows the
    // baseline last, so the group stops at the seventh.
    let candidate = |surface: &str, reading: &str, corrected: bool| Candidate {
        surface: surface.into(),
        reading: reading.into(),
        romaji: String::new(),
        cost: 0,
        channel: 0.0,
        segments: Vec::new(),
        corrected,
        english: false,
        tail_completion: false,
    };
    let mut long: Vec<Candidate> = (0..10)
        .map(|i| candidate(&format!("x{i}"), "x", true))
        .collect();
    long.push(candidate("b", "b", false));
    let baseline = long[10].clone();
    assert_eq!(
        rerank_group(&long, Some(&baseline)),
        (0..7).collect::<Vec<_>>()
    );
    let mut short = long[..7].to_vec();
    short.push(baseline.clone());
    assert_eq!(
        rerank_group(&short, Some(&baseline)),
        (0..7).collect::<Vec<_>>()
    );
    long[3].corrected = false;
    assert_eq!(rerank_group(&long, Some(&baseline)), vec![0, 1, 2, 4, 5, 6]);
}

#[test]
fn copies_with_other_settings_or_learning_keep_the_model() {
    let on = decoder(true);
    let tuned = on.with_params(DecoderParams {
        scale: 701.0,
        ..on.params().clone()
    });
    let learned = on.with_learned(Memory::new().learned());
    for d in [&tuned, &learned] {
        assert!(d.ngram().is_some());
        assert_eq!(decode(d, "kanji").candidates[0].surface, "漢字");
    }
}

#[test]
fn without_a_model_nothing_moves() {
    let bare = Decoder::new(lexicon(), params(true));
    assert_eq!(decode(&bare, "kanji"), decode(&decoder(false), "kanji"));
}

#[test]
fn a_conversion_the_user_picked_is_never_moved_down() {
    let on = decoder(true);
    for (keys, picked) in [("kanji", "幹事"), ("kanji", "感じ"), ("kaeru", "変える")] {
        let shown = on.decode(&keystrokes(keys), false, 8).unwrap();
        let index = shown
            .candidates
            .iter()
            .position(|c| c.surface == picked)
            .unwrap_or_else(|| panic!("{picked} among {:?}", surfaces(&shown)));
        let mut memory = Memory::new();
        let pick = &learning::picks(&on, &shown)[index];
        assert!(memory.learn(pick, true, lexicon().as_ref(), DAY));
        let learned = on.with_learned(memory.learned());
        assert_eq!(decode(&learned, keys).candidates[0].surface, picked);
    }
}

#[test]
fn a_pick_of_what_the_rerank_moved_up_is_learned_to_come_first_by_cost() {
    let on = decoder(true);
    let shown = on.decode(&keystrokes("kanji"), false, 8).unwrap();
    assert_eq!(shown.candidates[0].surface, "漢字");
    let mut memory = Memory::new();
    let pick = &learning::picks(&on, &shown)[0];
    assert!(pick.gap > 0);
    assert!(memory.learn(pick, true, lexicon().as_ref(), DAY));
    let off = decoder(false).with_learned(memory.learned());
    assert_eq!(decode(&off, "kanji").candidates[0].surface, "漢字");
}
