//! Front parts on the Mozc dictionary and English tables that `just lexicon` and `just english`
//! build, decoded as the keyboard decodes them.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, OnceLock};

use typo_ime::english::English;
use typo_ime::front::{FrontPart, front_parts, price, sentence_pick};
use typo_ime::learning::{self, Memory, Pick};
use typo_ime::{Candidate, DecodeResult, Decoder, DecoderParams, Keystroke, Lexicon, keystrokes};

fn decoder() -> Decoder {
    static DECODER: OnceLock<Decoder> = OnceLock::new();
    DECODER
        .get_or_init(|| {
            let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data");
            let lexicon = Lexicon::open(&data.join("lexicon/mozc.tlex"))
                .unwrap_or_else(|e| panic!("{e}; run `just lexicon`"));
            let english = English::open(
                &data.join("english/words.tew"),
                &data.join("english/letters-within.tng"),
            )
            .unwrap_or_else(|e| panic!("{e}; run `just english`"));
            Decoder::new(
                Arc::new(lexicon),
                DecoderParams {
                    left_context: true,
                    ..DecoderParams::default()
                },
            )
            .with_english(Some(Arc::new(english)))
        })
        .with_params(DecoderParams {
            left_context: true,
            ..DecoderParams::default()
        })
}

/// A composition as the keyboard holds it: the keys not yet committed and the word before them.
struct Composition {
    decoder: Decoder,
    left: Vec<u16>,
    keys: Vec<Keystroke>,
    committed: String,
}

impl Composition {
    fn new(decoder: Decoder, keys: &str) -> Self {
        Composition {
            decoder,
            left: Vec::new(),
            keys: keystrokes(keys),
            committed: String::new(),
        }
    }

    fn decode(&self) -> (DecodeResult, Vec<FrontPart>) {
        let result = self
            .decoder
            .decode_after(&self.left, &self.keys, false, 8)
            .unwrap();
        let rest = !self.committed.is_empty();
        let parts = front_parts(&self.decoder, &self.keys, &result, rest, |keys| {
            self.decoder.decode_after(&self.left, keys, true, 8)
        })
        .unwrap();
        (result, parts)
    }

    fn surfaces(parts: &[FrontPart]) -> Vec<&str> {
        parts.iter().map(|p| p.surface.as_str()).collect()
    }

    /// Commits the front part spelled `surface` and keeps the keys after it.
    fn choose(&mut self, surface: &str) -> FrontPart {
        let (_, parts) = self.decode();
        let part = parts
            .iter()
            .find(|p| p.surface == surface)
            .unwrap_or_else(|| panic!("{surface} not among {:?}", Self::surfaces(&parts)))
            .clone();
        let last = part.pick.words.last().unwrap();
        self.left = self.decoder.left_ids(&last.reading, &last.surface);
        self.keys.drain(..part.keys);
        self.committed += &part.surface;
        part
    }
}

#[test]
fn a_long_input_is_fixed_part_by_part_with_candidates_only() {
    let mut composition = Composition::new(decoder(), "kyouhaamegafurunodekasawomotteiku");
    let (whole, parts) = composition.decode();
    assert_eq!(
        whole.candidates[0].surface,
        "今日は雨がフルのでかさを持っていく"
    );
    assert_eq!(parts[0].surface, "今日は");
    assert_eq!(parts[0].keys, "kyouha".len());
    assert!(!parts[0].picked);

    composition.choose("今日は");
    composition.choose("雨が");
    let (rest, parts) = composition.decode();
    assert_eq!(rest.candidates[0].surface, "フルのでかさを持っていく");
    // The sentence splits ふるのでかさを as フルの and でかさを.
    assert_eq!(parts[0].surface, "フルの");
    let furu = composition.choose("降るので");
    assert!(furu.picked);
    let (rest, _) = composition.decode();
    composition.committed += &rest.candidates[0].surface;
    assert_eq!(composition.committed, "今日は雨が降るので傘を持っていく");
}

#[test]
fn fewer_than_three_bunsetsu_have_no_front_part() {
    for keys in ["hashi", "kyou", "nekogairu", "kasawomotteiku"] {
        let (_, parts) = Composition::new(decoder(), keys).decode();
        assert!(
            parts.is_empty(),
            "{keys}: {:?}",
            Composition::surfaces(&parts)
        );
    }
}

#[test]
fn keys_spelled_in_letters_have_no_front_part() {
    let (result, parts) = Composition::new(decoder(), "github").decode();
    assert!(result.candidates[0].english);
    assert!(parts.is_empty());
}

#[test]
fn a_typo_in_the_front_is_corrected_in_its_part() {
    // p typed for its neighbour o.
    let (result, parts) = Composition::new(decoder(), "nekpganiwaniiru").decode();
    assert_eq!(result.candidates[0].surface, "猫が庭にいる");
    assert_eq!(parts[0].surface, "猫が");
    assert_eq!(parts[0].keys, "nekpga".len());
    assert!(parts[0].corrected);
}

#[test]
fn a_typo_in_the_front_offers_no_conversion_of_the_keys_as_typed() {
    // ne typed n, then as me and as en: the first candidate keeps the keys as typed and a cheaper
    // correction comes second.
    let (_, parts) = Composition::new(decoder(), "nkogairu").decode();
    assert!(parts.is_empty(), "{:?}", Composition::surfaces(&parts));
    for keys in ["mekoganiwaniiru", "enkoganiwaniiru"] {
        let (result, parts) = Composition::new(decoder(), keys).decode();
        assert!(!result.candidates[0].corrected);
        assert_eq!(result.candidates[1].surface, "猫が庭にいる");
        assert_eq!(parts[0].surface, "猫が");
        assert!(
            parts.iter().all(|p| p.corrected),
            "{keys}: {:?}",
            Composition::surfaces(&parts)
        );
    }
}

#[test]
fn words_in_a_row_cost_what_the_decoder_charges_for_them() {
    let decoder = decoder();
    for (after, keys) in [
        (None, "kyouhaamegafurunodekasawomotteiku"),
        (Some(("を", "を")), "kashitekurenai"),
        (Some(("が", "が")), "furunodekasawomotteiku"),
    ] {
        let left = after.map_or(Vec::new(), |(r, s)| decoder.left_ids(r, s));
        let result = decoder
            .decode_after(&left, &keystrokes(keys), true, 8)
            .unwrap();
        for c in result
            .candidates
            .iter()
            .filter(|c| !c.corrected && !c.english)
        {
            let words = Pick::of(c, 0, &decoder).words;
            assert_eq!(price(&decoder, &left, &words), c.cost, "{}", c.surface);
        }
    }
}

/// The picks the keyboard learns a sentence by once `surfaces` are committed as front parts of
/// `keys` in turn and the keys left as their first candidate.
fn fixed(decoder: &Decoder, keys: &str, surfaces: &[&str]) -> (String, Vec<Pick>) {
    let mut composition = Composition::new(decoder.with_learned(None), keys);
    let mut picks = Vec::new();
    for surface in surfaces {
        picks.push(composition.choose(surface).pick);
    }
    let (rest, _) = composition.decode();
    composition.committed += &rest.candidates[0].surface;
    picks.push(learning::picks(decoder, &rest).swap_remove(0));
    (composition.committed, picks)
}

#[test]
fn a_sentence_fixed_part_by_part_comes_first_the_next_time_it_is_typed() {
    let keys = "kyouhaamegafurunodekasawomotteiku";
    let decoder = decoder();
    let (sentence, picks) = fixed(&decoder, keys, &["今日は", "雨が", "降るので"]);
    assert_eq!(sentence, "今日は雨が降るので傘を持っていく");
    let (pick, picked) = sentence_pick(&decoder, &[], &keystrokes(keys), &picks).unwrap();
    assert!(picked);
    assert!(pick.gap > 0);

    let mut memory = Memory::new();
    assert!(memory.learn(&pick, picked, decoder.lexicon().as_ref(), 20_000));
    let learned = decoder.with_learned(memory.learned());
    let again = learned.decode(&keystrokes(keys), true, 8).unwrap();
    assert_eq!(again.candidates[0].surface, sentence);
}

#[test]
fn a_sentence_fixed_part_by_part_and_ended_by_a_symbol_teaches_what_it_does_without() {
    let keys = "kyouhaamegafurunodekasawomotteiku";
    let ended = format!("{keys}。");
    let decoder = decoder();
    let parts = ["今日は", "雨が", "降るので"];
    let (sentence, picks) = fixed(&decoder, &ended, &parts);
    assert_eq!(sentence, "今日は雨が降るので傘を持っていく。");
    let (_, alone) = fixed(&decoder, keys, &parts);
    assert_eq!(picks, alone);
    assert_eq!(
        sentence_pick(&decoder, &[], &keystrokes(&ended), &picks).unwrap(),
        sentence_pick(&decoder, &[], &keystrokes(keys), &alone).unwrap()
    );
}

#[test]
fn a_sentence_fixed_part_by_part_leaves_other_inputs_with_its_parts_alone() {
    let keys = "kyouhaamegafurunodekasawomotteiku";
    let decoder = decoder();
    let others = [
        "hatawofurunode",
        "tewofurunode",
        "saikorowofurunode",
        "yukigafurunode",
        "furunode",
        "kubiwoyokonifurunode",
        "furunodesu",
        "kyouhaharedesu",
    ];
    let firsts = |decoder: &Decoder| -> Vec<String> {
        others
            .iter()
            .map(|k| {
                decoder.decode(&keystrokes(k), true, 8).unwrap().candidates[0]
                    .surface
                    .clone()
            })
            .collect()
    };
    let before = firsts(&decoder);
    assert_eq!(before[0], "旗を振るので");

    let (_, picks) = fixed(&decoder, keys, &["今日は", "雨が", "降るので"]);
    let (pick, picked) = sentence_pick(&decoder, &[], &keystrokes(keys), &picks).unwrap();
    let mut memory = Memory::new();
    assert!(memory.learn(&pick, picked, decoder.lexicon().as_ref(), 20_000));
    assert_eq!(firsts(&decoder.with_learned(memory.learned())), before);
}

/// The word before some keys, the keys and whether the decode is final.
type Request = (Vec<u16>, String, bool);

/// Decodes as the keyboard asks for them, each kept by the word before and the keys, since a
/// search over compositions decodes the same keys many times.
struct Keyboard<'a> {
    decoder: &'a Decoder,
    decodes: RefCell<HashMap<Request, DecodeResult>>,
}

/// What a search calls with each composition, the parts it offers and whether its target can
/// still be made from it.
type Visit<'a> = Option<&'a mut dyn FnMut(&Step, &[FrontPart], bool)>;

/// A composition the search reached: the parts committed from it so far, the word before the
/// keys left and those keys.
#[derive(Clone)]
struct Step {
    parts: Vec<FrontPart>,
    left: Vec<u16>,
    keys: String,
}

impl<'a> Keyboard<'a> {
    fn new(decoder: &'a Decoder) -> Self {
        Keyboard {
            decoder,
            decodes: RefCell::new(HashMap::new()),
        }
    }

    fn decode(&self, left: &[u16], keys: &str, final_: bool) -> DecodeResult {
        let key = (left.to_vec(), keys.to_owned(), final_);
        if let Some(result) = self.decodes.borrow().get(&key) {
            return result.clone();
        }
        let result = self
            .decoder
            .decode_after(left, &keystrokes(keys), final_, 8)
            .unwrap();
        self.decodes.borrow_mut().insert(key, result.clone());
        result
    }

    fn fronts(&self, step: &Step) -> Vec<FrontPart> {
        let result = self.decode(&step.left, &step.keys, false);
        front_parts(
            self.decoder,
            &keystrokes(&step.keys),
            &result,
            !step.parts.is_empty(),
            |keys| {
                let keys: String = keys.iter().map(|k| k.key).collect();
                Ok(self.decode(&step.left, &keys, true))
            },
        )
        .unwrap()
    }

    /// The whole candidates of the keys left as the strip shows them.
    fn wholes(&self, step: &Step) -> Vec<String> {
        let result = self.decode(&step.left, &step.keys, false);
        result
            .candidates
            .iter()
            .map(|c| c.surface.clone() + if c.english { "" } else { &result.pending })
            .collect()
    }

    fn after(&self, step: &Step, part: &FrontPart) -> Step {
        let last = part.pick.words.last().unwrap();
        let mut parts = step.parts.clone();
        parts.push(part.clone());
        Step {
            parts,
            left: self.decoder.left_ids(&last.reading, &last.surface),
            keys: step.keys[part.keys..].to_owned(),
        }
    }

    /// Whether `target` can be made of `keys` by taps on candidates alone, front parts in turn
    /// and then a whole candidate of the keys left. Each part converts a key at least, so the
    /// search ends.
    fn reaches(&self, keys: &str, target: &str) -> bool {
        self.search(&Self::start(keys), target, &mut None)
    }

    /// As `reaches`, calling `visit` with every composition on the way to `target`, the parts it
    /// offers and whether `target` can still be made from it.
    fn visit(
        &self,
        keys: &str,
        target: &str,
        mut visit: impl FnMut(&Step, &[FrontPart], bool),
    ) -> bool {
        self.search(&Self::start(keys), target, &mut Some(&mut visit))
    }

    fn start(keys: &str) -> Step {
        Step {
            parts: Vec::new(),
            left: Vec::new(),
            keys: keys.to_owned(),
        }
    }

    fn search(&self, step: &Step, target: &str, visit: &mut Visit) -> bool {
        let fronts = self.fronts(step);
        let mut found = self.wholes(step).iter().any(|w| w == target);
        for part in &fronts {
            if found && visit.is_none() {
                break;
            }
            if let Some(left) = target.strip_prefix(part.surface.as_str()) {
                found |= self.search(&self.after(step, part), left, visit);
            }
        }
        if let Some(visit) = visit {
            visit(step, &fronts, found);
        }
        found
    }

    /// The composition once the parts spelled `surfaces` are committed from `keys` in turn.
    fn choose(&self, keys: &str, surfaces: &[&str]) -> Step {
        let mut step = Self::start(keys);
        for surface in surfaces {
            let fronts = self.fronts(&step);
            let part = fronts
                .iter()
                .find(|p| p.surface == *surface)
                .unwrap_or_else(|| {
                    panic!("{surface} not among {:?}", Composition::surfaces(&fronts))
                });
            step = self.after(&step, part);
        }
        step
    }

    /// What the keyboard learns once the keys `step` leaves of `keys` go in as their first
    /// candidate, as Enter commits them, and the sentence that makes.
    fn lesson(&self, keys: &str, step: &Step) -> (Lesson, String) {
        let result = self.decode(&step.left, &step.keys, true);
        let mut picks: Vec<Pick> = step.parts.iter().map(|p| p.pick.clone()).collect();
        picks.push(learning::picks(self.decoder, &result).swap_remove(0));
        let sentence = step
            .parts
            .iter()
            .map(|p| p.surface.as_str())
            .collect::<String>()
            + &result.candidates[0].surface;
        let lesson = sentence_pick(self.decoder, &[], &keystrokes(keys), &picks).unwrap();
        (lesson, sentence)
    }
}

/// A pick and whether it was picked over the first candidate, as `Memory::learn` takes them.
type Lesson = (Pick, bool);

fn taught(decoder: &Decoder, lessons: &[Lesson]) -> Decoder {
    let mut memory = Memory::new();
    for (day, (pick, picked)) in (20_000..).zip(lessons) {
        memory.learn(pick, *picked, decoder.lexicon().as_ref(), day);
    }
    decoder.with_learned(memory.learned())
}

/// What a search of `target` found once `decoder` learned `lessons`.
#[derive(Debug, Default)]
struct Reach {
    /// The states `target` cannot be made from at all: as learned, or once one mistaken tap was
    /// learned on top, any front part offered on the way to `target` that does not lead to it,
    /// committed with the first candidate of the keys after it. Each with its first candidate.
    unreachable: Vec<String>,
    /// The parts committed in turn, each a piece of `target`, after which it cannot be finished.
    dead_ends: Vec<Vec<String>>,
    /// How many mistakes were tried.
    mistakes: usize,
    /// The most front parts any composition on the way offered.
    most: usize,
}

fn reach(decoder: &Decoder, lessons: &[Lesson], keys: &str, target: &str) -> Reach {
    let base = taught(decoder, lessons);
    let keyboard = Keyboard::new(&base);
    let mut mistakes = Vec::new();
    let mut found = Reach::default();
    let reached = keyboard.visit(keys, target, |step, fronts, reached| {
        let done: String = step.parts.iter().map(|p| p.surface.as_str()).collect();
        if !reached && !step.parts.is_empty() {
            found
                .dead_ends
                .push(step.parts.iter().map(|p| p.surface.clone()).collect());
        }
        found.most = found.most.max(fronts.len());
        let left = &target[done.len()..];
        for part in fronts
            .iter()
            .filter(|p| !left.starts_with(p.surface.as_str()))
        {
            mistakes.push(keyboard.after(step, part));
        }
    });
    if !reached {
        found.unreachable.push("as learned".to_owned());
    }
    let mut seen = HashSet::new();
    let states: Vec<(Decoder, String)> = mistakes
        .iter()
        .filter_map(|step| {
            let (lesson, sentence) = keyboard.lesson(keys, step);
            let words: Vec<_> = lesson
                .0
                .words
                .iter()
                .map(|w| (w.surface.clone(), w.reading.clone()))
                .collect();
            seen.insert(words).then(|| {
                let mut all = lessons.to_vec();
                all.push(lesson);
                (taught(decoder, &all), sentence)
            })
        })
        .collect();
    found.mistakes = states.len();
    let results: Vec<(bool, String, String)> = std::thread::scope(|scope| {
        let runs: Vec<_> = states
            .iter()
            .map(|(decoder, sentence)| {
                scope.spawn(move || {
                    let keyboard = Keyboard::new(decoder);
                    let first = keyboard.wholes(&Keyboard::start(keys))[0].clone();
                    (keyboard.reaches(keys, target), sentence.clone(), first)
                })
            })
            .collect();
        runs.into_iter().map(|r| r.join().unwrap()).collect()
    });
    for (reached, sentence, first) in results {
        if !reached {
            found
                .unreachable
                .push(format!("after {sentence} (first {first})"));
        }
    }
    found.dead_ends.sort();
    found.dead_ends.dedup();
    found
}

const SENTENCE: &str = "kyouhaamegafurunodekasawomotteiku";
const MEANT: &str = "今日は雨が降るので傘を持っていく";

#[test]
fn the_sentence_stays_within_reach_after_any_one_mistaken_part() {
    // 鏡は, 天が, 振るの and ふるの among them. After 振るの or ふるの, 降るので was offered
    // nowhere, since ふるので alone converts to what was learned; after 降るの, でかさを持っていく
    // offered no で.
    let found = reach(&decoder(), &[], SENTENCE, MEANT);
    assert!(
        found.unreachable.is_empty() && found.dead_ends.is_empty(),
        "{found:?}"
    );
    assert!(found.mistakes > 20, "{found:?}");
}

#[test]
fn the_sentence_learned_stays_within_reach_after_any_one_mistaken_part() {
    let decoder = decoder();
    let keyboard = Keyboard::new(&decoder);
    let step = keyboard.choose(SENTENCE, &["今日は", "雨が", "降るので"]);
    let (lesson, sentence) = keyboard.lesson(SENTENCE, &step);
    assert_eq!(sentence, MEANT);
    let found = reach(&decoder, &[lesson], SENTENCE, MEANT);
    assert!(
        found.unreachable.is_empty() && found.dead_ends.is_empty(),
        "{found:?}"
    );
}

#[test]
fn the_sentence_stays_within_reach_after_a_lesson_elsewhere() {
    // A right pick: the hand is waved, 振る, which then comes first for ふるので wherever it is
    // typed, and 降るので was offered nowhere in the sentence.
    let decoder = decoder();
    let result = decoder
        .decode(&keystrokes("tewofurunode"), true, 8)
        .unwrap();
    assert_eq!(result.candidates[1].surface, "手を振るので");
    let lesson = (learning::picks(&decoder, &result).swap_remove(1), true);
    let learned = taught(&decoder, std::slice::from_ref(&lesson));
    let keyboard = Keyboard::new(&learned);
    let step = keyboard.choose(SENTENCE, &["今日は", "雨が"]);
    let fronts = keyboard.fronts(&step);
    let surfaces = Composition::surfaces(&fronts);
    // What was learned still comes first.
    assert_eq!(&surfaces[..1], ["フルの"]);
    assert!(
        surfaces.iter().position(|s| *s == "振るので")
            < surfaces.iter().position(|s| *s == "降るので"),
        "{surfaces:?}"
    );
    let found = reach(&decoder, &[lesson], SENTENCE, MEANT);
    assert!(
        found.unreachable.is_empty() && found.dead_ends.is_empty(),
        "{found:?}"
    );
}

#[test]
fn the_sentence_stays_within_reach_after_a_mistake_and_a_lesson_elsewhere() {
    // ふるの tapped by mistake, then the hand waved: ふるので and 振るので both carry a lesson,
    // and 降るので, the first conversion with none, was offered nowhere.
    let decoder = decoder();
    let keyboard = Keyboard::new(&decoder);
    let step = keyboard.choose(SENTENCE, &["今日は", "雨が", "ふるの"]);
    let (wrong, _) = keyboard.lesson(SENTENCE, &step);
    let mistaken = taught(&decoder, std::slice::from_ref(&wrong));
    let result = mistaken
        .decode(&keystrokes("tewofurunode"), true, 8)
        .unwrap();
    let at = result
        .candidates
        .iter()
        .position(|c| c.surface == "手を振るので")
        .unwrap();
    assert!(at > 0, "{at}");
    let waved = (learning::picks(&mistaken, &result).swap_remove(at), true);
    let both = taught(&decoder, &[wrong, waved]);
    let keyboard = Keyboard::new(&both);
    assert!(keyboard.reaches(SENTENCE, MEANT));
    // What the lessons made stays offered beside it: 降るので comes after the parts there were,
    // and takes the place of none.
    assert!(keyboard.reaches(SENTENCE, "今日は雨がふるので傘を持っていく"));
    let fronts = keyboard.fronts(&keyboard.choose(SENTENCE, &["今日は", "雨が"]));
    assert_eq!(
        Composition::surfaces(&fronts),
        [
            "フルの",
            "振る",
            "振るので",
            "ふるので",
            "ふる",
            "振るの",
            "降るので",
            "フル"
        ]
    );
}

#[test]
fn two_lessons_for_the_same_keys_keep_both_conversions_offered() {
    // 箸を picked and then 橋を: both carry a lesson. Putting はしを, the first conversion with
    // none, ahead of the other conversions of the first bunsetsu's own keys took 箸を's place.
    let decoder = decoder();
    let pick = |decoder: &Decoder, surface: &str| {
        let result = decoder.decode(&keystrokes("hashiwo"), true, 8).unwrap();
        assert_eq!(result.candidates[1].surface, surface);
        (learning::picks(decoder, &result).swap_remove(1), true)
    };
    let chopsticks = pick(&decoder, "箸を");
    let bridge = pick(&taught(&decoder, std::slice::from_ref(&chopsticks)), "橋を");
    let both = taught(&decoder, &[chopsticks, bridge]);
    let keyboard = Keyboard::new(&both);
    assert!(keyboard.reaches("kyouhahashiwokainiikimasu", "今日は箸を買いにいきます"));
}

#[test]
fn a_mistake_put_right_by_parts_comes_first_no_more() {
    let decoder = decoder();
    let keyboard = Keyboard::new(&decoder);
    let step = keyboard.choose(SENTENCE, &["今日は", "雨が", "振るの"]);
    let (wrong, sentence) = keyboard.lesson(SENTENCE, &step);
    let start = Keyboard::start(SENTENCE);
    let mistaken = taught(&decoder, std::slice::from_ref(&wrong));
    let keyboard = Keyboard::new(&mistaken);
    assert_eq!(keyboard.wholes(&start)[0], sentence);
    let step = keyboard.choose(SENTENCE, &["今日は", "雨が", "降るので"]);
    let (right, meant) = keyboard.lesson(SENTENCE, &step);
    assert_eq!(meant, MEANT);
    let both = taught(&decoder, &[wrong, right]);
    assert_eq!(Keyboard::new(&both).wholes(&start)[0], MEANT);
}

#[test]
fn a_lesson_inside_the_first_bunsetsu_keeps_what_it_overtook_offered() {
    // A tap on 機能はとも and Enter on the rest learn 機能はとも立ちと…, after which 機能
    // comes first for kinou alone and the first bunsetsu is 機能はとも.
    let keys = "kinouhatomodachitoeigawominiikimashita";
    let decoder = decoder();
    let keyboard = Keyboard::new(&decoder);
    let (lesson, sentence) = keyboard.lesson(keys, &keyboard.choose(keys, &["機能はとも"]));
    assert_eq!(sentence, "機能はとも立ちと映画を見に行きました");
    let learned = taught(&decoder, &[lesson]);
    let keyboard = Keyboard::new(&learned);
    let fronts = keyboard.fronts(&Keyboard::start(keys));
    assert!(
        fronts.iter().any(|p| p.surface.starts_with("昨日")),
        "{:?}",
        Composition::surfaces(&fronts)
    );
    assert!(keyboard.reaches(keys, "昨日は友達と映画を見に行きました"));
}

#[test]
fn the_keys_left_after_a_part_are_put_right_to_their_end() {
    let keyboard_decoder = decoder();
    let keyboard = Keyboard::new(&keyboard_decoder);
    // 降るの for 降るので leaves でかさを持っていく, two bunsetsu, whose で the dictionary's
    // words do not end at.
    let step = keyboard.choose(SENTENCE, &["今日は", "雨が", "降るの", "で"]);
    assert_eq!(keyboard.wholes(&step)[0], "傘を持っていく");
}

/// The search on other long sentences, with what it finds:
/// `cargo test -p typo-ime --test front other_sentences -- --ignored --nocapture`.
#[test]
#[ignore]
fn other_sentences_stay_within_reach_after_any_one_mistaken_part() {
    let decoder = decoder();
    for (keys, meant, dead_ends) in [
        (
            "ashitanokaigihajuujikarahajimarimasu",
            "明日の会議は十時から始まります",
            &[][..],
        ),
        (
            "kinouhatomodachitoeigawominiikimashita",
            "昨日は友達と映画を見に行きました",
            &[],
        ),
        // 乳 is not among the conversions of にゅう after 牛, nor 飯 of はん after ご, so the
        // pieces of a word the dictionary holds whole cannot be finished.
        (
            "kaerinisu-pa-degyuunyuuwokattekite",
            "帰りにスーパーで牛乳を買ってきて",
            &["牛"],
        ),
        (
            "denshagaokureteirunodesukoshiokuremasu",
            "電車が遅れているので少し遅れます",
            &[],
        ),
        (
            "watashihamainichiasagohanwotabemasu",
            "私は毎日朝ご飯を食べます",
            &["ご"],
        ),
    ] {
        let start = std::time::Instant::now();
        let first = decoder
            .decode(&keystrokes(keys), true, 8)
            .unwrap()
            .candidates[0]
            .surface
            .clone();
        let found = reach(&decoder, &[], keys, meant);
        eprintln!(
            "{meant} (first {first}): {} mistakes tried, unreachable {:?}, dead ends {:?}, at most {} parts, {:.1} s",
            found.mistakes,
            found.unreachable,
            found.dead_ends,
            found.most,
            start.elapsed().as_secs_f64()
        );
        assert!(found.unreachable.is_empty(), "{meant}: {found:?}");
        assert!(
            found
                .dead_ends
                .iter()
                .all(|parts| dead_ends.contains(&parts.last().unwrap().as_str())),
            "{meant}: {found:?}"
        );
    }
}

fn letters_only(keys: impl IntoIterator<Item = char>) -> bool {
    keys.into_iter().all(|k| k.is_ascii_lowercase() || k == '-')
}

fn shows_number(surface: &str) -> bool {
    surface.chars().any(char::is_numeric)
}

/// Beside a digit the user typed, the numbers each candidate shows are exactly the digits typed:
/// in the strip, the baseline, the list and the front parts, no word read from letters shows one,
/// as 2位 for にい, 5 for ご or 3デッキ for さんでっき would. Letters alone still read 2位.
#[test]
fn no_candidate_shows_a_number_the_keys_did_not_type() {
    for keys in [
        "nii2",
        "2nii",
        "ohiruha12jihanngo",
        "ohiruha12jihanngoroninarimasu",
        "goukeide5tenn、6500enndesu",
        "kyouhaniidattanode5kaimeninarimasu",
        "5、sanndekki",
        "sanndekkini5kaiikimashita",
        "sannhausuni2kaiikimashita",
        "sanndekkinoue、5kaimeninarimasu",
    ] {
        let composition = Composition::new(decoder(), keys);
        let (result, parts) = composition.decode();
        let more = composition.decoder.more(&[], &result, 40);
        for c in result
            .candidates
            .iter()
            .chain(&result.baseline)
            .chain(&more)
        {
            let shown: String = c.segments.iter().map(|s| s.surface.as_str()).collect();
            assert_eq!(shown, c.surface, "{keys}");
            for s in &c.segments {
                if letters_only(s.observed.chars()) {
                    assert!(!shows_number(&s.surface), "{keys}: {}", c.surface);
                }
            }
        }
        for part in &parts {
            if letters_only(composition.keys[..part.keys].iter().map(|k| k.key)) {
                assert!(!shows_number(&part.surface), "{keys}: {}", part.surface);
            }
        }
    }
    let (result, _) = Composition::new(decoder(), "nii").decode();
    assert!(result.candidates.iter().any(|c| c.surface == "2位"));
}

/// A run of digits is one number for front parts as it is one word in the lattice: no part ends
/// inside 12, nor when the keys left after a part begin with it.
#[test]
fn no_front_part_ends_inside_a_run_of_digits() {
    let mut composition = Composition::new(decoder(), "ohiruha12jihanngoroninarimasu");
    let inside = |c: &Composition, part: &FrontPart| {
        let keys: Vec<char> = c.keys.iter().map(|k| k.key).collect();
        keys[part.keys - 1].is_ascii_digit() && keys[part.keys].is_ascii_digit()
    };
    let (_, parts) = composition.decode();
    assert!(!parts.is_empty());
    assert!(
        !parts.iter().any(|p| inside(&composition, p)),
        "{:?}",
        Composition::surfaces(&parts)
    );
    composition.choose("お昼は");
    let (_, parts) = composition.decode();
    assert!(!parts.is_empty());
    assert!(
        !parts.iter().any(|p| inside(&composition, p)),
        "{:?}",
        Composition::surfaces(&parts)
    );
}

/// A symbol alone changes nothing the letters read: only a typed digit keeps a number from a
/// word read from letters. The number words 2階, 3D, B5, 2位 and 3デッキ stay in the strip when 。,
/// ！ or ？ ends the keys or 、 and です follow them, as they are in it without the symbol. Their
/// places can differ: the symbol connects to the last word as Mozc's 句点 does, not as the end
/// of the sentence (にい reads にい first, にい。 reads 2位。 first).
#[test]
fn a_symbol_alone_keeps_the_numbers_letters_read() {
    let strip = |keys: &str| -> Vec<String> {
        let (result, _) = Composition::new(decoder(), keys).decode();
        result
            .candidates
            .iter()
            .map(|c| c.surface.clone())
            .collect()
    };
    for (keys, word) in [
        ("nikai", "2階"),
        ("suri-dhi-", "3D"),
        ("bi-go", "B5"),
        ("nii", "2位"),
        ("sanndekki", "3デッキ"),
    ] {
        let alone = strip(keys);
        assert!(alone.iter().any(|s| s == word), "{keys}: {alone:?}");
        for symbol in ["。", "！", "？"] {
            let ended = strip(&format!("{keys}{symbol}"));
            assert!(
                ended.contains(&format!("{word}{symbol}")),
                "{keys}{symbol}: {ended:?}"
            );
        }
        let inner = strip(&format!("{keys}、desu"));
        assert!(
            inner.iter().any(|s| s.starts_with(&format!("{word}、"))),
            "{keys}、desu: {inner:?}"
        );
    }
    // The list's spellings and the front parts, as the strip.
    let numbered = |keys: &str| {
        let composition = Composition::new(decoder(), keys);
        let (result, parts) = composition.decode();
        let listed = composition.decoder.more(&[], &result, 40);
        (
            listed.iter().any(|c| shows_number(&c.surface)),
            parts.iter().any(|p| shows_number(&p.surface)),
        )
    };
    assert!(numbered("sanndenki").0 && numbered("、sanndenki").0);
    assert!(numbered("sanndekkinoueniagarimashita").1);
    assert!(numbered("sanndekkinoueniagarimashita。").1);
    // A symbol between letters leaves the numbers of the parts its leading keys read alone too.
    for (keys, part) in [
        ("nikainiagatte、mattetekudasai", "2回"),
        ("sankaimenoheyade、matteimasu", "3回"),
    ] {
        let (_, parts) = Composition::new(decoder(), keys).decode();
        assert!(
            parts.iter().any(|p| p.surface == part),
            "{keys}: {:?}",
            Composition::surfaces(&parts)
        );
    }
}

/// Whether keys of letters and then `symbols` give a keyboard what the letters alone give it as
/// Enter reads them, each candidate with the symbols after it as typed: the strip and baseline
/// as typed and at a commit, the open list's additions, the front parts, and what each teaches.
fn ended_as_the_letters(letters: &str, symbols: &str) -> Result<(), String> {
    let decoder = decoder();
    let alone = keystrokes(letters);
    let keys = keystrokes(&format!("{letters}{symbols}"));
    let fail = |what: &str| Err(format!("{letters}{symbols}: {what}"));
    let without = |c: &Candidate| -> Option<Candidate> {
        let at = c.segments.len().checked_sub(symbols.chars().count())?;
        let tail = &c.segments[at..];
        let typed = tail.iter().zip(symbols.chars()).all(|(s, k)| {
            s.observed == k.to_string() && s.surface == s.observed && s.reading == s.observed
        });
        if !typed {
            return None;
        }
        Some(Candidate {
            surface: c.surface.strip_suffix(symbols)?.to_owned(),
            reading: c.reading.strip_suffix(symbols)?.to_owned(),
            romaji: c.romaji.strip_suffix(symbols)?.to_owned(),
            segments: c.segments[..at].to_vec(),
            ..c.clone()
        })
    };
    let all_without = |cs: &[Candidate]| cs.iter().map(without).collect::<Option<Vec<_>>>();
    let want = decoder.decode_after(&[], &alone, true, 8).unwrap();
    let mut got = None;
    for final_ in [true, false] {
        let result = decoder.decode_after(&[], &keys, final_, 8).unwrap();
        if all_without(&result.candidates).as_ref() != Some(&want.candidates) {
            return fail(&format!("strip, final {final_}"));
        }
        if result.baseline.as_ref().map(without) != want.baseline.as_ref().map(|b| Some(b.clone()))
        {
            return fail(&format!("baseline, final {final_}"));
        }
        if result.auto_apply != (final_ && want.auto_apply)
            || result.preedit != format!("{}{symbols}", want.preedit)
            || !result.pending.is_empty()
        {
            return fail(&format!("auto apply, preedit or pending, final {final_}"));
        }
        got = Some(result);
    }
    let got = got.unwrap();
    let added = decoder.more(&[], &got, 40);
    let want_added = decoder.more(&[], &want, 40);
    if all_without(&added).as_ref() != Some(&want_added) {
        return fail("the open list");
    }
    let with_list = |r: &DecodeResult, more: Vec<Candidate>| DecodeResult {
        candidates: r.candidates.iter().cloned().chain(more).collect(),
        ..r.clone()
    };
    if learning::picks(&decoder, &with_list(&got, added))
        != learning::picks(&decoder, &with_list(&want, want_added))
    {
        return fail("what the picks teach");
    }
    for rest in [false, true] {
        let parts = |keys: &[Keystroke], result: &DecodeResult| {
            front_parts(&decoder, keys, result, rest, |keys| {
                decoder.decode_after(&[], keys, true, 8)
            })
            .unwrap()
        };
        if parts(&keys, &got) != parts(&alone, &want) {
            return fail(&format!("front parts, rest {rest}"));
        }
    }
    Ok(())
}

#[test]
fn symbols_after_letters_follow_every_conversion_of_the_letters() {
    for letters in [
        // kikan, brain and kyouhaamegafurunon are among the 954 pairs too.
        "kikan",
        "sugoi",
        "nii",
        "brain",
        "kyouhaamegafurunode",
        "kyouhaamegafurunon",
        "sanndekkinoueniagarimashita",
        "kak",
        // From the 954 pairs, two of them typos.
        "kyounoyoruhaaitemasuka",
        "ekinokaisatsudematterune",
        "nimotsugatodoiayo",
        "eiganocihkettohanimaidesannzennroppyakuenndeshita",
    ] {
        for symbols in ["。", "！", "？", "！？", "…", "。。"] {
            ended_as_the_letters(letters, symbols).unwrap();
        }
    }
}

/// Every pair of a letter-only input of `SYMBOL_PAIRS` (a TSV with the keys in its second
/// column) and 。, ！ or ？ after it.
#[test]
#[ignore = "takes minutes; run with SYMBOL_PAIRS set"]
fn symbols_after_letters_follow_every_conversion_of_the_letters_in_every_pair() {
    let path = std::env::var("SYMBOL_PAIRS").expect("SYMBOL_PAIRS");
    let inputs = std::fs::read_to_string(path).unwrap();
    let letters: Vec<&str> = inputs
        .lines()
        .filter_map(|l| l.split('\t').nth(1))
        .filter(|k| !k.is_empty() && k.chars().all(|c| c.is_ascii_lowercase() || c == '-'))
        .collect();
    let mut failed = Vec::new();
    let mut pairs = 0;
    for letters in letters {
        for symbols in ["。", "！", "？"] {
            pairs += 1;
            if let Err(e) = ended_as_the_letters(letters, symbols) {
                failed.push(e);
            }
        }
    }
    println!(
        "{} of {pairs} pairs as the letters alone",
        pairs - failed.len()
    );
    assert!(failed.is_empty(), "{failed:#?}");
}

/// Measures, over the letter-only inputs of `INNER_INPUTS` (a TSV with the keys in its second
/// column and the sentence meant in its third), the strip with a 、 typed at the first clause
/// boundary of the sentence meant against the strip of the same keys without it, at each beam
/// of `INNER_BEAMS` (default 6) where the 、 is typed.
#[test]
#[ignore = "a measurement; run with INNER_INPUTS set"]
fn measure_an_inner_comma() {
    use learning::{Pos, pos};
    use std::collections::BTreeMap;
    let path = std::env::var("INNER_INPUTS").expect("INNER_INPUTS");
    let beams: Vec<usize> = std::env::var("INNER_BEAMS")
        .unwrap_or_else(|_| "6".into())
        .split(',')
        .map(|b| b.parse().unwrap())
        .collect();
    let inputs = std::fs::read_to_string(path).unwrap();
    let clause_ends = [
        "は",
        "が",
        "ので",
        "から",
        "けど",
        "けれど",
        "て",
        "で",
        "ば",
        "たら",
        "し",
        "も",
    ];
    let plain = decoder();
    let (mut unbounded, mut unfound, mut placed) = (0, 0, Vec::new());
    for line in inputs.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        let (Some(keys), Some(meant)) = (cols.get(1), cols.get(2)) else {
            continue;
        };
        if !keys.chars().all(|c| c.is_ascii_lowercase() || c == '-') {
            continue;
        }
        let strokes = keystrokes(keys);
        let found = [8, 200].into_iter().find_map(|limit| {
            plain
                .decode(&strokes, true, limit)
                .unwrap()
                .candidates
                .into_iter()
                .find(|c| c.surface == *meant)
        });
        let Some(found) = found else {
            unfound += 1;
            continue;
        };
        let (mut at, mut surface) = (0, String::new());
        let boundaries: Vec<(usize, String)> = found
            .segments
            .windows(2)
            .filter_map(|w| {
                at += w[0].observed.chars().count();
                surface += &w[0].surface;
                (clause_ends.contains(&w[0].surface.as_str())
                    && matches!(pos(w[1].lid), Pos::Content | Pos::Prefix))
                .then(|| (at, surface.clone()))
            })
            .collect();
        if boundaries.is_empty() {
            unbounded += 1;
        }
        let chars: Vec<char> = keys.chars().collect();
        for (at, front) in boundaries {
            let with: String = chars[..at]
                .iter()
                .chain(&['、'])
                .chain(&chars[at..])
                .collect();
            let meant_with = format!("{front}、{}", &meant[front.len()..]);
            placed.push((keys.to_string(), meant.to_string(), with, meant_with));
        }
    }
    println!(
        "{} keys with a 、 placed, one at each clause boundary; skipped: {unfound} inputs whose sentence meant the decoder does not find, {unbounded} with no clause boundary",
        placed.len()
    );
    let strip = |decoder: &Decoder, keys: &str| -> Vec<String> {
        decoder
            .decode(&keystrokes(keys), true, 8)
            .unwrap()
            .candidates
            .into_iter()
            .map(|c| c.surface)
            .collect()
    };
    let report = |name: &str, rows: &[(Vec<String>, String)]| {
        let mut lengths = BTreeMap::new();
        for (s, _) in rows {
            *lengths.entry(s.len()).or_insert(0) += 1;
        }
        let first = rows.iter().filter(|(s, m)| s.first() == Some(m)).count();
        let shown = rows.iter().filter(|(s, m)| s.contains(m)).count();
        println!("{name}: lengths {lengths:?}, meant first {first}, in the strip {shown}");
    };
    let alone: Vec<_> = placed
        .iter()
        .map(|(keys, meant, _, _)| (strip(&plain, keys), meant.clone()))
        .collect();
    report("without the 、, beam 6", &alone);
    for &beam in &beams {
        let wide = plain.with_params(DecoderParams {
            left_context: true,
            beam,
            ..DecoderParams::default()
        });
        let with: Vec<_> = placed
            .iter()
            .map(|(_, _, keys, meant)| (strip(&wide, keys), meant.clone()))
            .collect();
        report(&format!("with the 、, beam {beam}"), &with);
        let shorter = with
            .iter()
            .zip(&alone)
            .filter(|((w, _), (a, _))| w.len() < a.len())
            .count();
        let lost: Vec<_> = with
            .iter()
            .zip(&alone)
            .filter(|((w, m), (a, n))| a.first() == Some(n) && w.first() != Some(m))
            .collect();
        for ((w, m), _) in &lost {
            println!("    meant {m}, first {:?}", w.first());
        }
        for ((w, m), (a, _)) in with
            .iter()
            .zip(&alone)
            .filter(|((w, _), (a, _))| w.len() < a.len())
        {
            println!("    shorter: meant {m}: {w:?} against {a:?}");
        }
        let head_lost = lost.len();
        let head_won = with
            .iter()
            .zip(&alone)
            .filter(|((w, m), (a, n))| a.first() != Some(n) && w.first() == Some(m))
            .count();
        println!(
            "  beam {beam}: strip shorter than without {shorter}, meant first lost {head_lost}, won {head_won}"
        );
    }
}

/// A 、 typed between two bunsetsu of the letters' first candidate keeps it first, the 、 in
/// it, and the strip as long: the word before the 、 connects to the word after it as if the
/// 、 were not there. 荷物が、 would otherwise lose to に持つが、, whose conjunctive が takes a
/// comma more cheaply.
#[test]
fn a_comma_between_letters_keeps_their_first_candidate_and_strip() {
    let decoder = decoder();
    for (before, after) in [
        ("nimotsuga", "todoitayo"),
        ("nimotsuga", "todoiayo"),
        ("kyouha", "amegafurunode"),
        ("kaeriha", "nanjigoroninaru"),
        ("ekimaede", "machiawaseshiyou"),
        ("chikokushisounanode", "sakiniittete"),
    ] {
        let alone = decoder
            .decode(&keystrokes(&format!("{before}{after}")), true, 8)
            .unwrap();
        let with = decoder
            .decode(&keystrokes(&format!("{before}、{after}")), true, 8)
            .unwrap();
        let first = &alone.candidates[0];
        let mut keys = 0;
        let at = first
            .segments
            .iter()
            .position(|s| {
                keys += s.observed.chars().count();
                keys == before.len()
            })
            .unwrap_or_else(|| panic!("{before}|{after}: {}", first.surface));
        let front: String = first.segments[..=at]
            .iter()
            .map(|s| s.surface.as_str())
            .collect();
        let meant = format!("{front}、{}", &first.surface[front.len()..]);
        assert_eq!(with.candidates[0].surface, meant, "{before}、{after}");
        assert!(
            with.candidates.len() >= alone.candidates.len(),
            "{before}、{after}"
        );
    }
}

/// A candidate with a 、 between letters that the user picks comes first the next time, as the
/// same candidate without the 、 does.
#[test]
fn a_pick_with_a_comma_between_letters_comes_first_the_next_time() {
    let decoder = decoder().with_learned(None);
    let firsts = |keys: &str| -> Vec<bool> {
        let keys = keystrokes(keys);
        let result = decoder.decode(&keys, true, 8).unwrap();
        let picks = learning::picks(&decoder, &result);
        (0..result.candidates.len())
            .map(|at| {
                let mut memory = Memory::new();
                memory.learn(&picks[at], true, decoder.lexicon().as_ref(), 20_000);
                let learned = decoder.with_learned(memory.learned());
                let again = learned.decode(&keys, true, 8).unwrap();
                again.candidates[0].surface == result.candidates[at].surface
            })
            .collect()
    };
    for (before, after) in [("nimotsuga", "todoitayo"), ("kyouha", "amegafurunode")] {
        let alone = firsts(&format!("{before}{after}"));
        let with = firsts(&format!("{before}、{after}"));
        println!("{before}|{after}: {alone:?} {with:?}");
        assert!(
            with.iter().zip(&alone).all(|(w, a)| w >= a),
            "{before}、{after}"
        );
    }
}

/// A spelling the open list adds, picked with a 、 between letters, comes first the next time
/// as the same spelling without the 、 does.
#[test]
fn a_pick_from_the_list_with_a_comma_between_letters_comes_first_the_next_time() {
    let decoder = decoder().with_learned(None);
    let firsts = |keys: &str| -> Vec<bool> {
        let keys = keystrokes(keys);
        let result = decoder.decode(&keys, true, 8).unwrap();
        let added = decoder.more(&[], &result, 40);
        let all = DecodeResult {
            candidates: result.candidates.iter().cloned().chain(added).collect(),
            ..result.clone()
        };
        let picks = learning::picks(&decoder, &all);
        (result.candidates.len()..all.candidates.len())
            .map(|at| {
                let mut memory = Memory::new();
                memory.learn(&picks[at], true, decoder.lexicon().as_ref(), 20_000);
                let learned = decoder.with_learned(memory.learned());
                let again = learned.decode(&keys, true, 8).unwrap();
                again.candidates[0].surface == all.candidates[at].surface
            })
            .collect()
    };
    for (before, after) in [("nimotsuga", "todoitayo"), ("kyouha", "amegafurunode")] {
        let alone = firsts(&format!("{before}{after}"));
        let with = firsts(&format!("{before}、{after}"));
        println!("{before}|{after}: {alone:?} {with:?}");
        assert_eq!(with.len(), alone.len(), "{before}、{after}");
        assert!(
            with.iter().zip(&alone).all(|(w, a)| w >= a),
            "{before}、{after}"
        );
    }
}

/// A sentence with a 、 fixed part by part, where the decoder put another first, comes first the
/// next time it is typed.
#[test]
fn a_sentence_with_a_comma_fixed_part_by_part_comes_first_the_next_time() {
    let keys = "kyouhaamegafurunodekasawo、motteiku";
    let decoder = decoder();
    let typed = decoder.decode(&keystrokes(keys), true, 8).unwrap();
    let (sentence, picks) = fixed(&decoder, keys, &["今日は", "雨が", "降るので"]);
    assert_eq!(sentence, "今日は雨が降るので傘を、持っていく");
    assert_ne!(typed.candidates[0].surface, sentence);
    let (pick, picked) = sentence_pick(&decoder, &[], &keystrokes(keys), &picks).unwrap();
    assert!(picked);
    let mut memory = Memory::new();
    assert!(memory.learn(&pick, picked, decoder.lexicon().as_ref(), 20_000));
    let learned = decoder.with_learned(memory.learned());
    let again = learned.decode(&keystrokes(keys), true, 8).unwrap();
    assert_eq!(again.candidates[0].surface, sentence);
}

#[test]
fn word_interiors_are_list_only_but_boundary_repairs_stay_on_the_strip() {
    let decoder = decoder();
    let left = decoder.left_ids("は", "は");
    // All these readings spell one known word, with no earlier or later boundary to repair.
    // Check the outcome of cutting independently, with a separate decode of the remaining keys.
    let mut words = 0;
    let mut damaging = 0;
    for keys in [
        "arigatou",
        "yoroshiku",
        "ohayou",
        "omedetou",
        "itadaku",
        "sayonara",
        "tatoeba",
        "sumimasenn",
        "abunai",
        "kashikomarimashita",
        "konnichiwa",
        "oyasumi",
    ] {
        let keys = keystrokes(keys);
        let result = decoder.decode_after(&left, &keys, false, 8).unwrap();
        let top = result.top().unwrap();
        let [one] = top.segments.as_slice() else {
            continue;
        };
        if top.corrected
            || top.english
            || !decoder
                .lexicon()
                .lookup(&one.reading)
                .any(|e| e.surface == one.surface)
        {
            continue;
        }
        words += 1;
        let mut parts = front_parts(&decoder, &keys, &result, true, |keys| {
            decoder.decode_after(&left, keys, true, 8)
        })
        .unwrap();
        typo_ime::front::protect_words(&decoder, &keys, &result, &mut parts, |left, keys| {
            decoder.decode_after(left, keys, true, 8)
        });
        for part in parts {
            if part.corrected || part.keys >= one.observed.chars().count() {
                continue;
            }
            let last = part.pick.words.last().unwrap();
            let after = decoder.left_ids(&last.reading, &last.surface);
            let rest = decoder
                .decode_after(&after, &keys[part.keys..], true, 8)
                .unwrap();
            if part.surface.clone() + rest.commit_text() != top.surface {
                damaging += 1;
                assert!(part.list_only, "{top:?}: {part:?}");
            }
        }
    }
    assert!(
        words >= 6 && damaging >= 15,
        "{words} words, {damaging} cuts"
    );

    // The expected repair consumes the old でか/さ boundary in 傘, then rejoins before を.
    // Extend the keys in several ways without changing that expected seam.
    let mut repairs = 0;
    let after = decoder.left_ids("が", "が");
    for end in [
        "",
        "mo",
        "motte",
        "motteiku",
        "motteikimasu",
        "sashite",
        "sashita",
    ] {
        let keys = keystrokes(&format!("furunodekasawo{end}"));
        let result = decoder.decode_after(&after, &keys, false, 8).unwrap();
        let top = result.top().unwrap();
        if top.corrected
            || !top
                .segments
                .windows(2)
                .any(|s| s[0].reading == "でか" && s[1].reading == "さ")
        {
            continue;
        }
        let mut parts = front_parts(&decoder, &keys, &result, true, |keys| {
            decoder.decode_after(&after, keys, true, 8)
        })
        .unwrap();
        typo_ime::front::protect_words(&decoder, &keys, &result, &mut parts, |left, keys| {
            decoder.decode_after(left, keys, true, 8)
        });
        let part = parts
            .iter()
            .find(|part| part.surface == "降るので")
            .unwrap_or_else(|| panic!("{top:?}: missing the repair in {parts:?}"));
        let last = part.pick.words.last().unwrap();
        let left = decoder.left_ids(&last.reading, &last.surface);
        let tail = decoder
            .decode_after(&left, &keys[part.keys..], true, 8)
            .unwrap();
        assert!(tail.commit_text().starts_with("傘を"), "{tail:?}");
        assert!(!part.list_only, "{top:?}: {part:?}");
        repairs += 1;
    }
    assert!(repairs >= 3, "{repairs} repairs checked");
    eprintln!("{words} known words, {damaging} dangerous cuts, {repairs} verified repairs");
}

#[test]
fn the_whole_words_before_a_sentence_keep_their_front_positions() {
    let field = Composition::new(decoder(), "kyouhaarigatouwoiimashita");
    let (result, mut parts) = field.decode();
    assert_eq!(parts[0].surface, "今日は");
    assert_eq!(parts[1].surface, "今日");
    typo_ime::front::protect_words(
        &field.decoder,
        &field.keys,
        &result,
        &mut parts,
        |left, keys| field.decoder.decode_after(left, keys, true, 8),
    );
    assert!(!parts[0].list_only && !parts[1].list_only);
}
