//! Learning replayed on the Mozc dictionary: picks made from the candidate strip, then the same
//! keys or reading typed again.

use std::sync::OnceLock;

use typo_ime::learning::{self, Memory, Pick};
use typo_ime::{DecodeResult, Decoder, DecoderParams, Keystroke, keystrokes};
use typo_ime_cli::data;
use typo_ime_cli::parity;
use typo_ime_cli::replay::{self, Kind, Replayed};

const DAY: u32 = replay::DAY;
const LIMIT: usize = 8;

/// DecoderParams for the replay: the defaults, or with `LEARNING_REPLAY_PARAMS`, a JSON object of
/// overrides, other settings, such as the rerank on.
fn replay_params() -> DecoderParams {
    let json = std::env::var("LEARNING_REPLAY_PARAMS").unwrap_or_else(|_| "{}".into());
    typo_ime_cli::eval::params(&json, &[]).unwrap()
}

/// The replay's decoder. `LEARNING_REPLAY_NGRAM` names the n-gram table to attach instead of
/// the default within build, so the replay can run against the full build.
fn decoder() -> &'static Decoder {
    static DECODER: OnceLock<Decoder> = OnceLock::new();
    DECODER.get_or_init(|| {
        let table = std::env::var_os("LEARNING_REPLAY_NGRAM").map(std::path::PathBuf::from);
        let mut decoder =
            data::open_decoder(&data::root(), replay_params(), table.as_deref()).unwrap();
        decoder.set_threads(1);
        decoder
    })
}

fn decode(decoder: &Decoder, keys: &[Keystroke], final_: bool) -> DecodeResult {
    decoder.decode(keys, final_, LIMIT).unwrap()
}

/// The decoder after `memory` learned the candidate at `index` of `result`, as the strip showed
/// it; None when there was nothing in it to learn.
fn try_pick(
    memory: &mut Memory,
    decoder: &Decoder,
    result: &DecodeResult,
    index: usize,
) -> Option<Decoder> {
    let pick = &learning::picks(decoder, result)[index];
    memory
        .learn(pick, true, decoder.lexicon().as_ref(), DAY)
        .then(|| decoder.with_learned(memory.learned()))
}

fn after_pick(
    memory: &mut Memory,
    decoder: &Decoder,
    result: &DecodeResult,
    index: usize,
) -> Decoder {
    try_pick(memory, decoder, result, index).expect("something to learn")
}

fn surfaces(result: &DecodeResult) -> Vec<&str> {
    result
        .candidates
        .iter()
        .map(|c| c.surface.as_str())
        .collect()
}

#[test]
fn a_picked_conversion_comes_first_when_its_reading_is_typed_again() {
    let base = decoder();
    for keys in [
        "kanji",
        "kisha",
        "kousei",
        "kaeru",
        "kyouhaiitenkidesune",
        "ashitahaamedesu",
    ] {
        let keys = keystrokes(keys);
        let shown = decode(base, &keys, false);
        for index in 1..shown.candidates.len() {
            let pick = &shown.candidates[index];
            if pick.corrected {
                continue;
            }
            let mut memory = Memory::new();
            let learned = after_pick(&mut memory, base, &shown, index);
            let again = decode(&learned, &keys, false);
            assert_eq!(
                again.candidates[0].surface,
                pick.surface,
                "{:?}",
                surfaces(&shown)
            );
            assert_eq!(again.baseline.as_ref().unwrap().surface, pick.surface);
            assert_eq!(decode(&learned, &keys, true).commit_text(), pick.surface);
        }
    }
}

#[test]
fn a_corrected_pick_comes_first_once_its_reading_is_typed() {
    let base = decoder();
    let typo = decode(base, &keystrokes("kanki"), false);
    let index = typo
        .candidates
        .iter()
        .position(|c| c.surface == "漢字")
        .expect("漢字 among the corrections of kanki");
    let mut memory = Memory::new();
    let learned = after_pick(&mut memory, base, &typo, index);
    assert_ne!(
        decode(base, &keystrokes("kanji"), false).candidates[0].surface,
        "漢字"
    );
    assert_eq!(
        decode(&learned, &keystrokes("kanji"), false).candidates[0].surface,
        "漢字"
    );
}

#[test]
fn an_undone_pick_no_longer_comes_first() {
    let base = decoder();
    let keys = keystrokes("kanji");
    let shown = decode(base, &keys, false);
    let index = shown
        .candidates
        .iter()
        .position(|c| c.surface == "幹事")
        .unwrap();
    let mut memory = Memory::new();
    let learned = after_pick(&mut memory, base, &shown, index);
    assert_eq!(decode(&learned, &keys, false).candidates[0].surface, "幹事");
    assert!(memory.undo_last(base.lexicon().as_ref()));
    let undone = base.with_learned(memory.learned());
    assert_eq!(
        decode(&undone, &keys, false).candidates[0].surface,
        shown.candidates[0].surface
    );
}

#[test]
fn a_blocked_pick_no_longer_comes_first() {
    let base = decoder();
    let keys = keystrokes("kanji");
    let shown = decode(base, &keys, false);
    let index = shown
        .candidates
        .iter()
        .position(|c| c.surface == "幹事")
        .unwrap();
    let mut memory = Memory::new();
    let learned = after_pick(&mut memory, base, &shown, index);
    assert_eq!(decode(&learned, &keys, false).candidates[0].surface, "幹事");
    assert!(memory.block("かんじ", "幹事", base.lexicon().as_ref()));
    let blocked = base.with_learned(memory.learned());
    assert_eq!(
        decode(&blocked, &keys, false).candidates[0].surface,
        shown.candidates[0].surface
    );
}

#[test]
fn a_learned_word_rises_in_other_sentences() {
    let base = decoder();
    let shown = decode(base, &keystrokes("kanji"), false);
    let index = shown
        .candidates
        .iter()
        .position(|c| c.surface == "幹事")
        .unwrap();
    let mut memory = Memory::new();
    let learned = after_pick(&mut memory, base, &shown, index);
    let sentence = keystrokes("kanjinokaikei");
    let rank = |decoder: &Decoder| {
        decode(decoder, &sentence, true)
            .candidates
            .iter()
            .position(|c| c.surface.starts_with("幹事"))
            .unwrap_or(LIMIT)
    };
    assert!(
        rank(&learned) < rank(base),
        "{} -> {}",
        rank(base),
        rank(&learned)
    );
}

#[test]
fn a_conversion_the_decoder_did_not_offer_comes_first_next_time() {
    let base = decoder();
    let keys = keystrokes("kanji");
    let shown = decode(base, &keys, false);
    assert!(!surfaces(&shown).contains(&"カンジ"));
    let gap = learning::text_gap(base, &shown).unwrap();
    let mut memory = Memory::new();
    let pick = learning::text_pick(base, "かんじ", "カンジ", gap);
    assert!(memory.learn(&pick, true, base.lexicon().as_ref(), DAY));
    let learned = base.with_learned(memory.learned());
    assert_eq!(
        decode(&learned, &keys, false).candidates[0].surface,
        "カンジ"
    );
    assert_eq!(decode(&learned, &keys, true).commit_text(), "カンジ");
}

#[test]
fn picking_a_learned_candidate_again_learns_the_same_words() {
    let base = decoder();
    let keys = keystrokes("kyouhaiitenkidesune");
    let shown = decode(base, &keys, false);
    let index = shown
        .candidates
        .iter()
        .position(|c| c.surface == "今日は良い天気ですね")
        .unwrap();
    let mut memory = Memory::new();
    let learned = after_pick(&mut memory, base, &shown, index);
    let entries = memory.len();
    let again = decode(&learned, &keys, false);
    let first: &Pick = &learning::picks(&learned, &again)[0];
    let picked: &Pick = &learning::picks(base, &shown)[index];
    assert_eq!(first.words, picked.words);
    assert!(memory.learn(first, true, base.lexicon().as_ref(), DAY));
    assert_eq!(memory.len(), entries);
}

fn english_decoder() -> Decoder {
    let base = decoder();
    let decoder = base.with_params(DecoderParams {
        english: true,
        ..base.params().clone()
    });
    assert!(decoder.english().is_some(), "run `just english` first");
    decoder
}

#[test]
fn a_picked_english_form_comes_first_next_time() {
    let base = english_decoder();
    for (keys, form) in [
        ("github", "github"),
        ("python", "Python"),
        ("google", "Google"),
        ("gitjub", "gitjub"),
    ] {
        let keys = keystrokes(keys);
        let shown = decode(&base, &keys, false);
        let index = shown
            .candidates
            .iter()
            .position(|c| c.surface == form)
            .unwrap_or_else(|| panic!("{form} among {:?}", surfaces(&shown)));
        assert!(shown.candidates[index].english);
        let mut memory = Memory::new();
        let learned = after_pick(&mut memory, &base, &shown, index);
        let again = decode(&learned, &keys, false);
        assert_eq!(again.candidates[0].surface, form, "{:?}", surfaces(&shown));
        assert!(again.candidates[0].english);
        assert_eq!(decode(&learned, &keys, true).commit_text(), form);
    }
}

/// Only an English form keeps letters typed as letters when it is learned. Another candidate with
/// letters in it, here the keys as typed with an m left over, teaches what it does with `english`
/// off.
#[test]
fn a_candidate_with_letters_typed_as_letters_learns_as_with_english_off() {
    let on = english_decoder();
    let off = on.with_params(DecoderParams {
        english: false,
        ..on.params().clone()
    });
    let keys = keystrokes("yoroshikuonegishimssu");
    let shown = decode(&on, &keys, true);
    assert_eq!(shown, decode(&off, &keys, true));
    let index = shown
        .candidates
        .iter()
        .position(|c| !c.english && c.reading.bytes().any(|b| b.is_ascii_lowercase()))
        .unwrap_or_else(|| panic!("a candidate in letters among {:?}", surfaces(&shown)));
    let taught = |decoder: &Decoder| {
        let mut memory = Memory::new();
        let pick = &learning::picks(decoder, &shown)[index];
        memory.learn(pick, true, decoder.lexicon().as_ref(), DAY);
        decode(&on.with_learned(memory.learned()), &keys, true)
    };
    assert_eq!(taught(&on), taught(&off));
}

/// Every 24th dev input as the strip shows it, each candidate picked in turn and the same keys
/// typed again (`replay::replay`); a corrected candidate, its reading typed as it should have
/// been. A corrected one can miss: its gap is measured against the conversions of its reading the
/// strip showed, and typing the reading can turn up others. An English form whose keys the word
/// list lacks costs what the letter n-gram says, and those picks are counted apart. All of the dev
/// inputs, `LEARNING_REPLAY_STEP=1`, gave 1477 of 1477 and 5160 of 5263, and 353 of 361 English
/// forms of keys the list lacks (2026-11-23).
#[test]
fn every_pick_from_the_strip_comes_first_next_time() {
    let step: usize = std::env::var("LEARNING_REPLAY_STEP")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(24);
    let base = decoder();
    let inputs = replay::inputs(&data::root(), step).unwrap();
    let empty = base.with_learned(Memory::new().learned());
    for input in &inputs {
        assert_eq!(
            parity::compact_row(&input.id, false, &decode(&empty, &input.keys, false)),
            parity::compact_row(&input.id, false, &decode(base, &input.keys, false)),
        );
    }
    let picks = replay::replay(base, &inputs).unwrap();
    let tally = |kind: Kind| -> (usize, Vec<String>) {
        let of_kind: Vec<_> = picks.iter().filter(|p| p.kind == kind).collect();
        let missed = of_kind
            .iter()
            .filter(|p| !p.came_first())
            .map(|p| p.describe())
            .collect();
        (of_kind.len(), missed)
    };
    let (exact, missed) = tally(Kind::Exact);
    let (corrected, corrected_missed) = tally(Kind::Corrected);
    let (unlisted, unlisted_missed) = tally(Kind::Unlisted);
    eprintln!(
        "{} inputs: exact {}/{exact}, corrected {}/{corrected}, English the list lacks {}/{unlisted}",
        inputs.len(),
        exact - missed.len(),
        corrected - corrected_missed.len(),
        unlisted - unlisted_missed.len()
    );
    if !unlisted_missed.is_empty() {
        eprintln!(
            "English picks the list lacks that did not come first:\n{}",
            unlisted_missed.join("\n")
        );
    }
    assert!(exact > 0 && corrected > 0);
    assert!(
        missed.is_empty(),
        "exact picks that did not come first:\n{}",
        missed.join("\n")
    );
    assert!(
        corrected_missed.len() * 20 <= corrected,
        "corrected picks that did not come first:\n{}",
        corrected_missed.join("\n")
    );
}

/// The same replay as `every_pick_from_the_strip_comes_first_next_time`, tallied against what
/// the same keys did without the learned pick: how often a pick moves the top, how often it
/// moves a top that was already the sample's surface off it, and the reading lengths a
/// short-reading guard would gate on. Counts only; the rates are read off the printed tally.
#[test]
fn what_each_pick_does_to_the_next_typing() {
    let step: usize = std::env::var("LEARNING_REPLAY_STEP")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(24);
    let base = decoder();
    let inputs = replay::inputs(&data::root(), step).unwrap();
    let picks = replay::replay(base, &inputs).unwrap();
    let samples: std::collections::HashMap<String, data::Sample> =
        data::load_samples(&data::synthetic_path(&data::root()), "dev")
            .unwrap()
            .into_iter()
            .map(|sample| (sample.id.clone(), sample))
            .collect();
    let by_kind = |kind: Kind| picks.iter().filter(|p| p.kind == kind).collect::<Vec<_>>();
    let reading_split = |events: &[&Replayed]| -> (usize, usize, usize) {
        let short = events
            .iter()
            .filter(|p| matches!(p.fired, Some(n) if n < 7))
            .count();
        let long = events
            .iter()
            .filter(|p| matches!(p.fired, Some(n) if n >= 7))
            .count();
        let none = events.iter().filter(|p| p.fired.is_none()).count();
        (short, long, none)
    };
    eprintln!("{} inputs, {} picks", inputs.len(), picks.len());
    let mut kind_events = 0;
    let mut kind_influenced = 0;
    for (name, kind) in [
        ("exact", Kind::Exact),
        ("corrected", Kind::Corrected),
        ("unlisted", Kind::Unlisted),
    ] {
        let events = by_kind(kind);
        let influenced = events.iter().filter(|p| p.first != p.before).count();
        let came_first = events.iter().filter(|p| p.came_first()).count();
        eprintln!(
            "{name}: events {}, influenced {influenced}, came_first {came_first}",
            events.len()
        );
        assert!(influenced <= events.len() && came_first <= events.len());
        kind_events += events.len();
        kind_influenced += influenced;
    }
    assert_eq!(kind_events, picks.len());
    let influenced: Vec<&Replayed> = picks.iter().filter(|p| p.first != p.before).collect();
    assert_eq!(kind_influenced, influenced.len());

    let exact_sampled: Vec<(&Replayed, &data::Sample)> = picks
        .iter()
        .filter(|p| p.kind == Kind::Exact)
        .filter_map(|p| samples.get(&p.id).map(|sample| (p, sample)))
        .collect();
    let base_right = exact_sampled
        .iter()
        .filter(|(p, sample)| p.before == sample.surface)
        .count();
    let broke_events: Vec<&Replayed> = exact_sampled
        .iter()
        .filter(|(p, sample)| p.before == sample.surface && p.first != sample.surface)
        .map(|(p, _)| *p)
        .collect();
    let broke = broke_events.len();
    let broke_to_pick = broke_events.iter().filter(|p| p.first == p.surface).count();
    let broke_collateral = broke_events.iter().filter(|p| p.first != p.surface).count();
    let fixed = exact_sampled
        .iter()
        .filter(|(p, sample)| p.before != sample.surface && p.first == sample.surface)
        .count();
    eprintln!(
        "exact with sample: events {}, base_right {base_right}, broke {broke} \
         (broke_to_pick {broke_to_pick}, broke_collateral {broke_collateral}), fixed {fixed}",
        exact_sampled.len()
    );
    assert_eq!(broke_to_pick + broke_collateral, broke);
    assert!(broke <= base_right);
    assert!(fixed + base_right <= exact_sampled.len());
    let mut split_events = 0;
    for kind in ["clean", "typo"] {
        let events = exact_sampled
            .iter()
            .filter(|(_, sample)| sample.kind == kind)
            .count();
        let kind_base_right = exact_sampled
            .iter()
            .filter(|(p, sample)| sample.kind == kind && p.before == sample.surface)
            .count();
        let kind_broke = exact_sampled
            .iter()
            .filter(|(p, sample)| {
                sample.kind == kind && p.before == sample.surface && p.first != sample.surface
            })
            .count();
        eprintln!(
            "exact with {kind} sample: events {events}, base_right {kind_base_right}, \
             broke {kind_broke}"
        );
        assert!(kind_broke <= kind_base_right && kind_base_right <= events);
        split_events += events;
    }
    assert_eq!(split_events, exact_sampled.len());

    for (name, kind) in [("corrected", Kind::Corrected), ("unlisted", Kind::Unlisted)] {
        let events = by_kind(kind);
        let lesson_undone = events
            .iter()
            .filter(|p| p.before == p.surface && p.first != p.surface)
            .count();
        eprintln!("{name}: lesson_undone {lesson_undone}");
        assert!(lesson_undone <= events.len());
    }

    let (short, long, none) = reading_split(&influenced);
    eprintln!(
        "influenced reading lengths: short (<7) {short}, long (>=7) {long}, \
         no learned segment {none} (of {})",
        influenced.len()
    );
    assert_eq!(short + long + none, influenced.len());
    let (short, long, none) = reading_split(&broke_events);
    eprintln!(
        "broke reading lengths: short (<7) {short}, long (>=7) {long}, \
         no learned segment {none} (of {})",
        broke_events.len()
    );
    assert_eq!(short + long + none, broke_events.len());
}

/// What a memory accumulated from many picks does to sentences it was never taught. The dev
/// samples are grouped by sentence, in file order: the first half of the sentences are typed
/// and their intended conversion learned, the rest are only typed, once with no learning and
/// once with the accumulated memory, so no sentence is on both sides. The intended conversion
/// is the sample's surface, as the audit above takes it, and it is learned as the keyboard
/// learns it: a pick from the strip with `picked` set, a commit of the first candidate with it
/// clear, which only strengthens what earlier picks taught. A sample whose surface the strip
/// does not show teaches nothing. All learns are on the one day, so nothing decays. A changed
/// top is attributed two ways: to the shortest learned reading among its segments, as the
/// audit above attributes, and to the longest, which bounds what a guard on short entries
/// would undo, since a top whose learned entries are all short loses all of its bonus to it
/// and one that also holds a long entry may keep its place. Every
/// `LEARNING_ACCUMULATED_STEP`th sentence is used, so `just check` stays quick; the recorded
/// run used every sentence. Counts only; the rates are read off the printed tally.
#[test]
fn what_an_accumulated_memory_does_to_other_sentences() {
    let step: usize = std::env::var("LEARNING_ACCUMULATED_STEP")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(16);
    let base = decoder();
    let samples = data::load_samples(&data::synthetic_path(&data::root()), "dev").unwrap();
    let mut sentences: Vec<&str> = Vec::new();
    for sample in &samples {
        if !sentences.contains(&sample.sentence.as_str()) {
            sentences.push(&sample.sentence);
        }
    }
    let chosen: Vec<&str> = sentences.iter().step_by(step.max(1)).copied().collect();
    let half = chosen.len() / 2;
    let train_at: std::collections::HashSet<&str> = chosen[..half].iter().copied().collect();
    let training: Vec<&data::Sample> = samples
        .iter()
        .filter(|s| train_at.contains(s.sentence.as_str()))
        .collect();
    let evaluation: Vec<&data::Sample> = samples
        .iter()
        .filter(|s| chosen[half..].contains(&s.sentence.as_str()))
        .collect();
    assert!(!training.is_empty() && !evaluation.is_empty());

    let mut memory = Memory::new();
    let (mut picked_learned, mut strengthened, mut not_shown, mut unchanged) = (0, 0, 0, 0);
    for sample in &training {
        let current = base.with_learned(memory.learned());
        let shown = decode(&current, &sample.keys, false);
        let Some(index) = shown
            .candidates
            .iter()
            .position(|c| c.surface == sample.surface)
        else {
            not_shown += 1;
            continue;
        };
        let pick = &learning::picks(&current, &shown)[index];
        if !memory.learn(pick, index > 0, base.lexicon().as_ref(), DAY) {
            unchanged += 1;
        } else if index > 0 {
            picked_learned += 1;
        } else {
            strengthened += 1;
        }
    }
    let entries = memory.len();
    eprintln!(
        "{} training samples ({} sentences): {picked_learned} picks learned, \
         {strengthened} first commits strengthened, {not_shown} surfaces the strip did not \
         show, {unchanged} learns that changed nothing; the memory holds {entries} entries",
        training.len(),
        train_at.len()
    );
    assert!(picked_learned > 0 && entries > 0);
    assert_eq!(
        picked_learned + strengthened + not_shown + unchanged,
        training.len()
    );

    let learned = base.with_learned(memory.learned());
    let stored = memory.learned();
    #[derive(Clone, Copy, PartialEq)]
    enum Verdict {
        Unchanged,
        Helped,
        Hurt,
        Neutral,
    }
    struct Outcome<'a> {
        kind: &'a str,
        right_before: bool,
        verdict: Verdict,
        cross: bool,
        /// The shortest and longest learned readings, in characters, among the new top's
        /// segments. The shortest is the step 2a audit's attribution when several learned
        /// entries sit in one changed top; the longest bounds it, since a top whose learned
        /// entries are all short loses all of its bonus to a guard that holds short entries
        /// back, while one that also holds a long entry may keep its place.
        fired: Option<(usize, usize)>,
    }
    let outcomes: Vec<Outcome> = evaluation
        .iter()
        .map(|sample| {
            let before = decode(base, &sample.keys, false).candidates[0]
                .surface
                .clone();
            let after = decode(&learned, &sample.keys, false);
            let top = &after.candidates[0];
            let right_before = before == sample.surface;
            if top.surface == before {
                return Outcome {
                    kind: sample.kind.as_str(),
                    right_before,
                    verdict: Verdict::Unchanged,
                    cross: false,
                    fired: None,
                };
            }
            let firing: Vec<(usize, &str, &str)> = stored
                .as_ref()
                .map(|entries| {
                    top.segments
                        .iter()
                        .filter(|seg| {
                            entries
                                .entry(&seg.reading, &seg.surface, seg.lid, seg.rid)
                                .is_some()
                        })
                        .map(|seg| {
                            (
                                seg.reading.chars().count(),
                                seg.reading.as_str(),
                                seg.surface.as_str(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            let attributed = firing.iter().min_by_key(|(len, _, _)| *len);
            // Cross-sentence: the attributed entry is not the one for this sample's own
            // conversion, so what fired is a word or bunsetsu learned from another sentence.
            let cross = attributed.is_some_and(|(_, reading, surface)| {
                (*reading, *surface) != (sample.reading.as_str(), sample.surface.as_str())
            });
            let lengths: Vec<usize> = firing.iter().map(|(len, _, _)| *len).collect();
            Outcome {
                kind: sample.kind.as_str(),
                right_before,
                verdict: if !right_before && top.surface == sample.surface {
                    Verdict::Helped
                } else if right_before {
                    Verdict::Hurt
                } else {
                    Verdict::Neutral
                },
                cross,
                fired: match (lengths.iter().min(), lengths.iter().max()) {
                    (Some(min), Some(max)) => Some((*min, *max)),
                    _ => None,
                },
            }
        })
        .collect();
    let tally = |kind: &str| {
        let of_kind: Vec<&Outcome> = outcomes
            .iter()
            .filter(|o| kind.is_empty() || o.kind == kind)
            .collect();
        let count = |verdict: Verdict| of_kind.iter().filter(|o| o.verdict == verdict).count();
        let (helped, hurt, neutral) = (
            count(Verdict::Helped),
            count(Verdict::Hurt),
            count(Verdict::Neutral),
        );
        let changed = helped + hurt + neutral;
        let base_right = of_kind.iter().filter(|o| o.right_before).count();
        let label = if kind.is_empty() { "all" } else { kind };
        eprintln!(
            "evaluation {label}: {} samples, base top right {base_right}, changed {changed} \
             (cross-sentence {}), helped {helped}, hurt {hurt}, neutral {neutral}",
            of_kind.len(),
            of_kind.iter().filter(|o| o.cross).count()
        );
        let split = |name: &str, set: Vec<&Outcome>| {
            let at =
                |pick: fn(&(usize, usize)) -> usize, fired: &Option<(usize, usize)>| match fired {
                    Some(pair) if pick(pair) < 7 => 0,
                    Some(_) => 1,
                    None => 2,
                };
            let mut by_shortest = [0usize; 3];
            let mut by_longest = [0usize; 3];
            for o in &set {
                by_shortest[at(|(min, _)| *min, &o.fired)] += 1;
                by_longest[at(|(_, max)| *max, &o.fired)] += 1;
            }
            eprintln!(
                "evaluation {label} {name} reading lengths by shortest entry: \
                 short (<7) {}, long (>=7) {}, no learned segment {}",
                by_shortest[0], by_shortest[1], by_shortest[2]
            );
            eprintln!(
                "evaluation {label} {name} reading lengths by longest entry: \
                 only short (<7) {}, a long entry too {}, no learned segment {}",
                by_longest[0], by_longest[1], by_longest[2]
            );
            assert_eq!(by_shortest.iter().sum::<usize>(), set.len());
            assert_eq!(by_longest.iter().sum::<usize>(), set.len());
        };
        split(
            "cross-sentence",
            of_kind.iter().filter(|o| o.cross).copied().collect(),
        );
        split(
            "helped",
            of_kind
                .iter()
                .filter(|o| o.verdict == Verdict::Helped)
                .copied()
                .collect(),
        );
        split(
            "hurt",
            of_kind
                .iter()
                .filter(|o| o.verdict == Verdict::Hurt)
                .copied()
                .collect(),
        );
        assert!(hurt <= base_right && helped + base_right <= of_kind.len());
    };
    tally("");
    tally("clean");
    tally("typo");
}
