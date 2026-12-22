//! The decoder's behaviour on the Mozc dictionary that `just lexicon` builds.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use typo_ime::keyboard::iphone_romaji;
use typo_ime::{
    DecodeResult, Decoder, DecoderParams, Keystroke, Lexicon, SpellingOrder, keystrokes,
};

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

fn decoder() -> Decoder {
    Decoder::new(lexicon(), DecoderParams::default())
}

fn decode(keys: &str, final_: bool) -> DecodeResult {
    decoder().decode(&keystrokes(keys), final_, 8).unwrap()
}

#[test]
fn the_users_example_is_auto_corrected() {
    let result = decode("yoroshikuonehaidmaus", true);
    assert_eq!(result.preedit, "よろしくおねはいdまうs");
    assert!(result.auto_apply);
    assert_eq!(result.top().unwrap().reading, "よろしくおねがいします");
}

#[test]
fn correct_input_is_left_alone() {
    for (keys, surface) in [
        ("kyouhaiitenkidesune", "今日はいい天気ですね"),
        ("arigatou", "ありがとう"),
        ("onegaisimasu", "お願いします"),
        (
            "ashitanokaigihananjikaradesuka",
            "明日の会議は何時からですか",
        ),
        ("chottomattete", "ちょっと待ってて"),
    ] {
        let result = decode(keys, true);
        let top = result.top().unwrap();
        assert!(!result.auto_apply, "{keys}");
        assert_eq!(top.surface, surface);
        assert!(!top.corrected, "{keys}");
    }
}

#[test]
fn the_baseline_is_always_offered() {
    let result = decode("yoroshikuonehaidmaus", true);
    let baseline = result.baseline.as_ref().unwrap();
    assert!(
        result
            .candidates
            .iter()
            .any(|c| c.surface == baseline.surface)
    );
}

#[test]
fn unfinished_input_keeps_trailing_romaji_and_never_auto_applies() {
    let result = decode("yoroshikuonehaidmaus", false);
    assert_eq!(result.pending, "s");
    assert!(!result.auto_apply);
    let longest = "yoroshikuonehaidmau".len() + 2;
    assert!(result.candidates.iter().all(|c| c.romaji.len() <= longest));
}

#[test]
fn empty_input() {
    let result = decoder().decode(&[], true, 8).unwrap();
    assert!(result.candidates.is_empty());
    assert!(result.baseline.is_none());
}

#[test]
fn the_rival_margin_holds_back_a_correction_without_a_clear_winner() {
    let keys = keystrokes("yoroshikuonehaidmaus");
    let applied = decoder().decode(&keys, true, 8).unwrap();
    let top = applied.top().unwrap();
    let gap = applied
        .candidates
        .iter()
        .filter(|c| c.reading != top.reading)
        .map(|c| c.cost)
        .min()
        .unwrap()
        - top.cost;
    let params = DecoderParams {
        rival_margin: gap + 1,
        ..DecoderParams::default()
    };
    let held = decoder()
        .with_params(params)
        .decode(&keys, true, 8)
        .unwrap();
    assert!(applied.auto_apply);
    assert!(!held.auto_apply);
    assert_eq!(
        held.top().unwrap().surface,
        held.baseline.as_ref().unwrap().surface
    );
    assert!(held.candidates.iter().any(|c| c.reading == top.reading));
}

#[test]
fn a_unit_typed_with_no_key_is_offered() {
    for (keys, reading) in [
        ("wakata", "わかった"),
        ("ashitanokaigonoshiryo", "あしたのかいごのしりょう"),
    ] {
        let result = decode(keys, true);
        assert!(
            result
                .candidates
                .iter()
                .take(3)
                .any(|c| c.reading == reading),
            "{keys}"
        );
    }
}

#[test]
fn the_first_candidates_have_distinct_readings() {
    let result = decode("kaeunoosokunatu", true);
    let readings: HashSet<&str> = result
        .candidates
        .iter()
        .take(3)
        .map(|c| c.reading.as_str())
        .collect();
    assert_eq!(readings.len(), 3);
}

#[test]
fn conversions_as_typed_go_ahead_of_corrections_that_cost_more() {
    let keys = keystrokes("hashi");
    let result = decode("hashi", true);
    let surfaces: Vec<&str> = result
        .candidates
        .iter()
        .map(|c| c.surface.as_str())
        .collect();
    let at = |s: &str| surfaces.iter().position(|&x| x == s).unwrap();
    assert!(!result.auto_apply);
    assert!(at("橋") < at("がし"), "{surfaces:?}");
    let margin = DecoderParams::default().typed_margin.unwrap();
    for (i, typed) in result.candidates.iter().enumerate().skip(1) {
        if typed.corrected {
            continue;
        }
        for ahead in &result.candidates[1..i] {
            assert!(
                !ahead.corrected || ahead.cost < typed.cost + margin,
                "{surfaces:?}"
            );
        }
    }
    let unordered = decoder()
        .with_params(DecoderParams {
            typed_margin: None,
            ..DecoderParams::default()
        })
        .decode(&keys, true, 8)
        .unwrap();
    assert!(unordered.candidates[1].corrected);
    assert_eq!(unordered.candidates[0], result.candidates[0]);
}

fn decode_with(keys: &str, final_: bool, spellings: SpellingOrder) -> DecodeResult {
    decoder()
        .with_params(DecoderParams {
            spellings,
            ..DecoderParams::default()
        })
        .decode(&keystrokes(keys), final_, 8)
        .unwrap()
}

fn surfaces(result: &DecodeResult) -> Vec<&str> {
    result
        .candidates
        .iter()
        .map(|c| c.surface.as_str())
        .collect()
}

const ORDERS: [SpellingOrder; 4] = [
    SpellingOrder::ByCost,
    SpellingOrder::InsteadOfTyped,
    SpellingOrder::NextTo,
    SpellingOrder::NextToAll,
];

#[test]
fn no_spelling_order_changes_the_first_candidate_or_auto_apply() {
    for keys in [
        "enkogairu",
        "mekogairu",
        "hashi",
        "neko",
        "yoroshikuonehaidmaus",
        "zenz",
    ] {
        for final_ in [true, false] {
            let queued = decode_with(keys, final_, SpellingOrder::Queued);
            for order in ORDERS {
                let result = decode_with(keys, final_, order);
                assert_eq!(
                    result.candidates[0], queued.candidates[0],
                    "{keys} {order:?}"
                );
                assert_eq!(result.auto_apply, queued.auto_apply, "{keys} {order:?}");
                assert_eq!(result.baseline, queued.baseline, "{keys} {order:?}");
            }
        }
    }
}

#[test]
fn the_other_spellings_of_a_correction_shown_are_shown_too() {
    for final_ in [true, false] {
        let queued = decode_with("enkogairu", final_, SpellingOrder::Queued);
        assert!(
            !surfaces(&queued).contains(&"ねこがいる"),
            "{:?}",
            surfaces(&queued)
        );
        let by_default = decode("enkogairu", final_);
        for result in ORDERS
            .map(|order| decode_with("enkogairu", final_, order))
            .into_iter()
            .chain([by_default])
        {
            let got = surfaces(&result);
            assert_eq!(got.len(), 8);
            for spelling in ["猫がいる", "ねこがいる", "ネコがいる"] {
                assert!(got.contains(&spelling), "{got:?}");
            }
        }
    }
}

#[test]
fn spellings_instead_of_conversions_as_typed_move_no_correction() {
    for keys in [
        "enkogairu",
        "mekogairu",
        "nkogairu",
        "hashi",
        "kinouhatanoshikattanw",
    ] {
        for final_ in [true, false] {
            let queued = decode_with(keys, final_, SpellingOrder::Queued);
            let result = decode_with(keys, final_, SpellingOrder::InsteadOfTyped);
            for (at, c) in queued.candidates.iter().enumerate() {
                if c.corrected {
                    assert_eq!(result.candidates[at], *c, "{keys} {:?}", surfaces(&result));
                }
            }
            let mut moved = Vec::new();
            for (at, c) in result.candidates.iter().enumerate() {
                if c.corrected && queued.candidates[at] != *c {
                    let first = result
                        .candidates
                        .iter()
                        .position(|f| f.corrected && f.reading == c.reading)
                        .unwrap();
                    assert!(first < at, "{keys} {:?}", surfaces(&result));
                    moved.push(c.cost);
                }
            }
            assert!(moved.is_sorted(), "{keys} {:?}", surfaces(&result));
        }
    }
}

#[test]
fn spellings_next_to_their_correction_stand_right_behind_it() {
    for keys in ["enkogairu", "mekogairu", "nkogairu"] {
        for final_ in [true, false] {
            let instead = decode_with(keys, final_, SpellingOrder::InsteadOfTyped);
            let result = decode_with(keys, final_, SpellingOrder::NextTo);
            let sorted = |r: &DecodeResult| {
                let mut s: Vec<String> = r.candidates.iter().map(|c| c.surface.clone()).collect();
                s.sort();
                s
            };
            assert_eq!(sorted(&result), sorted(&instead), "{keys}");
            for (at, c) in result.candidates.iter().enumerate().skip(1) {
                if !c.corrected {
                    continue;
                }
                let first = result
                    .candidates
                    .iter()
                    .position(|f| f.corrected && f.reading == c.reading)
                    .unwrap();
                assert!(
                    result.candidates[first..at]
                        .iter()
                        .all(|b| b.corrected && b.reading == c.reading),
                    "{keys} {:?}",
                    surfaces(&result)
                );
            }
        }
    }
    let all = decode_with("enkogairu", true, SpellingOrder::NextToAll);
    assert!(
        all.candidates[1..]
            .iter()
            .all(|c| c.reading == all.candidates[1].reading),
        "{:?}",
        surfaces(&all)
    );
}

#[test]
fn results_do_not_depend_on_what_was_decoded_before() {
    // The way a keyboard asks: each prefix with and without final, a backspace, other taps.
    let center = |id: char| {
        iphone_romaji()
            .char_keys()
            .find(|(c, _)| *c == id)
            .unwrap()
            .1
            .center()
    };
    let taps: Vec<Keystroke> = "chotomate"
        .chars()
        .enumerate()
        .map(|(i, k)| {
            let (x, y) = center(k);
            Keystroke::at(k, x + 0.1 * (i % 3) as f64, y)
        })
        .collect();
    let mut states: Vec<Vec<Keystroke>> = (1..=taps.len()).map(|n| taps[..n].to_vec()).collect();
    let (ex, ey) = center('e');
    states.push(taps[..6].to_vec());
    states.push([&taps[..6], &[Keystroke::at('r', ex, ey)]].concat());
    states.push(taps[..3].to_vec());
    states.push(taps.clone());
    let warm = decoder();
    for keys in &states {
        for final_ in [false, true] {
            let fresh = decoder().decode(keys, final_, 8).unwrap();
            assert_eq!(warm.decode(keys, final_, 8).unwrap(), fresh);
        }
    }
}

#[test]
fn the_committed_word_decides_the_next_conversion_only_with_left_context_on() {
    let keys = keystrokes("kashitekurenai");
    let off = decoder();
    let left = off.left_ids("を", "を");
    assert_eq!(
        off.decode_after(&left, &keys, true, 8).unwrap(),
        off.decode(&keys, true, 8).unwrap()
    );
    assert_eq!(
        off.decode(&keys, true, 8).unwrap().top().unwrap().surface,
        "化してくれない"
    );
    let on = Decoder::new(
        lexicon(),
        DecoderParams {
            left_context: true,
            ..DecoderParams::default()
        },
    );
    let after = on.decode_after(&left, &keys, true, 8).unwrap();
    assert_eq!(after.top().unwrap().surface, "貸してくれない");
    assert!(!after.auto_apply);
    assert_eq!(
        on.decode_after(&[], &keys, true, 8),
        off.decode(&keys, true, 8)
    );
}

#[test]
fn left_ids_cover_every_entry_of_the_word() {
    let decoder = decoder();
    let ids = decoder.left_ids("に", "に");
    assert!(ids.len() > 1, "{ids:?}");
    assert_eq!(
        decoder.left_ids("ぬぬぬぬ", "ヌヌヌヌ"),
        vec![typo_ime::lexicon::UNKNOWN_ID]
    );
    let size = lexicon().matrix_size as u16;
    assert_eq!(
        decoder.decode_after(&[size], &keystrokes("a"), true, 8),
        Err(typo_ime::DecodeError::UnknownId(size))
    );
}

#[test]
fn the_largest_typed_margin_keeps_the_order_of_no_margin() {
    let keys = keystrokes("hashi");
    let with = |typed_margin| {
        decoder()
            .with_params(DecoderParams {
                typed_margin,
                ..DecoderParams::default()
            })
            .decode(&keys, false, 8)
            .unwrap()
    };
    assert_eq!(with(Some(i64::MAX)).candidates, with(None).candidates);
}

fn listed(keys: &str, more: usize) -> (DecodeResult, Vec<typo_ime::Candidate>) {
    let decoder = decoder();
    let result = decoder.decode(&keystrokes(keys), false, 8).unwrap();
    let added = decoder.more(&[], &result, more);
    (result, added)
}

#[test]
fn the_open_list_offers_every_spelling_the_dictionary_has_for_the_reading() {
    let (result, added) = listed("hashi", 40);
    let shown: Vec<&str> = result
        .candidates
        .iter()
        .chain(&added)
        .map(|c| c.surface.as_str())
        .collect();
    let lexicon = lexicon();
    let spellings: HashSet<&str> = lexicon.lookup("はし").map(|e| e.surface).collect();
    assert!(spellings.len() > 8, "{spellings:?}");
    for spelling in spellings {
        assert!(
            shown.contains(&spelling),
            "{spelling} missing from {shown:?}"
        );
    }
    let unique: HashSet<&str> = shown.iter().copied().collect();
    assert_eq!(unique.len(), shown.len(), "{shown:?}");
    let first_corrected = added.iter().position(|c| c.corrected).unwrap();
    assert!(added[..first_corrected].iter().all(|c| c.reading == "はし"));
    assert!(added[first_corrected..].iter().all(|c| c.corrected));
}

#[test]
fn the_open_list_offers_every_spelling_even_of_a_reading_with_hundreds() {
    let (result, added) = listed("kouji", 40);
    let shown: HashSet<&str> = result
        .candidates
        .iter()
        .chain(&added)
        .map(|c| c.surface.as_str())
        .collect();
    let lexicon = lexicon();
    let spellings: HashSet<&str> = lexicon.lookup("こうじ").map(|e| e.surface).collect();
    assert!(spellings.len() > 200, "{}", spellings.len());
    assert!(spellings.is_subset(&shown));
    assert!(
        added
            .iter()
            .filter(|c| !spellings.contains(c.surface.as_str()))
            .count()
            <= 40
    );
}

#[test]
fn the_open_list_offers_every_spelling_of_a_correction_that_leads_and_few_of_others() {
    let lexicon = lexicon();
    let spellings: HashSet<&str> = lexicon.lookup("こうせい").map(|e| e.surface).collect();
    let (result, added) = listed("kpusei", 40);
    assert_eq!(result.candidates[0].reading, "こうせい");
    let shown: HashSet<&str> = result
        .candidates
        .iter()
        .chain(&added)
        .map(|c| c.surface.as_str())
        .collect();
    assert!(spellings.is_subset(&shown));
    let (result, added) = listed("kousi", 40);
    assert!(!result.candidates[0].corrected);
    assert!(
        result
            .candidates
            .iter()
            .any(|c| c.corrected && lexicon.lookup(&c.reading).count() > 40)
    );
    assert_eq!(added.iter().filter(|c| c.corrected).count(), 40);
}

#[test]
fn a_typo_leaves_half_the_open_list_to_the_correction_that_leads_the_others() {
    let (result, added) = listed("mekogairu", 10);
    let first = result.candidates.iter().find(|c| c.corrected).unwrap();
    assert_eq!(first.reading, "ねこがいる");
    let of = |reading: &str| added.iter().filter(|c| c.reading == reading).count();
    assert_eq!(of("めこがいる"), 5, "{added:?}");
    assert_eq!(of("ねこがいる"), 5, "{added:?}");
    let (_, added) = listed("mekogairu", 40);
    assert_eq!(added.len(), 40);
}

#[test]
fn the_open_list_offers_other_kanji_for_the_words_of_a_sentence() {
    let (result, added) = listed("kyouhaamegafurunodekasawomotteiku", 40);
    assert_eq!(added.len(), 40);
    let first = &result.candidates[0];
    assert!(
        added
            .iter()
            .any(|c| c.surface == "今日は雨が降るのでかさを持っていく"),
        "{first:?}"
    );
}

#[test]
fn a_local_form_connects_as_before_the_open_list_kept_every_entry() {
    let decoder = decoder();
    let unknown = vec![typo_ime::lexicon::UNKNOWN_ID];
    assert!(
        lexicon()
            .lookup("あいさ")
            .skip(8)
            .any(|e| e.surface == "アイサ")
    );
    assert_eq!(decoder.left_ids("あいさ", "アイサ"), unknown);
    assert!(
        lexicon()
            .lookup("あい")
            .skip(8)
            .any(|e| e.surface == "アイ")
    );
    assert_eq!(decoder.left_ids("あい", "アイ"), unknown);
}

#[test]
fn a_word_only_the_open_list_offers_connects_by_its_own_ids() {
    let decoder = decoder();
    assert!(lexicon().lookup("はし").take(8).all(|e| e.surface != "觜"));
    assert_ne!(
        decoder.left_ids("はし", "觜"),
        vec![typo_ime::lexicon::UNKNOWN_ID]
    );
}

fn surfaces_of(result: &DecodeResult) -> Vec<&str> {
    result
        .candidates
        .iter()
        .map(|c| c.surface.as_str())
        .collect()
}

/// Digits and symbols stay in the composition and the sentence converts as one, as on the
/// built-in keyboard: the counter after a number reads as one, 12じ as 12時.
#[test]
fn digits_and_symbols_convert_with_the_sentence_around_them() {
    for (keys, first) in [
        ("ohiruha12jihann", "お昼は12時半"),
        ("goukeide5tenn、6500enndesu", "合計で5点、6500円です"),
        ("6500enn", "6500円"),
        ("3jini", "3時に"),
        ("sugoi！", "すごい！"),
        // As らめん reads ら面: a symbol between letters costs the words around it nothing.
        ("ra\u{2010}menn", "ら-面"),
    ] {
        for final_ in [true, false] {
            let result = decode(keys, final_);
            assert_eq!(result.candidates[0].surface, first, "{keys} {final_}");
        }
    }
    let result = decode("ohiruha12jihanngoroninarimasu", true);
    assert!(result.candidates[0].surface.starts_with("お昼は12時半"));
    assert!(surfaces_of(&result).contains(&"お昼は１２時半頃になります"));
}

/// A digit or a symbol is never read as a mistyped letter: 2 sits above w and e. Every candidate
/// keeps each such key, in its place, in a word of its own that no correction touched.
#[test]
fn no_correction_moves_or_replaces_a_digit_or_a_symbol() {
    for keys in [
        "w2e",
        "2wa",
        "kyou2kai",
        "e2e",
        "ohiruha12jihann",
        "ra\u{2010}menn",
        "goukeide5tenn、6500enndesu",
        "sugoi！ne",
        "kitt3",
        "n1",
    ] {
        let literals: String = keys.chars().filter(|c| !c.is_ascii_lowercase()).collect();
        for final_ in [true, false] {
            let result = decode(keys, final_);
            assert!(!result.candidates.is_empty(), "{keys}");
            for c in result.candidates.iter().chain(&result.baseline) {
                let kept: String = c
                    .romaji
                    .chars()
                    .filter(|c| !c.is_ascii_lowercase())
                    .collect();
                assert_eq!(kept, literals, "{keys}: {}", c.surface);
                for s in &c.segments {
                    if s.observed.chars().any(|k| !k.is_ascii_lowercase()) {
                        assert_eq!(s.romaji, s.observed, "{keys}: {}", c.surface);
                        assert!(!s.edited, "{keys}: {}", c.surface);
                    }
                }
            }
        }
    }
}

/// The typed form first, half width for digits, then what the built-in keyboard offers; the list
/// adds the forms the strip of eight has no room for.
#[test]
fn digits_alone_offer_their_forms_and_the_list_the_rest() {
    let decoder = decoder();
    let result = decoder.decode(&keystrokes("1230"), false, 8).unwrap();
    assert_eq!(
        surfaces_of(&result),
        [
            "1230",
            "１２３０",
            "1,230",
            "１，２３０",
            "12:30",
            "12時30分",
            "12/30",
            "12月30日"
        ]
    );
    let more: Vec<String> = decoder
        .more(&[], &result, 40)
        .into_iter()
        .map(|c| c.surface)
        .collect();
    assert_eq!(more, ["一二三〇", "千二百三十"]);
    for (keys, first) in [
        ("5", "5"),
        ("！", "！"),
        ("、", "、"),
        ("\u{2010}", "-"),
        ("@", "@"),
    ] {
        let result = decoder.decode(&keystrokes(keys), false, 8).unwrap();
        assert_eq!(result.candidates[0].surface, first, "{keys}");
        assert!(result.candidates.len() > 1, "{keys}");
    }
}

#[test]
fn keys_that_are_neither_letters_nor_typed_as_they_are_are_refused() {
    let result = decoder().decode(&keystrokes("a\t"), true, 8);
    assert!(matches!(
        result,
        Err(typo_ime::DecodeError::UnknownKey('\t'))
    ));
}

/// The ids the number and symbol words take are those Mozc names so.
#[test]
fn literal_part_of_speech_ids_are_mozcs() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/mozc/id.def");
    let ids = std::fs::read_to_string(&path).unwrap();
    let name = |id: u16| {
        ids.lines()
            .find_map(|l| l.strip_prefix(&format!("{id} ")))
            .unwrap()
            .to_owned()
    };
    assert_eq!(
        name(typo_ime::literal::NUMBER_ID),
        "名詞,数,アラビア数字,*,*,*,*"
    );
    assert_eq!(name(typo_ime::literal::SYMBOL_ID), "記号,一般,*,*,*,*,*");
    assert_eq!(
        name(typo_ime::literal::symbol_id('、')),
        "記号,読点,*,*,*,*,、"
    );
    assert_eq!(
        name(typo_ime::literal::symbol_id('。')),
        "記号,句点,*,*,*,*,。"
    );
    assert_eq!(
        name(typo_ime::literal::symbol_id('「')),
        "記号,括弧開,*,*,*,*,*"
    );
    assert_eq!(
        name(typo_ime::literal::symbol_id('」')),
        "記号,括弧閉,*,*,*,*,*"
    );
    assert_eq!(
        name(typo_ime::literal::symbol_id('！')),
        "記号,句点,*,*,*,*,!"
    );
    assert_eq!(
        name(typo_ime::literal::symbol_id('？')),
        "記号,句点,*,*,*,*,?"
    );
    assert_eq!(name(typo_ime::lexicon::UNKNOWN_ID), "名詞,一般,*,*,*,*,*");
}

#[test]
fn a_recorded_cross_unit_transposition_is_recovered() {
    let candidate_search = decoder().with_params(DecoderParams {
        cross_unit_transposition: true,
        ..DecoderParams::default()
    });
    let result = candidate_search
        .decode(&keystrokes("kraa"), true, 8)
        .unwrap();
    assert_eq!(result.commit_text(), "から");
}
