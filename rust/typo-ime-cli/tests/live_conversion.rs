//! Dev-only probe of the final text carried in the keyboard's per-key reply.

use serde_json::json;
use typo_ime::english::English;
use typo_ime::learning::{Pos, pos};
use typo_ime::{DecodeResult, Decoder, DecoderParams};
use typo_ime_cli::data;

fn bunsetsu_ends(result: &DecodeResult) -> Vec<usize> {
    let mut ends = Vec::new();
    let mut at = 0;
    let mut before = None;
    if let Some(candidate) = result.top().or(result.baseline.as_ref()) {
        for word in &candidate.segments {
            if let Some(before) = before
                && pos(before) != Pos::Prefix
                && matches!(pos(word.lid), Pos::Content | Pos::Prefix)
            {
                ends.push(at);
            }
            at += word.surface.chars().count();
            before = Some(word.rid);
        }
    }
    ends.push(result.commit_text().chars().count());
    ends
}

#[test]
#[ignore = "measures every prefix of the dev split"]
fn dev_live_stability() {
    let root = data::root();
    let english = data::english_dir(&root);
    let english = English::open(
        &english.join(data::ENGLISH_WORDS),
        &english.join(data::ENGLISH_LETTERS_WITHIN),
    )
    .unwrap();
    let decoder = Decoder::new(
        data::open_lexicon(&root).unwrap().into(),
        DecoderParams {
            left_context: true,
            ..DecoderParams::default()
        },
    )
    .with_english(Some(english.into()));
    for sample in data::load_samples(&data::synthetic_path(&root), "dev").unwrap() {
        let mut before = DecodeResult {
            preedit: String::new(),
            pending: String::new(),
            baseline: None,
            candidates: Vec::new(),
            auto_apply: false,
            tail_rival_gap: None,
        };
        for n in 1..=sample.keys.len() {
            let after = decoder.decode(&sample.keys[..n], true, 8).unwrap();
            let old = before.commit_text();
            let new = after.commit_text();
            let same = old
                .chars()
                .zip(new.chars())
                .take_while(|(a, b)| a == b)
                .count();
            let affected = old.chars().count() - same;
            let ends = bunsetsu_ends(&before);
            assert!(ends.windows(2).all(|w| w[0] <= w[1]));
            println!(
                "{}",
                json!({
                    "sample": sample.id, "kind": sample.kind, "key": n,
                    "typed": sample.keys[..n].iter().map(|k| k.key).collect::<String>(),
                    "before": old, "after": new, "bunsetsu": ends,
                    "affected": affected,
                    "before_last": ends.len() >= 2 && same < ends[ends.len()-2],
                    "first": same < ends[0],
                })
            );
            before = after;
        }
    }
}
