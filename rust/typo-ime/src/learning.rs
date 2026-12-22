//! Conversions the user picked, kept so they rank higher next time; modelled on azooKey's
//! learning (AzooKeyKanaKanjiConverter, Docs/conversion_algorithms.md, 学習).
//!
//! A pick is learned as extra dictionary entries: each content word, each bunsetsu of two words or
//! more, and the whole candidate. An entry costs what its words cost in a row, less a bonus. azooKey
//! gives a learned entry an absolute cost instead, which its own notes call too strong for long
//! candidates, since one cheap entry then stands in for many words. Here the whole candidate's
//! bonus is what it lacked to come first when it was picked, and every entry adds a little per use,
//! so a long entry is only as strong as one pick made it.
//!
//! What a session learns stays in memory until `save` merges it into the file, which the keyboard
//! does when it closes. Use counts halve every 32 days, an entry whose count reaches 0 is dropped,
//! and past `MAX_ENTRIES` the least recently used go first. The most recent learn can be taken
//! back with `Memory::undo_last`, and a reading and surface the user never wants learned can be
//! blocked with `Memory::block`: its entry stays stored but counts for nothing, and picks of it
//! teach nothing, until it is unblocked.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fst::MapBuilder;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::decoder::Decoder;
use crate::lexicon::{Lexicon, Prefix, Readings, UNKNOWN_ID};
use crate::literal;
use crate::types::{Candidate, DecodeResult};

pub const MAX_ENTRIES: usize = 2048;
const DECAY_DAYS: u32 = 32;
const USE_BONUS: i64 = 1000;
/// Use bonuses stop growing at the fourth use.
const MAX_USE_STEPS: u32 = 3;
/// Two picks that keep overriding each other for one reading would otherwise outbid each other
/// without end.
const MAX_NEEDED: i64 = 20_000;
/// In characters; longer readings are never typed in one composition.
pub const MAX_READING: usize = 64;
const MAX_WORDS: usize = 32;
const MAX_COUNT: u32 = 255;
const VERSION: u32 = 1;
const FILE: &str = "learning.json";
const TEMP: &str = "learning.json.2";
const PAUSE: &str = "learning.pause";

/// What learning needs of the dictionary: connection costs, to price words in a row as one entry.
pub trait Connection {
    fn transition(&self, prev_rid: u16, next_lid: u16) -> i16;
    fn matrix_size(&self) -> usize;
}

impl Connection for Lexicon {
    fn transition(&self, prev_rid: u16, next_lid: u16) -> i16 {
        Lexicon::transition(self, prev_rid, next_lid)
    }

    fn matrix_size(&self) -> usize {
        self.matrix_size
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "WordRow", into = "WordRow")]
pub struct Word {
    pub surface: String,
    pub reading: String,
    pub lid: u16,
    pub rid: u16,
    pub cost: i64,
}

type WordRow = (String, String, u16, u16, i64);

impl From<WordRow> for Word {
    fn from((surface, reading, lid, rid, cost): WordRow) -> Self {
        Word {
            surface,
            reading,
            lid,
            rid,
            cost,
        }
    }
}

impl From<Word> for WordRow {
    fn from(w: Word) -> Self {
        (w.surface, w.reading, w.lid, w.rid, w.cost)
    }
}

/// A candidate as learning takes it: its words, and how much cheaper it had to be to come first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pick {
    pub gap: i64,
    pub words: Vec<Word>,
    /// Whether the whole candidate may keep letters typed as letters: an English form, which only
    /// a decoder with `DecoderParams::english` finds again.
    #[serde(default)]
    pub letters: bool,
}

impl Pick {
    pub fn has_explicit_latin(&self) -> bool {
        self.words
            .iter()
            .any(|word| literal::starts_latin(&word.reading))
    }

    /// The candidate's words, with each learned entry in it spelled out into the words it was
    /// learned from, so learning it again sees the same words.
    pub fn of(candidate: &Candidate, gap: i64, decoder: &Decoder) -> Pick {
        let lexicon = decoder.lexicon();
        let mut words = Vec::new();
        for s in &candidate.segments {
            if let Some(entry) = decoder
                .learned()
                .and_then(|l| l.entry(&s.reading, &s.surface, s.lid, s.rid))
            {
                words.extend(entry.words.iter().cloned());
                continue;
            }
            let english = candidate
                .english
                .then(|| decoder.english_word(&s.reading, &s.surface))
                .flatten();
            let cost = english.unwrap_or_else(|| {
                lexicon
                    .lookup(&s.reading)
                    .find(|e| e.surface == s.surface && e.lid == s.lid && e.rid == s.rid)
                    .map_or(decoder.params().unknown_cost, |e| i64::from(e.cost))
            });
            words.push(Word {
                surface: s.surface.clone(),
                reading: s.reading.clone(),
                lid: s.lid,
                rid: s.rid,
                cost,
            });
        }
        Pick {
            gap,
            words,
            letters: candidate.english,
        }
    }
}

/// Each candidate of `result` as learning takes it, with how much cheaper it would have had to
/// be to come first by the rules `Decoder` ranks with.
///
/// Learned entries are found only in keys typed as they are. A corrected candidate comes first
/// once its reading is typed, where its rivals are the other conversions of that reading.
///
/// The words and bunsetsu a pick teaches also make cheaper any rival that has them, as 今日は
/// does for 今日はいい天気ですね when 今日は良い天気ですね is picked, so the gap covers what they
/// could give the rivals ahead of the pick.
///
/// Symbols typed after letters teach nothing: a candidate with them teaches what the same
/// candidate of the letters alone does.
pub fn picks(decoder: &Decoder, result: &DecodeResult) -> Vec<Pick> {
    if let Some((letters, _)) = literal::split_symbols(result) {
        return picks(decoder, &letters);
    }
    let params = decoder.params();
    let candidates = &result.candidates;
    let baseline = result.baseline.as_ref();
    let lead = leading_cost(result);
    candidates
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let others = || {
                candidates
                    .iter()
                    .enumerate()
                    .filter(move |&(j, _)| j != i)
                    .map(|(_, o)| o)
                    .chain(baseline)
            };
            // The rerank can put first a conversion that costs more than another of its reading;
            // a pick of it still needs what it lacks to come first by cost.
            let first_by_cost = i == 0
                && others()
                    .filter(|o| o.reading == c.reading)
                    .all(|o| o.cost >= c.cost);
            let target = if first_by_cost {
                None
            } else if c.corrected {
                others()
                    .filter(|o| o.reading == c.reading)
                    .map(|o| o.cost)
                    .min()
            } else {
                let unwin = lead.map(|cost| cost + params.auto_margin);
                match baseline {
                    Some(b) if b.surface == c.surface => unwin,
                    Some(b) => Some(unwin.map_or(b.cost, |u| u.min(b.cost))),
                    None => None,
                }
            };
            let mut pick = Pick::of(c, 0, decoder);
            if let Some(target) = target {
                let shared = others()
                    .filter(|o| o.cost <= c.cost)
                    .map(|o| shared_bonus(&pick.words, o, decoder.learned()))
                    .max()
                    .unwrap_or(0);
                pick.gap = (c.cost - target).max(0) + shared;
            }
            pick
        })
        .collect()
}

/// When a correction leads, the cost of the cheapest candidate of its reading, the one that won.
/// A correction leads only with a reading other than the baseline's, and the rerank keeps the
/// reading, so the readings tell it even when the rerank moved another conversion first.
fn leading_cost(result: &DecodeResult) -> Option<i64> {
    let first = result.candidates.first()?;
    if result.baseline.as_ref()?.reading == first.reading {
        return None;
    }
    result
        .candidates
        .iter()
        .filter(|c| c.reading == first.reading)
        .map(|c| c.cost)
        .min()
}

/// How much the runs that learning `words` teaches, the whole candidate aside, would lower
/// `rival`, at most: each run found in its surface and reading counts once.
fn shared_bonus(words: &[Word], rival: &Candidate, learned: Option<&Learned>) -> i64 {
    let mut seen: Vec<Key> = Vec::new();
    let mut total = 0;
    for (run, whole) in runs(words) {
        let key = key(run);
        if whole || seen.contains(&key) {
            continue;
        }
        if rival.reading.contains(&*key.0) && rival.surface.contains(&*key.1) {
            let count = learned
                .and_then(|l| l.entry(&key.0, &key.1, key.2, key.3))
                .map_or(0, |e| e.count);
            total += USE_BONUS * i64::from(steps(count + 1) - steps(count));
        }
        seen.push(key);
    }
    total
}

/// What a conversion the decoder did not offer, such as katakana, lacks to come first for the
/// keys of `result`, when learned as a word the dictionary does not have.
pub fn text_gap(decoder: &Decoder, result: &DecodeResult) -> Option<i64> {
    let baseline = result.baseline.as_ref()?;
    result.candidates.first()?;
    let mut target = baseline.cost;
    if let Some(lead) = leading_cost(result) {
        target = target.min(lead + decoder.params().auto_margin);
    }
    let lexicon = decoder.lexicon();
    let cost = i64::from(lexicon.transition(0, UNKNOWN_ID))
        + decoder.params().unknown_cost
        + i64::from(lexicon.transition(UNKNOWN_ID, 0));
    Some((cost - target).max(0))
}

/// `surface` for `reading` as one word the dictionary does not have, as they are: the caller
/// leaves out symbols typed after the letters, which only the keys tell (zl types → too).
pub fn text_pick(decoder: &Decoder, reading: &str, surface: &str, gap: i64) -> Pick {
    Pick {
        gap,
        words: vec![Word {
            surface: surface.to_owned(),
            reading: reading.to_owned(),
            lid: UNKNOWN_ID,
            rid: UNKNOWN_ID,
            cost: decoder.params().unknown_cost,
        }],
        letters: false,
    }
}

/// Mozc's parts of speech by id (data/mozc/id.def), as far as bunsetsu need them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pos {
    /// BOS/EOS.
    Boundary,
    /// 接頭詞: starts a bunsetsu and keeps the next word in it.
    Prefix,
    /// Words that start a bunsetsu: nouns, verbs and adjectives that stand alone, adverbs and the
    /// like. Only these are learned as words.
    Content,
    /// Words that end one: particles, auxiliaries, suffixes, dependent nouns, verbs and
    /// adjectives, and symbols.
    Function,
}

pub fn pos(id: u16) -> Pos {
    match id {
        0 => Pos::Boundary,
        1..=28 => Pos::Content,
        29..=576 => Pos::Function,
        577..=856 => Pos::Content,
        857..=1840 => Pos::Function,
        1841..=1918 => Pos::Content,
        1919 => Pos::Function,
        1920..=1935 => Pos::Content,
        1936..=2041 => Pos::Function,
        2042..=2055 => Pos::Content,
        2056..=2195 => Pos::Function,
        2196..=2390 => Pos::Function,
        2391..=2472 => Pos::Content,
        2473..=2590 => Pos::Function,
        2591..=2595 => Pos::Content,
        2596..=2642 => Pos::Prefix,
        2643..=2658 => Pos::Function,
        _ => Pos::Content,
    }
}

fn starts_bunsetsu(before: &Word, word: &Word) -> bool {
    matches!(pos(word.lid), Pos::Content | Pos::Prefix) && pos(before.rid) != Pos::Prefix
}

/// The word runs a pick teaches, each with whether it is the whole candidate.
fn runs(words: &[Word]) -> Vec<(&[Word], bool)> {
    let mut runs: Vec<(&[Word], bool)> = words
        .chunks(1)
        .filter(|w| pos(w[0].lid) == Pos::Content)
        .map(|w| (w, false))
        .collect();
    let mut start = 0;
    for end in 1..=words.len() {
        if end == words.len() || starts_bunsetsu(&words[end - 1], &words[end]) {
            if end - start >= 2 {
                runs.push((&words[start..end], false));
            }
            start = end;
        }
    }
    runs.push((words, true));
    runs
}

/// Reading, surface, and the first word's left id and the last one's right id. The strings are
/// shared with the `Learned` built from them, as are a record's words.
type Key = (Arc<str>, Arc<str>, u16, u16);

fn key(words: &[Word]) -> Key {
    (
        words
            .iter()
            .map(|w| w.reading.as_str())
            .collect::<String>()
            .into(),
        words
            .iter()
            .map(|w| w.surface.as_str())
            .collect::<String>()
            .into(),
        words[0].lid,
        words[words.len() - 1].rid,
    )
}

/// Whether the search could ever find these words and price them without reading past the
/// connection matrix. Letters typed as letters are found only over the whole keys a candidate
/// spells (`Learned::find`), so only `letters` allows them in a reading.
fn valid(words: &[Word], matrix_size: usize, letters: bool) -> bool {
    !words.is_empty()
        && words.len() <= MAX_WORDS
        && words.iter().all(|w| {
            !w.surface.is_empty()
                && !w.reading.is_empty()
                && w.reading
                    .chars()
                    .all(|c| !c.is_ascii() || letters && c.is_ascii_lowercase())
                && usize::from(w.lid) < matrix_size
                && usize::from(w.rid) < matrix_size
        })
        && words
            .iter()
            .map(|w| w.reading.chars().count())
            .sum::<usize>()
            <= MAX_READING
}

fn has_letters(entry: &Entry) -> bool {
    entry.reading.bytes().any(|b| b.is_ascii())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Record {
    words: Arc<[Word]>,
    /// What the whole candidate lacked to come first when it was picked; 0 for the other runs.
    needed: i64,
    count: u32,
    /// Days since the Unix epoch.
    used: u32,
    /// Where the next halving counts from.
    updated: u32,
}

/// Use bonuses for `count` uses: one for the first, two from the second, three from the fourth.
fn steps(count: u32) -> u32 {
    match count {
        0 => 0,
        _ => (1 + count.ilog2()).min(MAX_USE_STEPS),
    }
}

impl Record {
    fn bonus(&self) -> i64 {
        self.needed + USE_BONUS * i64::from(steps(self.count))
    }

    /// Halves the count for every 32 days since `updated`; false once nothing is left.
    fn decay(&mut self, today: u32) -> bool {
        self.updated = self.updated.min(today);
        self.used = self.used.min(today);
        let periods = (today - self.updated) / DECAY_DAYS;
        self.count = self.count.checked_shr(periods).unwrap_or(0);
        self.updated += periods * DECAY_DAYS;
        self.count > 0
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct ResetMark {
    request: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    notice_owed: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(bound(serialize = "R: Serialize", deserialize = "R: Deserialize<'de>"))]
struct Stored<R> {
    version: u32,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    reset: Option<ResetMark>,
    entries: Vec<R>,
    /// Reading and surface pairs the user blocked, sorted so the file is stable.
    #[serde(default)]
    blocked: Vec<(String, String)>,
    /// How to take back the most recent learn: each record it touched, with the state it had
    /// before, or none where the learn created it.
    #[serde(default)]
    last_learn: Option<Vec<(Key, Option<R>)>>,
}

/// A learned entry as the search finds it.
pub struct Entry {
    pub reading: Arc<str>,
    pub surface: Arc<str>,
    pub lid: u16,
    pub rid: u16,
    /// What its words cost in a row, less the bonus.
    pub cost: i64,
    pub count: u32,
    pub words: Arc<[Word]>,
}

/// A learned entry spelled by keys [start, end).
pub struct Found<'a> {
    pub start: usize,
    pub end: usize,
    pub reading: String,
    pub romaji: String,
    pub entry: &'a Entry,
}

/// The learned entries by reading, which a decoder searches like a user dictionary.
pub struct Learned {
    /// Each reading to its first entry in `entries`.
    readings: fst::Map<Vec<u8>>,
    entries: Vec<Entry>,
    /// Reading and surface pairs the user blocked: a stored entry of a pair counts for nothing.
    blocked: HashSet<(Arc<str>, Arc<str>)>,
}

impl Learned {
    pub fn readings(&self) -> Readings<'_> {
        Readings::Built(self.readings.as_fst())
    }

    fn blocks(&self, entry: &Entry) -> bool {
        self.blocked
            .contains(&(entry.reading.clone(), entry.surface.clone()))
    }

    /// The entries of the reading that ends at `at`, a prefix followed in `readings()`.
    pub fn entries_at(&self, at: Prefix) -> impl Iterator<Item = &Entry> {
        let first = self
            .readings()
            .value_at(at)
            .map_or(self.entries.len(), |i| i as usize);
        let reading = self.entries.get(first).map(|e| &*e.reading);
        self.entries[first..]
            .iter()
            .take_while(move |e| Some(&*e.reading) == reading)
    }

    /// The entry learned for these words in a row, if one was.
    pub fn entry(&self, reading: &str, surface: &str, lid: u16, rid: u16) -> Option<&Entry> {
        let readings = self.readings();
        let at = readings.follow(readings.root(), reading)?;
        self.entries_at(at)
            .find(|e| &*e.surface == surface && e.lid == lid && e.rid == rid && !self.blocks(e))
    }

    /// The unblocked forms learned for this complete reading.
    pub fn forms(&self, reading: &str) -> impl Iterator<Item = &Entry> {
        let readings = self.readings();
        readings
            .follow(readings.root(), reading)
            .into_iter()
            .flat_map(|at| self.entries_at(at))
            .filter(|entry| !self.blocks(entry))
    }

    /// Whether `surface` was learned for `reading`: a candidate the user picked, or one of its
    /// words or bunsetsu.
    pub fn picked(&self, reading: &str, surface: &str) -> bool {
        self.forms(reading).any(|e| &*e.surface == surface)
    }

    /// The entries that kana typed as they are spell, by where they start and end. `edges[start]`
    /// holds the end, kana and romaji of each run of keys from `start` that composes as typed. An
    /// entry with letters typed as letters is found only with `letters`, and only over all the
    /// keys, as it was learned.
    pub fn find<'a>(&'a self, edges: &[Vec<(usize, &str, &str)>], letters: bool) -> Vec<Found<'a>> {
        let readings = self.readings();
        let mut found = Vec::new();
        for start in 0..edges.len() {
            let mut seen: HashSet<(usize, Prefix)> = HashSet::new();
            let mut stack = vec![(start, readings.root(), String::new(), String::new())];
            while let Some((pos, at, reading, romaji)) = stack.pop() {
                for &(end, kana, keys) in &edges[pos] {
                    let Some(next) = readings.follow(at, kana) else {
                        continue;
                    };
                    if !seen.insert((end, next)) {
                        continue;
                    }
                    let (reading, romaji) = (reading.clone() + kana, romaji.clone() + keys);
                    let whole = letters && start == 0 && end == edges.len();
                    for entry in self
                        .entries_at(next)
                        .filter(|e| (whole || !has_letters(e)) && !self.blocks(e))
                    {
                        found.push(Found {
                            start,
                            end,
                            reading: reading.clone(),
                            romaji: romaji.clone(),
                            entry,
                        });
                    }
                    if end < edges.len() {
                        stack.push((end, next, reading, romaji));
                    }
                }
            }
        }
        found
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn build(
        records: &IndexMap<Key, Record>,
        connection: &dyn Connection,
        blocked: &HashSet<(Arc<str>, Arc<str>)>,
    ) -> Option<Arc<Learned>> {
        if records.is_empty() {
            return None;
        }
        let mut entries: Vec<Entry> = records
            .iter()
            .map(|((reading, surface, lid, rid), record)| {
                let words = &record.words;
                let joins: i64 = words
                    .windows(2)
                    .map(|pair| i64::from(connection.transition(pair[0].rid, pair[1].lid)))
                    .sum();
                Entry {
                    reading: reading.clone(),
                    surface: surface.clone(),
                    lid: *lid,
                    rid: *rid,
                    cost: words.iter().map(|w| w.cost).sum::<i64>() + joins - record.bonus(),
                    count: record.count,
                    words: words.clone(),
                }
            })
            .collect();
        entries.sort_by(|a, b| a.reading.cmp(&b.reading));
        let mut map = MapBuilder::memory();
        let mut last: Option<&str> = None;
        for (i, e) in entries.iter().enumerate() {
            if last != Some(&*e.reading) {
                map.insert(e.reading.as_bytes(), i as u64)
                    .expect("readings go in sorted and once each");
                last = Some(&e.reading);
            }
        }
        let bytes = map.into_inner().expect("an in-memory map builds");
        Some(Arc::new(Learned {
            readings: fst::Map::new(bytes).expect("a built map reads back"),
            entries,
            blocked: blocked.clone(),
        }))
    }
}

/// The learned entries and the files they live in.
///
/// The files update the way azooKey's do, so a crash never leaves a half-written file in use:
/// the new contents go to `learning.json.2`, then the `learning.pause` marker is written, the
/// copy is made over `learning.json`, and the marker is removed. While the marker is there the
/// main file may be half-copied, so learning stays off until the copy is made again.
pub struct Memory {
    dir: Option<PathBuf>,
    reset: Option<ResetMark>,
    paused: bool,
    records: IndexMap<Key, Record>,
    blocked: HashSet<(Arc<str>, Arc<str>)>,
    /// The state each record had before the most recent learn that changed anything, or none
    /// where that learn created it; what `undo_last` restores.
    last_learn: Option<Vec<(Key, Option<Record>)>>,
    learned: Option<Arc<Learned>>,
    dirty: bool,
}

impl Default for Memory {
    fn default() -> Self {
        Memory::new()
    }
}

impl Memory {
    /// An empty memory kept nowhere.
    pub fn new() -> Memory {
        Memory {
            dir: None,
            reset: None,
            paused: false,
            records: IndexMap::new(),
            blocked: HashSet::new(),
            last_learn: None,
            learned: None,
            dirty: false,
        }
    }

    /// The memory kept in `dir`, created if missing. `today` is in days since the Unix epoch.
    pub fn open(dir: &Path, connection: &dyn Connection, today: u32) -> Memory {
        let mut memory = Memory {
            dir: Some(dir.to_owned()),
            ..Memory::new()
        };
        let _ = fs::create_dir_all(dir);
        if dir.join(PAUSE).exists() && memory.finish_copy().is_err() {
            memory.paused = true;
            return memory;
        }
        memory.load(read_stored(dir).ok().flatten(), connection, today);
        memory
    }

    /// Inspect and load the same snapshot so a late save cannot change which entries were checked.
    pub fn prepare_reset(
        &self,
        dir: &Path,
        request: &str,
        connection: &dyn Connection,
        today: u32,
    ) -> io::Result<Option<Self>> {
        let mut memory = Self {
            dir: Some(dir.to_owned()),
            ..Self::new()
        };
        if dir.join(PAUSE).exists() {
            memory.finish_copy()?;
        }
        let stored = read_stored(dir)?;
        if stored
            .as_ref()
            .and_then(|stored| stored.reset.as_ref())
            .is_some_and(|mark| mark.request == request)
        {
            if self
                .reset
                .as_ref()
                .is_some_and(|mark| mark.request == request)
            {
                return Ok(None);
            }
            memory.load(stored, connection, today);
            return Ok(Some(memory));
        }

        match fs::remove_dir_all(dir) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        fs::create_dir_all(dir)?;
        memory.reset = Some(ResetMark {
            request: request.to_owned(),
            notice_owed: true,
        });
        memory.dirty = true;
        memory.save(today)?;
        Ok(Some(memory))
    }

    pub fn notice_owed(&self) -> bool {
        self.reset.as_ref().is_some_and(|mark| mark.notice_owed)
    }

    pub fn notice_shown(&mut self) {
        if let Some(mark) = &mut self.reset
            && mark.notice_owed
        {
            mark.notice_owed = false;
            self.dirty = true;
        }
    }

    fn load(&mut self, stored: Option<Stored<Record>>, connection: &dyn Connection, today: u32) {
        let mut entries = Vec::new();
        if let Some(stored) = stored {
            self.reset = stored.reset;
            self.blocked = stored
                .blocked
                .iter()
                .map(|(reading, surface)| (reading.as_str().into(), surface.as_str().into()))
                .collect();
            self.last_learn = stored.last_learn;
            entries = stored.entries;
        }
        for mut record in entries {
            if valid(&record.words, connection.matrix_size(), true) && record.decay(today) {
                record.count = record.count.min(MAX_COUNT);
                let key = key(&record.words);
                self.records.insert(key, record);
            }
        }
        self.trim();
        self.align_last_learn(Some(connection), today);
        self.learned = Learned::build(&self.records, connection, &self.blocked);
    }

    /// Puts the undo in line with the store as of `today`, so a site that ages or reloads
    /// the store cannot leave it a step behind. The undo's records are earlier states of
    /// this same store, so they age with it: each decays as the entries decay, a record
    /// the decay spends counting as not being there. Under a connection the store has
    /// just met, a prior record it cannot price drops the whole undo, since the undo is
    /// one learn's inversion and restoring part of it would restore no state the memory
    /// was ever in; a site with no new connection to check against, as `save` is, passes
    /// none. If nothing in the undo would change the store now, there is nothing to take
    /// back, and it goes rather than restoring an empty gesture.
    fn align_last_learn(&mut self, connection: Option<&dyn Connection>, today: u32) {
        let Some(mut priors) = self.last_learn.take() else {
            return;
        };
        if let Some(connection) = connection {
            let priced = priors.iter().all(|(_, prior)| {
                prior
                    .as_ref()
                    .is_none_or(|record| valid(&record.words, connection.matrix_size(), true))
            });
            if !priced {
                return;
            }
        }
        for (_, prior) in priors.iter_mut() {
            if let Some(record) = prior {
                if record.decay(today) {
                    record.count = record.count.min(MAX_COUNT);
                } else {
                    *prior = None;
                }
            }
        }
        if priors
            .iter()
            .any(|(key, prior)| prior.is_some() || self.records.contains_key(key))
        {
            self.last_learn = Some(priors);
        }
    }

    /// The last two steps of an update that stopped after its marker, from the complete
    /// `.2` copy. Without one the main file cannot be trusted either, so both go.
    fn finish_copy(&self) -> io::Result<()> {
        let dir = self
            .dir
            .as_ref()
            .expect("only a memory in a directory has a marker");
        let temp = dir.join(TEMP);
        if temp.exists() {
            copy_synced(&temp, &dir.join(FILE))?;
        } else if dir.join(FILE).exists() {
            fs::remove_file(dir.join(FILE))?;
        }
        fs::remove_file(dir.join(PAUSE))
    }

    /// Learning is off: an update stopped halfway and its copy could not be made again.
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// What decoders should search (`Decoder::with_learned`); None while paused or empty, when
    /// decodes are as without learning.
    pub fn learned(&self) -> Option<Arc<Learned>> {
        if self.paused {
            None
        } else {
            self.learned.clone()
        }
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Learns a candidate the user chose (`picked`), or strengthens what an earlier pick taught
    /// when a candidate is committed as first, so entries in use do not decay away. Returns false
    /// when nothing changed.
    pub fn learn(
        &mut self,
        pick: &Pick,
        picked: bool,
        connection: &dyn Connection,
        today: u32,
    ) -> bool {
        if self.paused || pick.words.len() > MAX_WORDS || pick.has_explicit_latin() {
            return false;
        }
        let mut seen: Vec<Key> = Vec::new();
        let mut priors: Vec<(Key, Option<Record>)> = Vec::new();
        let mut changed = false;
        for (words, whole) in runs(&pick.words) {
            if !valid(words, connection.matrix_size(), whole && pick.letters) {
                continue;
            }
            let key = key(words);
            if self.blocked.contains(&(key.0.clone(), key.1.clone())) {
                continue;
            }
            let needed = if whole {
                pick.gap.clamp(0, MAX_NEEDED)
            } else {
                0
            };
            if let Some(at) = seen.iter().position(|k| *k == key) {
                // A one-word candidate is that word too; it counts once.
                if needed > 0 {
                    let record = self.records.get_mut(&seen[at]).expect("learned above");
                    record.needed = record.needed.max(needed);
                }
                continue;
            }
            let prior = self.records.get(&key).cloned();
            let record = match self.records.get_mut(&key) {
                Some(record) => record,
                None if picked => self.records.entry(key.clone()).or_insert(Record {
                    words: words.into(),
                    needed: 0,
                    count: 0,
                    used: today,
                    updated: today,
                }),
                None => continue,
            };
            priors.push((key.clone(), prior));
            record.count = (record.count + 1).min(MAX_COUNT);
            record.used = today;
            if picked {
                record.words = words.into();
                record.needed = record.needed.max(needed);
            }
            seen.push(key);
            changed = true;
        }
        if changed {
            for (key, record) in self.trim() {
                if !priors.iter().any(|(k, _)| *k == key) {
                    priors.push((key, Some(record)));
                }
            }
            self.last_learn = Some(priors);
            self.learned = Learned::build(&self.records, connection, &self.blocked);
            self.dirty = true;
        }
        changed
    }

    /// Takes back the most recent learn that changed anything: each record it touched returns
    /// to the state it had before, each it created goes, and what its trim dropped comes back.
    /// False when there is nothing to take back, because no learn changed anything or the last
    /// one was already taken back.
    pub fn undo_last(&mut self, connection: &dyn Connection) -> bool {
        let Some(priors) = self.last_learn.take() else {
            return false;
        };
        for (key, prior) in priors {
            match prior {
                Some(record) => {
                    self.records.insert(key, record);
                }
                None => {
                    self.records.shift_remove(&key);
                }
            }
        }
        self.learned = Learned::build(&self.records, connection, &self.blocked);
        self.dirty = true;
        true
    }

    /// Blocks a reading and surface: a stored entry of the pair counts for nothing and picks of
    /// it teach nothing, across every entry of the pair whatever its word ids. The entry itself
    /// stays stored, so `unblock` gives its effect back. False when the pair was already blocked.
    pub fn block(&mut self, reading: &str, surface: &str, connection: &dyn Connection) -> bool {
        if !self.blocked.insert((reading.into(), surface.into())) {
            return false;
        }
        self.learned = Learned::build(&self.records, connection, &self.blocked);
        self.dirty = true;
        true
    }

    /// Lifts a block put by `block`. False when the pair was not blocked.
    pub fn unblock(&mut self, reading: &str, surface: &str, connection: &dyn Connection) -> bool {
        let pair: (Arc<str>, Arc<str>) = (reading.into(), surface.into());
        if !self.blocked.remove(&pair) {
            return false;
        }
        self.learned = Learned::build(&self.records, connection, &self.blocked);
        self.dirty = true;
        true
    }

    /// Whether a reading and surface are blocked (`block`).
    pub fn is_blocked(&self, reading: &str, surface: &str) -> bool {
        let pair: (Arc<str>, Arc<str>) = (reading.into(), surface.into());
        self.blocked.contains(&pair)
    }

    /// Keeps the most recently used entries, the most used first among those of one day.
    /// Returns what it dropped, so a learn can be taken back whole.
    fn trim(&mut self) -> Vec<(Key, Record)> {
        if self.records.len() > MAX_ENTRIES {
            self.records
                .sort_by(|_, a, _, b| b.used.cmp(&a.used).then(b.count.cmp(&a.count)));
            self.records.split_off(MAX_ENTRIES).into_iter().collect()
        } else {
            Vec::new()
        }
    }

    /// Writes what was learned since the last save. Returns whether anything was written.
    pub fn save(&mut self, today: u32) -> io::Result<bool> {
        let Some(dir) = self.dir.clone() else {
            return Ok(false);
        };
        if self.paused || !self.dirty {
            return Ok(false);
        }
        self.records.retain(|_, record| record.decay(today));
        self.align_last_learn(None, today);
        let mut blocked: Vec<(String, String)> = self
            .blocked
            .iter()
            .map(|(reading, surface)| (reading.to_string(), surface.to_string()))
            .collect();
        blocked.sort();
        let stored = Stored {
            version: VERSION,
            reset: self.reset.clone(),
            entries: self.records.values().collect(),
            blocked,
            last_learn: self.last_learn.as_ref().map(|priors| {
                priors
                    .iter()
                    .map(|(key, prior)| (key.clone(), prior.as_ref()))
                    .collect()
            }),
        };
        let bytes = serde_json::to_vec(&stored).map_err(io::Error::other)?;
        let temp = dir.join(TEMP);
        let mut file = File::create(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        File::create(dir.join(PAUSE))?.sync_all()?;
        let finished =
            copy_synced(&temp, &dir.join(FILE)).and_then(|()| fs::remove_file(dir.join(PAUSE)));
        if finished.is_err() {
            self.paused = true;
        }
        finished?;
        self.dirty = false;
        Ok(true)
    }
}

fn read_stored(dir: &Path) -> io::Result<Option<Stored<Record>>> {
    match fs::read(dir.join(FILE)) {
        Ok(bytes) => Ok(serde_json::from_slice::<Stored<Record>>(&bytes)
            .ok()
            .filter(|stored| stored.version == VERSION)
            .map(|mut stored| {
                #[derive(Deserialize)]
                struct Mark {
                    reset: ResetMark,
                }
                stored.reset = serde_json::from_slice::<Mark>(&bytes)
                    .ok()
                    .map(|mark| mark.reset);
                stored
            })),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn copy_synced(from: &Path, to: &Path) -> io::Result<()> {
    fs::copy(from, to)?;
    File::open(to)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Flat;

    impl Connection for Flat {
        fn transition(&self, _: u16, _: u16) -> i16 {
            100
        }

        fn matrix_size(&self) -> usize {
            2672
        }
    }

    /// A dictionary whose connection matrix ends below Flat's word ids, as the matrix a
    /// memory was saved under can after the dictionary changes.
    struct Narrow;

    impl Connection for Narrow {
        fn transition(&self, _: u16, _: u16) -> i16 {
            100
        }

        fn matrix_size(&self) -> usize {
            1000
        }
    }

    const NOUN: u16 = 1851;
    const PARTICLE: u16 = 370;
    const VERB: u16 = 600;
    const DAY: u32 = 20_000;

    fn word(surface: &str, reading: &str, id: u16, cost: i64) -> Word {
        Word {
            surface: surface.into(),
            reading: reading.into(),
            lid: id,
            rid: id,
            cost,
        }
    }

    fn sentence() -> Pick {
        Pick {
            gap: 1500,
            letters: false,
            words: vec![
                word("本屋", "ほんや", NOUN, 4000),
                word("で", "で", PARTICLE, 500),
                word("買っ", "かっ", VERB, 3000),
                word("た", "た", 40, 300),
            ],
        }
    }

    fn entry(memory: &Memory, reading: &str) -> Vec<(String, i64)> {
        let learned = memory.learned().unwrap();
        learned
            .readings()
            .follow(learned.readings().root(), reading)
            .map(|at| {
                learned
                    .entries_at(at)
                    .map(|e| (e.surface.to_string(), e.cost))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("typo-ime-learning-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn learns_words_bunsetsu_and_the_whole_candidate() {
        let mut memory = Memory::new();
        assert!(memory.learn(&sentence(), true, &Flat, DAY));
        let mut readings: Vec<&str> = memory.records.keys().map(|k| &*k.0).collect();
        readings.sort();
        assert_eq!(
            readings,
            ["かっ", "かった", "ほんや", "ほんやで", "ほんやでかった"]
        );
        assert_eq!(
            entry(&memory, "ほんやでかった"),
            [(
                "本屋で買った".into(),
                4000 + 500 + 3000 + 300 + 3 * 100 - 1500 - 1000
            )]
        );
        assert_eq!(entry(&memory, "ほんや"), [("本屋".into(), 4000 - 1000)]);
    }

    #[test]
    fn a_one_word_pick_is_one_entry_counted_once() {
        let mut memory = Memory::new();
        let pick = Pick {
            gap: 1200,
            letters: false,
            words: vec![word("漢字", "かんじ", NOUN, 5000)],
        };
        memory.learn(&pick, true, &Flat, DAY);
        assert_eq!(memory.len(), 1);
        let record = &memory.records[0];
        assert_eq!((record.count, record.needed), (1, 1200));
        assert_eq!(entry(&memory, "かんじ")[0].1, 5000 - 1200 - 1000);
    }

    #[test]
    fn uses_raise_the_bonus_up_to_a_limit() {
        let mut memory = Memory::new();
        let pick = Pick {
            gap: 0,
            letters: false,
            words: vec![word("漢字", "かんじ", NOUN, 5000)],
        };
        let mut costs = Vec::new();
        for _ in 0..6 {
            memory.learn(&pick, true, &Flat, DAY);
            costs.push(entry(&memory, "かんじ")[0].1);
        }
        assert_eq!(costs, [4000, 3000, 3000, 2000, 2000, 2000]);
    }

    #[test]
    fn a_commit_as_first_strengthens_only_what_was_learned() {
        let mut memory = Memory::new();
        assert!(!memory.learn(&sentence(), false, &Flat, DAY));
        assert!(memory.is_empty());
        let pick = Pick {
            gap: 0,
            letters: false,
            words: vec![
                word("本屋", "ほんや", NOUN, 4000),
                word("に", "に", PARTICLE, 500),
            ],
        };
        memory.learn(&pick, true, &Flat, DAY);
        assert!(memory.learn(&sentence(), false, &Flat, DAY + 3));
        let record = &memory.records[&key(&pick.words[..1])];
        assert_eq!((record.count, record.used), (2, DAY + 3));
        assert_eq!(memory.len(), 2);
    }

    #[test]
    fn the_largest_lead_is_kept() {
        let mut memory = Memory::new();
        let mut pick = sentence();
        memory.learn(&pick, true, &Flat, DAY);
        pick.gap = 0;
        memory.learn(&pick, true, &Flat, DAY);
        pick.gap = 99_999;
        let whole = key(&pick.words);
        assert_eq!(memory.records[&whole].needed, 1500);
        memory.learn(&pick, true, &Flat, DAY);
        assert_eq!(memory.records[&whole].needed, MAX_NEEDED);
    }

    #[test]
    fn undo_restores_a_strengthened_entry() {
        let mut memory = Memory::new();
        let pick = Pick {
            gap: 1200,
            letters: false,
            words: vec![word("漢字", "かんじ", NOUN, 5000)],
        };
        memory.learn(&pick, true, &Flat, DAY);
        memory.learn(&pick, true, &Flat, DAY + 5);
        let record = &memory.records[&key(&pick.words)];
        assert_eq!((record.count, record.used), (2, DAY + 5));
        assert!(memory.undo_last(&Flat));
        let record = &memory.records[&key(&pick.words)];
        assert_eq!((record.count, record.used, record.needed), (1, DAY, 1200));
        assert_eq!(
            entry(&memory, "かんじ"),
            [("漢字".into(), 5000 - 1200 - 1000)]
        );
        assert!(!memory.undo_last(&Flat), "the take-back is single-step");
    }

    #[test]
    fn undo_removes_what_the_learn_created() {
        let mut memory = Memory::new();
        let kanji = Pick {
            gap: 0,
            letters: false,
            words: vec![word("漢字", "かんじ", NOUN, 5000)],
        };
        memory.learn(&kanji, true, &Flat, DAY);
        memory.learn(&sentence(), true, &Flat, DAY);
        assert_eq!(memory.len(), 6);
        assert!(memory.undo_last(&Flat));
        assert_eq!(memory.len(), 1);
        assert_eq!(entry(&memory, "かんじ"), [("漢字".into(), 5000 - 1000)]);
        assert!(entry(&memory, "ほんやでかった").is_empty());
    }

    #[test]
    fn undo_with_nothing_to_take_back_changes_nothing() {
        let mut memory = Memory::new();
        assert!(!memory.undo_last(&Flat));
        assert!(memory.is_empty());
    }

    #[test]
    fn a_learn_that_changes_nothing_keeps_the_undo() {
        let mut memory = Memory::new();
        memory.learn(&sentence(), true, &Flat, DAY);
        let invalid = Pick {
            gap: 0,
            letters: false,
            words: vec![word("", "かんじ", NOUN, 100)],
        };
        assert!(!memory.learn(&invalid, true, &Flat, DAY));
        assert!(memory.undo_last(&Flat));
        assert!(memory.is_empty());
    }

    #[test]
    fn undo_brings_back_what_the_learn_trimmed_away() {
        let mut memory = Memory::new();
        for i in 0..=MAX_ENTRIES {
            let reading: String = format!("{i:05}")
                .chars()
                .map(|d| char::from_u32('あ' as u32 + d.to_digit(10).unwrap()).unwrap())
                .collect();
            let words = vec![word("語", &reading, NOUN, 5000)];
            memory.records.insert(
                key(&words),
                Record {
                    words: words.into(),
                    needed: 0,
                    count: 1,
                    used: DAY + i as u32,
                    updated: DAY,
                },
            );
        }
        let pick = Pick {
            gap: 0,
            letters: false,
            words: vec![word("漢字", "かんじ", NOUN, 5000)],
        };
        assert!(memory.learn(&pick, true, &Flat, DAY + MAX_ENTRIES as u32 + 1));
        assert_eq!(memory.len(), MAX_ENTRIES);
        assert!(memory.undo_last(&Flat));
        assert_eq!(memory.len(), MAX_ENTRIES + 1);
    }

    #[test]
    fn a_blocked_pair_is_inert_and_teaches_nothing() {
        let mut memory = Memory::new();
        let pick = Pick {
            gap: 1200,
            letters: false,
            words: vec![word("漢字", "かんじ", NOUN, 5000)],
        };
        memory.learn(&pick, true, &Flat, DAY);
        assert!(memory.block("かんじ", "漢字", &Flat));
        assert!(memory.is_blocked("かんじ", "漢字"));
        assert!(!memory.block("かんじ", "漢字", &Flat), "already blocked");
        // Inert, not deleted.
        assert_eq!(memory.len(), 1);
        let learned = memory.learned().unwrap();
        assert!(learned.entry("かんじ", "漢字", NOUN, NOUN).is_none());
        assert!(!learned.picked("かんじ", "漢字"));
        let edges = [vec![(1, "かんじ", "kanji")]];
        assert!(learned.find(&edges, false).is_empty());
        assert!(
            !memory.learn(&pick, true, &Flat, DAY),
            "a blocked pick teaches nothing"
        );
        assert_eq!(memory.records[&key(&pick.words)].count, 1);
        assert!(memory.unblock("かんじ", "漢字", &Flat));
        assert!(!memory.is_blocked("かんじ", "漢字"));
        assert_eq!(
            entry(&memory, "かんじ"),
            [("漢字".into(), 5000 - 1200 - 1000)]
        );
        let learned = memory.learned().unwrap();
        assert_eq!(learned.find(&edges, false).len(), 1);
    }

    #[test]
    fn blocking_covers_every_entry_of_the_pair() {
        let mut memory = Memory::new();
        for id in [NOUN, VERB] {
            let pick = Pick {
                gap: 0,
                letters: false,
                words: vec![word("漢字", "かんじ", id, 5000)],
            };
            assert!(memory.learn(&pick, true, &Flat, DAY));
        }
        assert_eq!(memory.len(), 2);
        memory.block("かんじ", "漢字", &Flat);
        let learned = memory.learned().unwrap();
        assert!(learned.entry("かんじ", "漢字", NOUN, NOUN).is_none());
        assert!(learned.entry("かんじ", "漢字", VERB, VERB).is_none());
    }

    #[test]
    fn blocking_the_whole_candidate_leaves_its_words() {
        let mut memory = Memory::new();
        memory.learn(&sentence(), true, &Flat, DAY);
        memory.block("ほんやでかった", "本屋で買った", &Flat);
        assert!(memory.learn(&sentence(), true, &Flat, DAY));
        assert_eq!(memory.records[&key(&sentence().words)].count, 1);
        assert_eq!(memory.records[&key(&sentence().words[..1])].count, 2);
    }

    #[test]
    fn rejects_what_no_search_could_spell_or_price() {
        let mut memory = Memory::new();
        for words in [
            vec![],
            vec![word("P", "P", NOUN, 100)],
            vec![word("x", "えっくす", 3000, 100)],
            vec![word("", "かんじ", NOUN, 100)],
        ] {
            assert!(!memory.learn(
                &Pick {
                    gap: 0,
                    words,
                    letters: true,
                },
                true,
                &Flat,
                DAY
            ));
        }
        assert!(memory.is_empty());
        assert!(memory.learned().is_none());
    }

    #[test]
    fn a_lone_letter_is_learned_whole_and_found_only_over_all_the_keys() {
        let mut memory = Memory::new();
        let mut pick = Pick {
            gap: 0,
            letters: false,
            words: vec![word("p", "p", NOUN, 100)],
        };
        assert!(!memory.learn(&pick, true, &Flat, DAY));
        pick.letters = true;
        assert!(memory.learn(&pick, true, &Flat, DAY));
        assert_eq!(memory.len(), 1);
        let learned = memory.learned().unwrap();
        let alone = [vec![(1, "p", "p")]];
        assert_eq!(learned.find(&alone, true).len(), 1);
        assert!(learned.find(&alone, false).is_empty());
        let inside = [vec![(1, "p", "p")], vec![(2, "う", "u")]];
        assert!(learned.find(&inside, true).is_empty());
    }

    #[test]
    fn counts_halve_every_32_days() {
        let mut record = Record {
            words: vec![word("漢字", "かんじ", NOUN, 5000)].into(),
            needed: 0,
            count: 5,
            used: DAY,
            updated: DAY,
        };
        assert!(record.decay(DAY + 31));
        assert_eq!(record.count, 5);
        assert!(record.decay(DAY + 64));
        assert_eq!((record.count, record.updated), (1, DAY + 64));
        assert!(!record.decay(DAY + 96));
        let mut early = Record {
            updated: DAY + 10,
            used: DAY + 10,
            ..record.clone()
        };
        early.count = 1;
        assert!(early.decay(DAY));
        assert_eq!((early.updated, early.used), (DAY, DAY));
    }

    #[test]
    fn decays_on_open_and_drops_what_is_spent() {
        let dir = scratch("decay");
        let mut memory = Memory::open(&dir, &Flat, DAY);
        memory.learn(&sentence(), true, &Flat, DAY);
        let kanji = Pick {
            gap: 0,
            letters: false,
            words: vec![word("漢字", "かんじ", NOUN, 5000)],
        };
        memory.learn(&kanji, true, &Flat, DAY + 20);
        memory.learn(&kanji, true, &Flat, DAY + 20);
        memory.save(DAY + 20).unwrap();
        let later = Memory::open(&dir, &Flat, DAY + 40);
        assert_eq!(later.len(), 1);
        assert_eq!(later.records[0].count, 2);
        let much_later = Memory::open(&dir, &Flat, DAY + 20 + 64);
        assert!(much_later.is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn keeps_the_most_recently_used_past_the_limit() {
        let mut memory = Memory::new();
        for i in 0..MAX_ENTRIES + 10 {
            let reading: String = format!("{i:05}")
                .chars()
                .map(|d| char::from_u32('あ' as u32 + d.to_digit(10).unwrap()).unwrap())
                .collect();
            let pick = Pick {
                gap: 0,
                letters: false,
                words: vec![word("語", &reading, NOUN, 5000)],
            };
            memory.learn(&pick, true, &Flat, DAY + i as u32);
        }
        assert_eq!(memory.len(), MAX_ENTRIES);
        let oldest = memory.records.values().map(|r| r.used).min().unwrap();
        assert_eq!(oldest, DAY + 10);
    }

    #[test]
    fn saves_and_reopens() {
        let dir = scratch("reopen");
        let mut memory = Memory::open(&dir, &Flat, DAY);
        assert!(
            !memory.save(DAY).unwrap(),
            "nothing learned, nothing written"
        );
        memory.learn(&sentence(), true, &Flat, DAY);
        assert!(memory.save(DAY).unwrap());
        assert!(!dir.join(PAUSE).exists());
        let reopened = Memory::open(&dir, &Flat, DAY);
        assert_eq!(reopened.records, memory.records);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn undo_and_block_survive_a_save_and_reopen() {
        let dir = scratch("undo-block");
        let mut memory = Memory::open(&dir, &Flat, DAY);
        memory.learn(&sentence(), true, &Flat, DAY);
        memory.block("かんじ", "漢字", &Flat);
        memory.save(DAY).unwrap();
        let mut reopened = Memory::open(&dir, &Flat, DAY);
        assert!(reopened.is_blocked("かんじ", "漢字"));
        assert!(
            reopened.undo_last(&Flat),
            "the last learn is still undoable"
        );
        assert!(reopened.is_empty());
        reopened.save(DAY).unwrap();
        let mut again = Memory::open(&dir, &Flat, DAY);
        assert!(again.is_empty(), "the undone state is what was saved");
        assert!(again.is_blocked("かんじ", "漢字"));
        assert!(!again.undo_last(&Flat));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_undo_whose_records_the_dictionary_outgrew_is_dropped_at_open() {
        let dir = scratch("undo-outgrown");
        let mut memory = Memory::open(&dir, &Flat, DAY);
        let pick = Pick {
            gap: 0,
            letters: false,
            words: vec![word("漢字", "かんじ", NOUN, 5000)],
        };
        memory.learn(&pick, true, &Flat, DAY);
        // The second learn strengthens the entry, so the undo holds the first state as a
        // record to restore, not just a creation to remove.
        memory.learn(&pick, true, &Flat, DAY);
        memory.save(DAY).unwrap();
        // NOUN is inside Flat's matrix and outside Narrow's, as a dictionary change leaves it.
        let mut reopened = Memory::open(&dir, &Narrow, DAY);
        assert!(reopened.is_empty(), "the entry itself is refused at open");
        assert!(
            !reopened.undo_last(&Narrow),
            "and so is the undo that would restore it"
        );
        assert!(reopened.is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn undo_cannot_resurrect_what_decay_has_spent() {
        let dir = scratch("undo-decayed");
        let mut memory = Memory::open(&dir, &Flat, DAY);
        let pick = Pick {
            gap: 0,
            letters: false,
            words: vec![word("漢字", "かんじ", NOUN, 5000)],
        };
        memory.learn(&pick, true, &Flat, DAY);
        // The second learn strengthens the entry, so the undo holds the first state as a
        // record to restore, not just a creation to remove.
        memory.learn(&pick, true, &Flat, DAY);
        memory.save(DAY).unwrap();
        // Two halvings on: the entry is spent, and the undo's earlier state is spent with it.
        let mut reopened = Memory::open(&dir, &Flat, DAY + 64);
        assert!(reopened.is_empty(), "the entry itself is spent");
        assert!(
            !reopened.undo_last(&Flat),
            "and there is nothing left to take back"
        );
        assert!(reopened.is_empty());
        assert!(reopened.learned().is_none());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn undo_after_a_halving_restores_the_absent_prior() {
        let dir = scratch("undo-halved");
        let mut memory = Memory::open(&dir, &Flat, DAY);
        let pick = Pick {
            gap: 0,
            letters: false,
            words: vec![word("漢字", "かんじ", NOUN, 5000)],
        };
        memory.learn(&pick, true, &Flat, DAY);
        memory.learn(&pick, true, &Flat, DAY);
        memory.save(DAY).unwrap();
        // One halving on, the strengthened entry stands at count 1, where the state before
        // the second learn, halved the same way, is spent: taking the learn back removes it.
        let mut reopened = Memory::open(&dir, &Flat, DAY + 32);
        assert_eq!(reopened.records[0].count, 1);
        assert!(reopened.undo_last(&Flat));
        assert!(reopened.is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_reopened_undo_restores_the_strengthened_entry_it_held() {
        let dir = scratch("undo-reopen-soon");
        let mut memory = Memory::open(&dir, &Flat, DAY);
        let pick = Pick {
            gap: 1200,
            letters: false,
            words: vec![word("漢字", "かんじ", NOUN, 5000)],
        };
        memory.learn(&pick, true, &Flat, DAY);
        memory.learn(&pick, true, &Flat, DAY);
        memory.save(DAY).unwrap();
        // Inside the first halving period nothing has decayed, so the undo restores the
        // first state exactly, as it does without a reopen.
        let mut reopened = Memory::open(&dir, &Flat, DAY + 5);
        assert!(reopened.undo_last(&Flat));
        let record = &reopened.records[&key(&pick.words)];
        assert_eq!((record.count, record.used, record.needed), (1, DAY, 1200));
        assert_eq!(
            entry(&reopened, "かんじ"),
            [("漢字".into(), 5000 - 1200 - 1000)]
        );
        assert!(!reopened.undo_last(&Flat), "the take-back is single-step");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn undo_cannot_resurrect_what_a_save_has_spent() {
        let dir = scratch("undo-save-spent");
        let mut memory = Memory::open(&dir, &Flat, DAY);
        let pick = Pick {
            gap: 0,
            letters: false,
            words: vec![word("漢字", "かんじ", NOUN, 5000)],
        };
        memory.learn(&pick, true, &Flat, DAY);
        // The second learn strengthens the entry, so the undo holds the first state as a
        // record to restore, not just a creation to remove.
        memory.learn(&pick, true, &Flat, DAY);
        // The save itself ages the store by two halvings, with no reopen in between: the
        // entry is spent, and the undo's earlier state is spent with it.
        memory.save(DAY + 64).unwrap();
        assert!(memory.is_empty(), "the entry itself is spent");
        assert!(
            !memory.undo_last(&Flat),
            "and there is nothing left to take back"
        );
        assert!(memory.is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn undo_after_a_halving_at_save_restores_the_absent_prior() {
        let dir = scratch("undo-save-halved");
        let mut memory = Memory::open(&dir, &Flat, DAY);
        let pick = Pick {
            gap: 0,
            letters: false,
            words: vec![word("漢字", "かんじ", NOUN, 5000)],
        };
        memory.learn(&pick, true, &Flat, DAY);
        memory.learn(&pick, true, &Flat, DAY);
        memory.save(DAY + 32).unwrap();
        // One halving on, the strengthened entry stands at count 1, where the state before
        // the second learn, halved the same way, is spent: taking the learn back removes it.
        assert_eq!(memory.records[0].count, 1);
        assert!(memory.undo_last(&Flat));
        assert!(memory.is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_undo_restores_the_strengthened_entry_after_a_save() {
        let dir = scratch("undo-save-soon");
        let mut memory = Memory::open(&dir, &Flat, DAY);
        let pick = Pick {
            gap: 1200,
            letters: false,
            words: vec![word("漢字", "かんじ", NOUN, 5000)],
        };
        memory.learn(&pick, true, &Flat, DAY);
        memory.learn(&pick, true, &Flat, DAY);
        // Inside the first halving period the save decays nothing, so the undo restores the
        // first state exactly, as it does without a save.
        memory.save(DAY + 5).unwrap();
        assert!(memory.undo_last(&Flat));
        let record = &memory.records[&key(&pick.words)];
        assert_eq!((record.count, record.used, record.needed), (1, DAY, 1200));
        assert_eq!(
            entry(&memory, "かんじ"),
            [("漢字".into(), 5000 - 1200 - 1000)]
        );
        assert!(!memory.undo_last(&Flat), "the take-back is single-step");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_blocked_entry_stays_inert_across_a_reopen() {
        let dir = scratch("block-reopen");
        let mut memory = Memory::open(&dir, &Flat, DAY);
        let pick = Pick {
            gap: 1200,
            letters: false,
            words: vec![word("漢字", "かんじ", NOUN, 5000)],
        };
        memory.learn(&pick, true, &Flat, DAY);
        memory.block("かんじ", "漢字", &Flat);
        memory.save(DAY).unwrap();
        let reopened = Memory::open(&dir, &Flat, DAY);
        assert_eq!(reopened.len(), 1);
        assert!(
            reopened
                .learned()
                .unwrap()
                .entry("かんじ", "漢字", NOUN, NOUN)
                .is_none()
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    fn saved(name: &str) -> (PathBuf, Memory) {
        let dir = scratch(name);
        let mut memory = Memory::open(&dir, &Flat, DAY);
        memory.learn(&sentence(), true, &Flat, DAY);
        memory.save(DAY).unwrap();
        (dir, memory)
    }

    #[test]
    fn reset_converges_when_readable_after_late_saves_and_interrupted_erasure() {
        for sample in 0..12 {
            let dir = scratch("reset-schedule");
            fs::create_dir_all(&dir).unwrap();
            let request = format!("00000000-0000-4000-8000-{sample:012}");
            let unknown = dir.join("future-learning");
            fs::write(&unknown, b"old").unwrap();
            let mut writer = Memory::open(&dir, &Flat, DAY);
            writer.learn(&sentence(), true, &Flat, DAY);

            // A stop before deletion, after deletion, or before publishing the new snapshot.
            if sample % 3 != 0 {
                fs::remove_dir_all(&dir).unwrap();
            }
            if sample % 3 == 2 {
                fs::create_dir(&dir).unwrap();
                fs::write(dir.join(".incomplete"), b"uncommitted").unwrap();
            }
            let mut current = Memory::new()
                .prepare_reset(&dir, &request, &Flat, DAY)
                .unwrap()
                .unwrap();
            assert!(!unknown.exists() && !dir.join(".incomplete").exists());
            assert!(current.is_empty() && current.notice_owed());
            current.learn(&sentence(), true, &Flat, DAY);
            assert!(current.save(DAY).unwrap());
            let exact = read_stored(&dir).unwrap().unwrap();
            assert_eq!(exact.reset.unwrap().request, request);
            assert!(!exact.entries.is_empty());

            assert!(writer.save(DAY).unwrap());
            // With no readable request, ordinary open can read even the late writer's old file.
            let old = Memory::open(&dir, &Flat, DAY);
            assert!(!old.is_empty() && old.reset.is_none());
            let mut recovered = current
                .prepare_reset(&dir, &request, &Flat, DAY)
                .unwrap()
                .unwrap();
            assert!(recovered.is_empty() && recovered.notice_owed());
            assert!(Memory::open(&dir, &Flat, DAY).notice_owed());
            recovered.notice_shown();
            assert!(recovered.save(DAY).unwrap());
            let saved = Memory::open(&dir, &Flat, DAY);
            assert!(!saved.notice_owed());
            assert!(
                saved
                    .prepare_reset(&dir, &request, &Flat, DAY)
                    .unwrap()
                    .is_none()
            );
            if cfg!(target_os = "macos") {
                assert!(
                    std::process::Command::new("/usr/bin/trash")
                        .arg("-s")
                        .arg(&dir)
                        .status()
                        .unwrap()
                        .success()
                );
            } else {
                fs::remove_dir_all(&dir).unwrap();
            }
        }
    }

    #[test]
    fn a_crash_before_the_marker_keeps_the_last_file() {
        let (dir, memory) = saved("before-marker");
        fs::write(dir.join(TEMP), b"{\"version\":1,\"entr").unwrap();
        let reopened = Memory::open(&dir, &Flat, DAY);
        assert!(!reopened.is_paused());
        assert_eq!(reopened.records, memory.records);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_crash_after_the_marker_redoes_the_copy() {
        let (dir, _) = saved("after-marker");
        let mut newer = Memory::open(&dir, &Flat, DAY);
        newer.learn(
            &Pick {
                gap: 0,
                letters: false,
                words: vec![word("漢字", "かんじ", NOUN, 5000)],
            },
            true,
            &Flat,
            DAY,
        );
        newer.save(DAY).unwrap();
        // As if the copy over the main file stopped halfway.
        let full = fs::read(dir.join(TEMP)).unwrap();
        fs::write(dir.join(FILE), &full[..full.len() / 2]).unwrap();
        fs::write(dir.join(PAUSE), b"").unwrap();
        let reopened = Memory::open(&dir, &Flat, DAY);
        assert!(!reopened.is_paused());
        assert!(!dir.join(PAUSE).exists());
        assert_eq!(reopened.records, newer.records);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_copy_that_fails_again_keeps_learning_off() {
        let (dir, _) = saved("copy-fails");
        fs::remove_file(dir.join(FILE)).unwrap();
        fs::create_dir(dir.join(FILE)).unwrap();
        fs::write(dir.join(PAUSE), b"").unwrap();
        let mut memory = Memory::open(&dir, &Flat, DAY);
        assert!(memory.is_paused());
        assert!(memory.learned().is_none());
        assert!(!memory.learn(&sentence(), true, &Flat, DAY));
        assert!(!memory.save(DAY).unwrap());
        assert!(dir.join(PAUSE).exists());
        // Once the copy can be made, the next open recovers.
        fs::remove_dir(dir.join(FILE)).unwrap();
        let recovered = Memory::open(&dir, &Flat, DAY);
        assert!(!recovered.is_paused());
        assert_eq!(recovered.len(), 5);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_marker_without_a_copy_starts_over() {
        let (dir, _) = saved("no-copy");
        fs::remove_file(dir.join(TEMP)).unwrap();
        fs::write(dir.join(PAUSE), b"").unwrap();
        let memory = Memory::open(&dir, &Flat, DAY);
        assert!(!memory.is_paused());
        assert!(memory.is_empty());
        assert!(!dir.join(PAUSE).exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_corrupt_file_starts_empty_and_bad_entries_are_dropped() {
        let dir = scratch("corrupt");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(FILE), b"not json").unwrap();
        assert!(Memory::open(&dir, &Flat, DAY).is_empty());
        let good = Record {
            words: vec![word("漢字", "かんじ", NOUN, 5000)].into(),
            needed: 0,
            count: 1,
            used: DAY,
            updated: DAY,
        };
        let bad = Record {
            words: vec![word("漢字", "かんじ", 60_000, 5000)].into(),
            ..good.clone()
        };
        let stored = Stored {
            version: VERSION,
            reset: None,
            entries: vec![good.clone(), bad],
            blocked: Vec::new(),
            last_learn: None,
        };
        fs::write(dir.join(FILE), serde_json::to_vec(&stored).unwrap()).unwrap();
        let memory = Memory::open(&dir, &Flat, DAY);
        assert_eq!(memory.records.values().collect::<Vec<_>>(), [&good]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parts_of_speech_follow_mozc_id_def() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/mozc/id.def");
        let Ok(text) = fs::read_to_string(&path) else {
            eprintln!(
                "skipped: {} is missing; run `just fetch-mozc`",
                path.display()
            );
            return;
        };
        for line in text.lines() {
            let (id, name) = line.split_once(' ').unwrap();
            let id: u16 = id.parse().unwrap();
            let fields: Vec<&str> = name.split(',').collect();
            let expected = match (fields[0], fields[1]) {
                ("BOS/EOS", _) => Pos::Boundary,
                ("接頭詞", _) => Pos::Prefix,
                ("助詞" | "助動詞" | "記号", _) => Pos::Function,
                (_, "接尾" | "非自立" | "動詞非自立的" | "特殊" | "接尾可能") => {
                    Pos::Function
                }
                _ => Pos::Content,
            };
            assert_eq!(pos(id), expected, "{line}");
        }
    }
}
