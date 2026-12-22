use std::collections::{BTreeMap, BTreeSet};

use serde_json::json;
use typo_ime::english::English;
use typo_ime::lexicon::Entry;
use typo_ime::{Candidate, Decoder, DecoderParams, keystrokes};
use typo_ime_cli::data;
use typo_ime_cli::synth::{GenParams, Generator, Style};

fn decoder() -> Decoder {
    let root = data::root();
    let english = data::english_dir(&root);
    let english = English::open(
        &english.join(data::ENGLISH_WORDS),
        &english.join(data::ENGLISH_LETTERS_WITHIN),
    )
    .unwrap();
    Decoder::new(
        data::open_lexicon(&root).unwrap().into(),
        DecoderParams {
            left_context: true,
            ..DecoderParams::default()
        },
    )
    .with_english(Some(english.into()))
}

fn counters(d: &Decoder) -> BTreeMap<String, BTreeSet<String>> {
    let def = std::fs::read_to_string(data::root().join("data/mozc/id.def")).unwrap();
    let ids: BTreeSet<u16> = def
        .lines()
        .filter_map(|line| {
            let (id, pos) = line.split_once(' ')?;
            pos.starts_with("名詞,接尾,助数詞,")
                .then(|| id.parse().unwrap())
        })
        .collect();
    assert!(!ids.is_empty());
    let mut readings = BTreeMap::<String, BTreeSet<String>>::new();
    d.lexicon().for_each(
        &mut |reading: &str, entries: &mut dyn Iterator<Item = Entry<'_>>| {
            for entry in entries.filter(|e| ids.contains(&e.lid)) {
                readings
                    .entry(reading.to_owned())
                    .or_default()
                    .insert(entry.surface.to_owned());
            }
        },
    );
    readings
}

fn top(d: &Decoder, left: &[u16], keys: &str) -> Candidate {
    d.decode_after(left, &keystrokes(keys), true, 8)
        .unwrap()
        .candidates
        .remove(0)
}

fn spelling(g: &Generator, reading: &str) -> Option<String> {
    g.romanize(
        reading,
        &Style {
            kunrei: [false; 5],
            single_n: false,
            final_single_n: false,
            sokuon_ch: 't',
            small: 'x',
        },
    )
    .ok()
}

fn after(d: &Decoder, number: &str) -> Vec<u16> {
    let c = top(d, &[], number);
    let last = c.segments.last().unwrap();
    d.left_ids(&last.reading, &last.surface)
}

fn suffix<'a>(c: &'a Candidate, number: &str) -> Option<&'a str> {
    let first = c.segments.first()?;
    (first.observed == number)
        .then(|| c.surface.strip_prefix(&first.surface))
        .flatten()
}

#[test]
#[ignore = "prints the counter comparison for the experiment"]
fn counter_report() {
    let d = decoder();
    let generator = Generator::new(GenParams::default());
    let numbers = ["1", "2", "10", "3000"].map(|n| (n, after(&d, n)));
    for (reading, surfaces) in counters(&d) {
        let Some(keys) = spelling(&generator, &reading) else {
            println!(
                "{}",
                json!({"reading": reading, "dictionary": surfaces, "unspellable": true})
            );
            continue;
        };
        let mut tails = BTreeMap::new();
        for (n, ids) in &numbers {
            let part = tails
                .entry(ids.clone())
                .or_insert_with(|| top(&d, ids, &keys));
            let whole = top(&d, &[], &format!("{n}{keys}"));
            println!(
                "{}",
                json!({
                    "number": n, "reading": reading, "keys": keys, "dictionary": surfaces,
                    "ids": ids, "after": part.surface, "inside": suffix(&whole, n), "whole": whole.surface,
                    "after_reading": part.reading, "inside_reading": whole.reading.strip_prefix(n),
                    "after_cost": part.cost, "whole_cost": whole.cost, "english": part.english,
                })
            );
        }
    }
}

#[test]
fn committed_digits_and_inline_digits_agree_for_dictionary_counters() {
    let d = decoder();
    let generator = Generator::new(GenParams::default());
    let number = "3000";
    let left = after(&d, number);
    for reading in counters(&d).keys() {
        let keys = spelling(&generator, reading).unwrap_or_else(|| panic!("cannot type {reading}"));
        let whole = top(&d, &[], &format!("{number}{keys}"));
        let committed = top(&d, &left, &keys);
        assert_eq!(
            Some(committed.surface.as_str()),
            suffix(&whole, number),
            "{reading} ({keys})"
        );
    }
}

#[test]
#[ignore = "prints numeric context and dictionary costs for the experiment"]
fn counter_costs() {
    let d = decoder();
    let lex = d.lexicon();
    for (typed, surface) in [
        ("3000", "3000"),
        ("3000", "３０００"),
        ("3000", "三〇〇〇"),
        ("3000", "三千"),
        ("3000", "3,000"),
        ("3,000", "3,000"),
        ("1.5", "1.5"),
    ] {
        let result = d.decode(&keystrokes(typed), true, 8).unwrap();
        let candidate = result
            .candidates
            .iter()
            .find(|c| c.surface == surface)
            .unwrap();
        let last = candidate.segments.last().unwrap();
        println!(
            "{}",
            json!({
                "typed": typed, "surface": surface, "last_reading": last.reading, "last_surface": last.surface,
                "dictionary_ids": lex.lookup(&last.reading).filter(|e| e.surface == last.surface)
                    .map(|e| e.rid).collect::<BTreeSet<_>>(),
                "ids": d.left_ids(&last.reading, &last.surface),
            })
        );
    }
    for (reading, surfaces) in [
        ("えん", &["円", "園"][..]),
        ("こ", &["個", "こ"]),
        ("にん", &["人"]),
        ("じ", &["時"]),
        ("かい", &["会", "回"]),
        ("まい", &["枚"]),
        ("ぷん", &["分"]),
    ] {
        for (i, e) in lex.lookup(reading).enumerate() {
            if surfaces.contains(&e.surface) {
                println!(
                    "{}",
                    json!({
                        "reading": reading, "surface": e.surface, "dictionary_rank": i + 1,
                        "lid": e.lid, "rid": e.rid, "word": e.cost,
                        "start_to_word": lex.transition(0, e.lid),
                        "unknown_to_word": lex.transition(1851, e.lid),
                        "number_to_word": lex.transition(typo_ime::literal::NUMBER_ID, e.lid),
                        "word_to_end": lex.transition(e.rid, 0),
                    })
                );
            }
        }
    }
    println!(
        "{}",
        json!({
            "start_to_number": lex.transition(0, typo_ime::literal::NUMBER_ID),
            "number_word": typo_ime::literal::WORD_COST,
        })
    );
}
