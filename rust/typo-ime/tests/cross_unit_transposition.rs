use std::fs;
use std::sync::Arc;

use typo_ime::lexicon::{CORE_COST, UNKNOWN_ID, build};
use typo_ime::romaji::default_table;
use typo_ime::{Decoder, DecoderParams, Lexicon, keystrokes};

fn generated_words() -> Vec<String> {
    let units = ["ka", "shi", "u", "rya", "te", "fu", "mya", "e", "-"];
    let mut words = Vec::new();
    for i in 0..units.len() {
        let ordinary = format!(
            "{}{}{}",
            units[i],
            units[(i + 3) % units.len()],
            units[(i + 5) % units.len()]
        );
        words.push(format!("{ordinary}n"));
        words.push(ordinary);
        words.push(format!("{}{}", units[i], units[(i + 3) % units.len()]));
    }
    words
}

fn fixture(words: &[String], name: &str) -> Arc<Lexicon> {
    let dir = std::env::temp_dir().join(format!(
        "typo-cross-unit-fixture-{}-{name}",
        std::process::id()
    ));
    fs::create_dir(&dir).unwrap();
    let dictionary: String = words
        .iter()
        .map(|keys| {
            let reading = default_table().compose(keys, true).display();
            format!("{reading}\t0\t0\t0\t{reading}\n")
        })
        .collect();
    let side = usize::from(UNKNOWN_ID) + 1;
    let connection = format!("{side}\n{}", "0\n".repeat(side * side));
    fs::write(dir.join("dictionary00.txt"), dictionary).unwrap();
    fs::write(dir.join("connection_single_column.txt"), connection).unwrap();
    let output = dir.join("fixture.tlex");
    build(&dir, &output, 1, CORE_COST).unwrap();
    let lexicon = Lexicon::open(&output).unwrap();
    fs::remove_dir_all(dir).unwrap();
    Arc::new(lexicon)
}

#[test]
fn swapping_any_distinct_keys_across_generated_units_costs_one_edit() {
    let words = generated_words();
    let lexicon = fixture(&words, "swaps");
    for probability in [0.03_f64, 0.11] {
        let price = -probability.ln();
        let settings = DecoderParams {
            cross_unit_transposition: true,
            english: false,
            p_transpose: probability,
            p_delete: 0.0001,
            p_insert: 0.0001,
            p_insert_far: 0.0001,
            sigma_x: 0.02,
            sigma_y: 0.02,
            tail_weight: 0.0,
            max_word_edits: 1,
            max_unit_cost: price,
            max_word_channel: price,
            ..DecoderParams::default()
        };
        let with_swap = Decoder::new(lexicon.clone(), settings.clone());
        let without_swap = with_swap.with_params(DecoderParams {
            cross_unit_transposition: false,
            ..settings
        });
        let protected = with_swap.with_params(DecoderParams {
            rival_margin: i64::MAX,
            extended_completion: true,
            protect_drawn_out: true,
            ..with_swap.params().clone()
        });
        let mut exercised = (0, 0, 0);
        let mut kana_valid = 0;
        let mut lengths = std::collections::BTreeSet::new();
        for intended in &words {
            let composer = default_table();
            let units = composer.compose(intended, true).chunks;
            let intended_reading = composer.compose(intended, true).display();
            lengths.insert(units.len());
            let intact = keystrokes(intended);
            for final_ in [false, true] {
                let sample = |decoder: &Decoder| decoder.decode(&intact, final_, 8).unwrap();
                assert_eq!(
                    sample(&with_swap).top(),
                    sample(&without_swap).top(),
                    "{intended}"
                );
            }
            for unit in &units[1..] {
                let mut swap: Vec<_> = intended.chars().collect();
                let i = unit.start;
                if swap[i - 1] == swap[i] {
                    continue;
                }
                swap.swap(i - 1, i);
                let typed: String = swap.into_iter().collect();
                let keys = keystrokes(&typed);
                let observed = composer.compose(&typed, true).display();
                if observed.chars().all(typo_ime::romaji::is_kana_char) {
                    let gated = protected.decode(&keys, true, 8).unwrap();
                    assert_eq!(gated.top().unwrap().reading, observed, "{typed}");
                    assert!(!gated.top().unwrap().corrected, "{typed}");
                    kana_valid += 1;
                }
                for final_ in [false, true] {
                    let result = with_swap.decode(&keys, final_, 8).unwrap();
                    let corrected = result
                        .candidates
                        .iter()
                        .find(|c| c.reading == intended_reading && c.corrected);
                    if intended.ends_with('n') {
                        if unit.end == intended.len() {
                            assert!(corrected.is_none(), "{typed} -> {intended}");
                            exercised.2 += 1;
                            continue;
                        }
                        if !final_ {
                            continue;
                        }
                    }
                    if !final_ && !result.pending.is_empty() {
                        continue;
                    }
                    let candidate = corrected
                        .unwrap_or_else(|| panic!("{typed} -> {intended}; final={final_}"));
                    assert!(
                        (candidate.channel - price).abs() < 0.00051,
                        "{typed}: {}",
                        candidate.channel
                    );
                    let previous = without_swap.decode(&keys, final_, 8).unwrap();
                    assert!(
                        previous
                            .candidates
                            .iter()
                            .all(|c| c.reading != intended_reading),
                        "{typed}"
                    );
                    if final_ {
                        exercised.0 += 1;
                    } else {
                        exercised.1 += 1;
                    }
                }
            }
        }
        assert_eq!(lengths, [2, 3, 4].into_iter().collect());
        assert!(kana_valid > 0);
        assert!(
            exercised.0 >= 30 && exercised.1 >= 12 && exercised.2 >= 6,
            "coverage: {exercised:?}"
        );
    }
}

#[test]
fn a_drawn_out_reading_inside_a_correction_does_not_protect_its_end() {
    let intended: Vec<_> = ["k", "s", "m", "t"]
        .into_iter()
        .map(|onset| format!("{onset}aaa"))
        .collect();
    let lexicon = fixture(&intended, "ending");
    for cross_unit_transposition in [false, true] {
        let params = DecoderParams {
            cross_unit_transposition,
            english: false,
            ..DecoderParams::default()
        };
        let off = Decoder::new(lexicon.clone(), params.clone());
        let on = off.with_params(DecoderParams {
            protect_drawn_out: true,
            ..params
        });
        for word in &intended {
            let keys = &word[..word.len() - 1];
            let suffix = default_table().compose(keys, true).display();
            let typed = keystrokes(keys);
            let before = off.decode(&typed, true, 8).unwrap();
            let lead = before.top().unwrap();
            assert!(lead.corrected, "{keys}");
            assert!(lead.reading.contains(&suffix) && !lead.reading.ends_with(&suffix));
            let after = on.decode(&typed, true, 8).unwrap();
            assert_eq!(after.top(), before.baseline.as_ref(), "{keys}");
        }
    }
}
