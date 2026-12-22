//! Trials typed on the phone in the app's collection screen (docs/api.md, Trial records): the
//! decoder replayed on their taps and scored as the synthetic set is, and every keyboard scored on
//! the text it left in the field.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use typo_ime::Keystroke;
use typo_ime::keyboard::{LAYOUT_VERSION, iphone_keyboard, iphone_romaji};
use typo_ime::romaji::default_table;

use crate::data::{Edit, Result, Sample};
use crate::eval::{Ordered, Outcome};
use crate::py;

#[derive(Clone, Debug, Deserialize)]
pub struct Record {
    pub id: String,
    pub prompt_id: String,
    pub prompt: String,
    pub reading: String,
    #[serde(default)]
    pub grip: Option<String>,
    /// Absent in the records of the old web page.
    #[serde(default)]
    pub keyboard: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub live_conversion: bool,
    #[serde(default)]
    pub backspace_enabled: Option<bool>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub elapsed_ms: Option<f64>,
    #[serde(default)]
    pub deletions: Option<u32>,
    #[serde(default)]
    pub backspaces: Option<u32>,
    /// Keys Typo 日本語 saw that are in no composition, such as keys erased to nothing
    /// with no composition after them. Absent before the field existed.
    #[serde(default)]
    pub uncommitted: Option<u32>,
    /// Keys of the number and symbol pages Typo 日本語 saw, erased ones included. Absent when
    /// there were none and before the field existed; such keys still in the taps tell those.
    #[serde(default)]
    pub off_page_keys: Option<u32>,
    pub taps: Vec<RecordTap>,
    #[serde(default)]
    pub layout: Option<RecordLayout>,
    #[serde(default)]
    pub compositions: Option<Vec<RecordComposition>>,
    /// Present on the typing game's records.
    #[serde(default)]
    pub game: Option<RecordGame>,
}

/// What the typing game says of its record. `mixed` is absent on records written before the
/// game set it. Its `measured` flag is not read: `Record::left_out` derives it again.
#[derive(Clone, Debug, Deserialize)]
pub struct RecordGame {
    pub outcome: String,
    #[serde(default)]
    pub mixed: Option<bool>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RecordTap {
    pub key: String,
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RecordLayout {
    pub name: String,
    pub version: u32,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RecordComposition {
    pub text: String,
    pub end: String,
    pub candidate: Option<usize>,
    pub whole: bool,
    /// The taps it reads, and every letter key it saw, erased ones included.
    #[serde(default)]
    pub keys: usize,
    #[serde(default)]
    pub typed: usize,
}

impl Record {
    /// The keyboard and how the prompt was typed, e.g. "typo/no-fix". The old web page had our
    /// decoder and no field, and its backspace switch is what the mode records now.
    pub fn setup(&self) -> String {
        let keyboard = self.keyboard.as_deref().unwrap_or("web");
        let mode = self.mode.clone().unwrap_or_else(|| {
            if self.backspace_enabled == Some(true) {
                "fix".into()
            } else {
                "no-fix".into()
            }
        });
        let live = if self.live_conversion { "/live" } else { "" };
        format!("{keyboard}/{mode}{live}")
    }

    /// Why a game record is not measured, if it is not: the game's one test (`GameInfo.measured`
    /// in ios/Shared/Game.swift), which is a saved time above zero in whole milliseconds, one
    /// keyboard, and the app kept in front. The same records stay out of every measure here.
    pub fn left_out(&self) -> Option<&'static str> {
        let game = self.game.as_ref()?;
        if game.outcome == "interrupted" {
            Some("interrupted")
        } else if game.mixed == Some(true) {
            Some("mixed keyboards")
        } else if self.elapsed_ms.is_none_or(|ms| ms.round() <= 0.0) {
            Some("no time")
        } else {
            None
        }
    }

    pub fn has_shifted_taps(&self) -> bool {
        self.taps.iter().any(|tap| {
            tap.key
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_uppercase)
        })
    }

    /// Why the taps cannot be replayed as one decode of the prompt, if they cannot.
    pub fn unreplayable(&self) -> Option<&'static str> {
        if self.taps.is_empty() {
            return Some("no taps");
        }
        let layout = iphone_keyboard();
        match &self.layout {
            Some(l) if l.name == layout.name && l.version == LAYOUT_VERSION => {}
            // Version 1 put the origin at the top of the letter rows in 39 pt units, so its taps
            // would land about a row high on the current layout.
            _ => return Some("older layout"),
        }
        // Keys of the number and symbol pages join the composition since they convert with it;
        // their points are on another page, and the generator models letter taps only. One typed
        // and erased leaves the taps but not the trial: its typed count and the time it took do.
        let letters = iphone_romaji();
        let off_page = |t: &RecordTap| {
            let mut chars = t.key.chars();
            !matches!((chars.next(), chars.next()), (Some(k), None) if letters.char_keys().any(|(c, _)| c == k.to_ascii_lowercase()))
        };
        if self.off_page_keys.is_some_and(|keys| keys > 0) || self.taps.iter().any(off_page) {
            return Some("keys off the letter page");
        }
        match self.compositions.as_deref() {
            Some([one]) if one.whole => None,
            Some([_]) => Some("held kana"),
            Some(_) => Some("several compositions"),
            None => None,
        }
    }

    fn keystrokes(&self) -> Result<Vec<Keystroke>> {
        let letters = iphone_romaji();
        self.taps
            .iter()
            .map(|tap| {
                let mut chars = tap.key.chars();
                match (chars.next(), chars.next()) {
                    (Some(key), None)
                        if letters
                            .char_keys()
                            .any(|(k, _)| k == key.to_ascii_lowercase()) =>
                    {
                        Ok(Keystroke::at(key, tap.x, tap.y))
                    }
                    _ => Err(format!("{}: key {:?} is not a letter key", self.id, tap.key).into()),
                }
            })
            .collect()
    }

    /// The device committed the decoder's own pick with Enter, so a replay should give the same text.
    fn committed_pick(&self) -> Option<&str> {
        match self.compositions.as_deref() {
            Some([one]) if one.end == "enter" && one.candidate.is_none() => Some(&one.text),
            _ => None,
        }
    }
}

/// The halves of the split by prompt id in docs/experiments.md: only the fit half may set
/// anything, and the held half is for checking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Half {
    Fit,
    Held,
}

const FIT_PROMPTS: [&str; 15] = [
    "p001", "p002", "p003", "p006", "p007", "p008", "p011", "p013", "p015", "p018", "p019", "p023",
    "p026", "p029", "p030",
];
const HELD_PROMPTS: [&str; 15] = [
    "p004", "p005", "p009", "p010", "p012", "p014", "p016", "p017", "p020", "p021", "p022", "p024",
    "p025", "p027", "p028",
];

/// None for a prompt the split does not list.
pub fn half(prompt_id: &str) -> Option<Half> {
    if FIT_PROMPTS.contains(&prompt_id) {
        Some(Half::Fit)
    } else if HELD_PROMPTS.contains(&prompt_id) {
        Some(Half::Held)
    } else {
        None
    }
}

pub fn load(paths: &[impl AsRef<Path>]) -> Result<Vec<Record>> {
    let mut records = Vec::new();
    for path in paths {
        let path = path.as_ref();
        let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        for (i, line) in text
            .lines()
            .enumerate()
            .filter(|(_, l)| !l.trim().is_empty())
        {
            let record: Record = serde_json::from_str(line)
                .map_err(|e| format!("{}:{}: {e}", path.display(), i + 1))?;
            records.push(record);
        }
    }
    Ok(records)
}

/// A replayable trial as a synthetic sample. It is clean when its keys, composed as a normal IME
/// would, spell the reading; its error kinds are the edits to the closest spelling.
pub fn sample(record: &Record) -> Result<Sample> {
    let keys = record.keystrokes()?;
    let typed: String = keys.iter().map(|k| k.key).collect();
    let clean = default_table().compose(&typed, true).display() == record.reading;
    let (intended, edits) = if clean {
        (typed.clone(), Vec::new())
    } else {
        align(&typed, &record.reading)
            .map(|a| (a.spelling, a.edits))
            .unwrap_or_default()
    };
    Ok(Sample {
        id: record.id.clone(),
        sentence: record.prompt_id.clone(),
        split: "trials".into(),
        kind: if clean { "clean" } else { "typo" }.into(),
        reading: record.reading.clone(),
        surface: record.prompt.clone(),
        intended,
        typed,
        error_kinds: edits.iter().map(|e| e.kind.clone()).collect(),
        edits,
        keys,
    })
}

/// What a typed key was aimed at, by its alignment to the closest spelling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aim {
    /// The key typed was meant, also each key of a swapped pair.
    On(char),
    /// This key was meant and another one typed.
    Off(char),
    /// No key was meant.
    Extra,
}

#[derive(Clone, Debug, Default)]
pub struct Alignment {
    pub spelling: String,
    pub edits: Vec<Edit>,
    /// One per typed key.
    pub aims: Vec<Aim>,
}

/// The spelling of `reading` closest to `typed`, by restricted Damerau-Levenshtein distance over
/// every romaji spelling the table accepts (shi or si, n or nn, and so on), and the edits that
/// turn it into `typed`. An insertion is an edit of nothing. Ties go to substitution, then
/// transposition, omission and insertion. None when no spelling exists.
pub fn align(typed: &str, reading: &str) -> Option<Alignment> {
    let kana: Vec<char> = reading.chars().collect();
    let typed: Vec<char> = typed.chars().collect();
    let spellings = Spellings::new(&kana);
    let (n, m) = (spellings.incoming.len(), typed.len());
    const NONE: u32 = u32::MAX;
    #[derive(Clone, Copy)]
    enum Step {
        Start,
        Keep(usize, char),
        Sub(usize, char),
        Swap(usize, char, char),
        Omit(usize, char),
        Insert,
    }
    let mut cost = vec![vec![NONE; m + 1]; n];
    let mut back = vec![vec![Step::Start; m + 1]; n];
    for v in 0..n {
        for j in 0..=m {
            let mut best = if v == 0 && j == 0 { 0 } else { NONE };
            let mut step = Step::Start;
            let mut offer = |c: u32, s: Step| {
                if c < best {
                    best = c;
                    step = s;
                }
            };
            for &(u, ch) in &spellings.incoming[v] {
                if j > 0 && cost[u][j - 1] != NONE {
                    let same = typed[j - 1] == ch;
                    offer(
                        cost[u][j - 1] + u32::from(!same),
                        if same {
                            Step::Keep(u, ch)
                        } else {
                            Step::Sub(u, ch)
                        },
                    );
                }
            }
            for &(u, ch) in &spellings.incoming[v] {
                if j < 2 || typed[j - 1] == ch || typed[j - 2] != ch {
                    continue;
                }
                for &(w, before) in &spellings.incoming[u] {
                    if typed[j - 1] == before && cost[w][j - 2] != NONE {
                        offer(cost[w][j - 2] + 1, Step::Swap(w, before, ch));
                    }
                }
            }
            for &(u, ch) in &spellings.incoming[v] {
                if cost[u][j] != NONE {
                    offer(cost[u][j] + 1, Step::Omit(u, ch));
                }
            }
            if j > 0 && cost[v][j - 1] != NONE {
                offer(cost[v][j - 1] + 1, Step::Insert);
            }
            cost[v][j] = best;
            back[v][j] = step;
        }
    }
    let end = spellings.end?;
    if cost[end][m] == NONE {
        return None;
    }
    // Each step as (kind, intended letters, typed letters), from the end.
    let mut steps = Vec::new();
    let (mut v, mut j) = (end, m);
    loop {
        let typed_at = |from: usize| typed[from..j].iter().collect::<String>();
        let (kind, intended, next) = match back[v][j] {
            Step::Start => break,
            Step::Keep(u, ch) => (None, ch.to_string(), (u, j - 1)),
            Step::Sub(u, ch) => (Some("substitution"), ch.to_string(), (u, j - 1)),
            Step::Swap(w, a, b) => (Some("transposition"), format!("{a}{b}"), (w, j - 2)),
            Step::Omit(u, ch) => (Some("omission"), ch.to_string(), (u, j)),
            Step::Insert => (Some("insertion"), String::new(), (v, j - 1)),
        };
        steps.push((kind, intended, typed_at(next.1)));
        (v, j) = next;
    }
    let mut out = Alignment::default();
    for (kind, intended, typed) in steps.into_iter().rev() {
        match kind {
            Some("substitution") => out.aims.extend(intended.chars().map(Aim::Off)),
            Some("insertion") => out.aims.push(Aim::Extra),
            _ => out.aims.extend(typed.chars().map(Aim::On)),
        }
        if let Some(kind) = kind {
            out.edits.push(Edit {
                kind: kind.into(),
                pos: out.spelling.len(),
                intended: intended.clone(),
                typed,
            });
        }
        out.spelling += &intended;
    }
    Some(out)
}

/// Every romaji spelling of a reading as a graph of letters. Node 0 is the start, each kana
/// boundary has a node, and each unit adds a node per letter inside it, numbered after the
/// boundary it leaves from, so every edge runs from a lower node to a higher one.
struct Spellings {
    /// For each node, the nodes before it and the letter on the way.
    incoming: Vec<Vec<(usize, char)>>,
    end: Option<usize>,
}

impl Spellings {
    fn new(kana: &[char]) -> Self {
        let units = default_table().units();
        let mut incoming: Vec<Vec<(usize, char)>> = Vec::new();
        let mut boundary: Vec<Option<usize>> = vec![None; kana.len() + 1];
        let mut pending: Vec<Vec<(usize, char)>> = vec![Vec::new(); kana.len() + 1];
        for p in 0..=kana.len() {
            if p > 0 && pending[p].is_empty() {
                continue;
            }
            let node = incoming.len();
            incoming.push(std::mem::take(&mut pending[p]));
            boundary[p] = Some(node);
            for unit in &units {
                let unit_kana: Vec<char> = unit.kana.chars().collect();
                let to = p + unit_kana.len();
                if !kana[p..].starts_with(&unit_kana) || unit.final_only && to != kana.len() {
                    continue;
                }
                let letters: Vec<char> = unit.romaji.chars().collect();
                let mut from = node;
                for &letter in &letters[..letters.len() - 1] {
                    incoming.push(vec![(from, letter)]);
                    from = incoming.len() - 1;
                }
                pending[to].push((from, letters[letters.len() - 1]));
            }
        }
        Spellings {
            incoming,
            end: boundary[kana.len()],
        }
    }
}

/// How one keyboard and mode did on the text it left, the measure that needs no taps.
#[derive(Clone, Debug, Serialize)]
pub struct Typing {
    pub n: usize,
    /// The field holds the prompt exactly.
    pub exact: Option<f64>,
    /// Character edit distance to the prompt over its length, averaged over trials.
    pub cer: Option<f64>,
    /// Deletions the app saw in the field, per trial.
    pub deletions: Option<f64>,
    /// Backspace presses Typo 日本語 counted, per trial; only with its log.
    pub backspaces: Option<f64>,
    /// Median seconds from the first change of the field to the last.
    pub seconds: Option<f64>,
    /// Median kana of the reading per minute.
    pub kana_per_minute: Option<f64>,
}

pub fn typing(records: &[&Record]) -> Typing {
    let with_text: Vec<(&Record, &str)> = records
        .iter()
        .filter_map(|r| r.text.as_deref().map(|t| (*r, t)))
        .collect();
    let mean = |values: Vec<f64>| {
        (!values.is_empty()).then(|| py::round(values.iter().sum::<f64>() / values.len() as f64, 4))
    };
    let timed: Vec<(&Record, f64)> = records
        .iter()
        .filter_map(|r| r.elapsed_ms.filter(|ms| *ms > 0.0).map(|ms| (*r, ms)))
        .collect();
    Typing {
        n: records.len(),
        exact: mean(
            with_text
                .iter()
                .map(|(r, t)| f64::from(u8::from(*t == r.prompt)))
                .collect(),
        ),
        cer: mean(
            with_text
                .iter()
                .map(|(r, t)| {
                    distance(t, &r.prompt) as f64 / r.prompt.chars().count().max(1) as f64
                })
                .collect(),
        ),
        deletions: mean(
            records
                .iter()
                .filter_map(|r| r.deletions.map(f64::from))
                .collect(),
        ),
        backspaces: mean(
            records
                .iter()
                .filter_map(|r| r.backspaces.map(f64::from))
                .collect(),
        ),
        seconds: median(timed.iter().map(|(_, ms)| ms / 1000.0).collect()).map(|s| py::round(s, 2)),
        kana_per_minute: median(
            timed
                .iter()
                .map(|(r, ms)| r.reading.chars().count() as f64 / (ms / 60_000.0))
                .collect(),
        )
        .map(|v| py::round(v, 1)),
    }
}

/// The records to score, and how many game records were left out, by reason.
pub fn measured(records: Vec<Record>) -> (Vec<Record>, BTreeMap<&'static str, usize>) {
    let mut left_out = BTreeMap::new();
    let kept = records
        .into_iter()
        .filter(|r| match r.left_out() {
            Some(reason) => {
                *left_out.entry(reason).or_insert(0) += 1;
                false
            }
            None => true,
        })
        .collect();
    (kept, left_out)
}

pub fn by_setup(records: &[Record]) -> Ordered<Typing> {
    let mut groups: BTreeMap<String, Vec<&Record>> = BTreeMap::new();
    for r in records {
        groups.entry(r.setup()).or_default().push(r);
    }
    Ordered(groups.into_iter().map(|(k, v)| (k, typing(&v))).collect())
}

/// Replays whose top surface is what the device committed with Enter. Every miss is a decoder
/// change between the build that typed it and this one, or state the replay lacks.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Agreement {
    pub n: usize,
    pub same: usize,
    pub differ: Vec<String>,
}

pub fn agreement(records: &[&Record], outcomes: &[Outcome]) -> Agreement {
    let mut agreement = Agreement::default();
    for (record, outcome) in records.iter().zip(outcomes) {
        let Some(committed) = record.committed_pick() else {
            continue;
        };
        agreement.n += 1;
        let pick = outcome
            .surfaces
            .first()
            .or(outcome.baseline_surface.as_ref());
        if pick.map(String::as_str) == Some(committed) {
            agreement.same += 1;
        } else {
            agreement.differ.push(record.id.clone());
        }
    }
    agreement
}

fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (above + 1)
                .min(row[j] + 1)
                .min(diagonal + usize::from(ca != cb));
            diagonal = above;
        }
    }
    row[b.len()]
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    Some(if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]) / 2.0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(typed: &str, reading: &str) -> Vec<String> {
        let alignment = align(typed, reading).expect("a spelling exists");
        alignment.edits.into_iter().map(|e| e.kind).collect()
    }

    #[test]
    fn a_correct_spelling_needs_no_edits() {
        for typed in [
            "shinbun",
            "sinbun",
            "shinnbunn",
            "konnnichiha",
            "kitte",
            "xtsu",
        ] {
            let reading = default_table().compose(typed, true).display();
            assert_eq!(kinds(typed, &reading), Vec::<String>::new(), "{typed}");
        }
    }

    #[test]
    fn names_each_kind_of_edit() {
        assert_eq!(kinds("arigatpu", "ありがとう"), ["substitution"]);
        assert_eq!(kinds("arigtou", "ありがとう"), ["omission"]);
        assert_eq!(kinds("arigatoou", "ありがとう"), ["insertion"]);
        assert_eq!(kinds("arigaotu", "ありがとう"), ["transposition"]);
        assert_eq!(
            kinds("kyounoyoruhaaiteimasuka", "きょうのよるはあいてますか"),
            ["insertion"]
        );
    }

    #[test]
    fn places_each_edit_in_the_closest_spelling() {
        let edit = |typed: &str| {
            let a = align(typed, "ありがとう").unwrap();
            let e = &a.edits[0];
            (a.spelling, e.pos, e.intended.clone(), e.typed.clone())
        };
        let at = |pos, intended: &str, typed: &str| {
            (
                "arigatou".to_owned(),
                pos,
                intended.to_owned(),
                typed.to_owned(),
            )
        };
        assert_eq!(edit("arigatpu"), at(6, "o", "p"));
        assert_eq!(edit("arigtou"), at(4, "a", ""));
        assert_eq!(edit("arigaotu"), at(5, "to", "ot"));
        assert_eq!(edit("arigaxtou"), at(5, "", "x"));
    }

    #[test]
    fn says_what_each_key_was_aimed_at() {
        let aims = |typed: &str| align(typed, "ありがとう").unwrap().aims;
        let on = |keys: &str| keys.chars().map(Aim::On).collect::<Vec<_>>();
        let mut expected = on("arigat");
        expected.extend([Aim::Off('o'), Aim::On('u')]);
        assert_eq!(aims("arigatpu"), expected);
        assert_eq!(aims("arigaotu"), on("arigaotu"));
        assert_eq!(aims("arigtou"), on("arigtou"));
        let mut expected = on("ariga");
        expected.push(Aim::Extra);
        expected.extend(on("tou"));
        assert_eq!(aims("arigaxtou"), expected);
    }

    #[test]
    fn the_split_is_the_first_half_of_the_prompts_by_hash() {
        use sha2::{Digest, Sha256};
        let prompts =
            fs::read_to_string(crate::data::root().join("eval/corpus/prompts.tsv")).unwrap();
        let mut ids: Vec<(String, &str)> = prompts
            .lines()
            .skip(1)
            .filter_map(|l| l.split('\t').next())
            // The prompts after p030 belong to the new measurement split, not this one.
            .filter(|id| *id <= "p030")
            .map(|id| {
                let hash = Sha256::digest(format!("prompt-split:{id}"));
                (hash.iter().map(|b| format!("{b:02x}")).collect(), id)
            })
            .collect();
        ids.sort();
        let (mut fit, mut held): (Vec<&str>, Vec<&str>) = (
            ids[..15].iter().map(|(_, id)| *id).collect(),
            ids[15..].iter().map(|(_, id)| *id).collect(),
        );
        fit.sort();
        held.sort();
        assert_eq!(fit, FIT_PROMPTS);
        assert_eq!(held, HELD_PROMPTS);
        assert_eq!(half("p023"), Some(Half::Fit));
        assert_eq!(half("p004"), Some(Half::Held));
        assert_eq!(half("p031"), None);
    }

    fn record(line: &str) -> Record {
        serde_json::from_str(line).unwrap()
    }

    #[test]
    fn keeps_live_conversion_separate_and_reads_older_records_as_off() {
        let row = |flag| {
            record(&format!(
                r#"{{"id":"t","prompt_id":"p","prompt":"蚊","reading":"か","keyboard":"typo","mode":"fix","taps":[]{flag}}}"#
            ))
        };
        assert_eq!(row("").setup(), "typo/fix");
        assert_eq!(row(r#","live_conversion":false"#).setup(), "typo/fix");
        assert_eq!(row(r#","live_conversion":true"#).setup(), "typo/fix/live");
    }

    #[test]
    fn replays_only_one_whole_composition_on_this_layout() {
        let tap = r#"{"key":"k","x":7.9,"y":3.2,"t":0,"down_t":null,"up_t":0}"#;
        let layout = r#""layout":{"name":"iphone-390-ios27","version":3}"#;
        let base = r#""id":"t","prompt_id":"p","prompt":"蚊","reading":"か""#;
        let one = |end: &str, whole: bool| {
            format!(
                r#"{{"text":"か","end":"{end}","candidate":null,"keys":1,"typed":1,"backspaces":0,"whole":{whole}}}"#
            )
        };
        let old = record(&format!(r#"{{{base},"taps":[{tap}]}}"#));
        assert_eq!(old.unreplayable(), Some("older layout"));
        assert_eq!(old.setup(), "web/no-fix");
        let typo = record(&format!(
            r#"{{{base},"keyboard":"typo","mode":"fix","uncommitted":2,"taps":[{tap}],{layout},"compositions":[{}]}}"#,
            one("enter", true)
        ));
        assert_eq!(typo.unreplayable(), None);
        assert_eq!((typo.uncommitted, old.uncommitted), (Some(2), None));
        assert_eq!(typo.committed_pick(), Some("か"));
        assert_eq!(typo.setup(), "typo/fix");
        let held = record(&format!(
            r#"{{{base},"taps":[{tap}],{layout},"compositions":[{}]}}"#,
            one("enter", false)
        ));
        assert_eq!(held.unreplayable(), Some("held kana"));
        let two = record(&format!(
            r#"{{{base},"taps":[{tap}],{layout},"compositions":[{},{}]}}"#,
            one("enter", true),
            one("candidate", true)
        ));
        assert_eq!(two.unreplayable(), Some("several compositions"));
        let apple = record(&format!(r#"{{{base},"keyboard":"apple","taps":[]}}"#));
        assert_eq!(apple.unreplayable(), Some("no taps"));
        let digit = r#"{"key":"2","x":2.1,"y":1.8,"t":5,"down_t":null,"up_t":5}"#;
        let with_digit = record(&format!(
            r#"{{{base},"keyboard":"typo","mode":"fix","taps":[{tap},{digit}],{layout},"compositions":[{}]}}"#,
            one("enter", true)
        ));
        assert_eq!(with_digit.unreplayable(), Some("keys off the letter page"));
        // A digit typed and erased before the letters: the taps hold letters only.
        let erased = |keys: u32| {
            record(&format!(
                r#"{{{base},"keyboard":"typo","mode":"fix","off_page_keys":{keys},"taps":[{tap}],{layout},"compositions":[{}]}}"#,
                one("enter", true)
            ))
        };
        assert_eq!(erased(1).unreplayable(), Some("keys off the letter page"));
        assert_eq!(erased(0).unreplayable(), None);
    }

    #[test]
    fn shifted_record_keeps_its_letter_and_position() {
        let shifted = record(
            r#"{"id":"s","prompt_id":"p001","prompt":"Wi-Fi","reading":"Wi-Fi","taps":[
                {"key":"W","x":1.6,"y":1.8},{"key":"i","x":7.6,"y":1.8},{"key":"-","x":9.6,"y":3.1},
                {"key":"F","x":3.6,"y":3.1},{"key":"i","x":7.6,"y":1.8}
            ],"layout":{"name":"iphone-390-ios27","version":3}}"#,
        );
        assert_eq!(shifted.unreplayable(), None);
        assert!(shifted.has_shifted_taps());
        let sample = sample(&shifted).unwrap();
        assert_eq!(sample.typed, "Wi-Fi");
        assert_eq!(sample.keys[0], Keystroke::at('W', 1.6, 1.8));
        assert_eq!(sample.kind, "clean");
    }

    #[test]
    fn keeps_only_the_game_records_the_game_measures() {
        let line = |game: &str, ms: &str| {
            record(&format!(
                r#"{{"id":"t","prompt_id":"g001","prompt":"蚊","reading":"か","keyboard":"apple","mode":"fix","text":"蚊","deletions":0,"taps":[]{ms},"game":{{"round":"r","course":1,"category":"reply","position":1,"exact":true,{game}}}}}"#
            ))
        };
        let cases = [
            (
                r#""outcome":"interrupted","mixed":false"#,
                r#","elapsed_ms":900"#,
                Some("interrupted"),
            ),
            (
                r#""outcome":"matched","mixed":true"#,
                r#","elapsed_ms":900"#,
                Some("mixed keyboards"),
            ),
            // A 0.4 ms match, saved by the app as 0 though an older build flagged it measured.
            (
                r#""outcome":"matched","measured":true"#,
                r#","elapsed_ms":0"#,
                Some("no time"),
            ),
            (
                r#""outcome":"matched""#,
                r#","elapsed_ms":0.4"#,
                Some("no time"),
            ),
            (r#""outcome":"passed""#, "", Some("no time")),
            (r#""outcome":"passed""#, r#","elapsed_ms":2600"#, None),
            // The flag is derived again, so an older build's false on a timed match is not read.
            (
                r#""outcome":"matched","measured":false"#,
                r#","elapsed_ms":1200"#,
                None,
            ),
            (r#""outcome":"matched""#, r#","elapsed_ms":1"#, None),
        ];
        for (game, ms, expected) in cases {
            assert_eq!(line(game, ms).left_out(), expected, "{game}{ms}");
        }
        let collected =
            record(r#"{"id":"t","prompt_id":"p","prompt":"蚊","reading":"か","taps":[]}"#);
        assert_eq!(collected.left_out(), None);

        let timed = line(r#""outcome":"matched""#, r#","elapsed_ms":2000"#);
        let instant = line(
            r#""outcome":"matched","measured":true"#,
            r#","elapsed_ms":0"#,
        );
        let (kept, left_out) = measured(vec![timed, instant, collected]);
        assert_eq!(kept.len(), 2);
        assert_eq!(left_out.get("no time"), Some(&1));
        let typing = by_setup(&kept);
        let apple = &typing
            .0
            .iter()
            .find(|(setup, _)| setup == "apple/fix")
            .unwrap()
            .1;
        assert_eq!(apple.n, 1);
        assert_eq!(apple.seconds, Some(2.0));
    }

    #[test]
    fn scores_the_text_each_keyboard_left() {
        let line = |text: &str, ms: f64| {
            record(&format!(
                r#"{{"id":"t","prompt_id":"p","prompt":"今日は","reading":"きょうは","keyboard":"apple","mode":"fix","text":"{text}","elapsed_ms":{ms},"deletions":2,"taps":[]}}"#
            ))
        };
        let records = [line("今日は", 2000.0), line("今日わ", 4000.0)];
        let typing = typing(&records.iter().collect::<Vec<_>>());
        assert_eq!(typing.exact, Some(0.5));
        assert_eq!(typing.cer, Some(0.1667));
        assert_eq!(typing.deletions, Some(2.0));
        assert_eq!(typing.backspaces, None);
        assert_eq!(typing.seconds, Some(3.0));
        assert_eq!(typing.kana_per_minute, Some(90.0));
    }
}
