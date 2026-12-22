//! Typo-tolerant romaji-to-Japanese decoding.
//!
//! Keystrokes are explained by romaji units with typing-error costs (channel.rs), units are joined
//! into dictionary words, and words are ranked by Mozc word and connection costs. A word lattice
//! over keystroke positions is searched with k-best Viterbi. The best path that uses only the keys
//! exactly as typed is the baseline a normal IME would show; a correction replaces it only when it
//! wins by a margin.
//!
//! Every decode starts from scratch, so a Decoder holds no state between calls and can be shared
//! between threads; what was committed before the keys comes in as an argument. Where costs tie, the order is fixed: steps by the first kana in the order the
//! position's edges give them, and Viterbi entries by cost, then by the order they arrive in.

use std::borrow::Cow;
use std::collections::{HashSet, VecDeque};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use indexmap::IndexMap;

use crate::channel::{Channel, Observation, UnitTrie, UnknownKey};
use crate::english::{self, English};
use crate::learning::Learned;
use crate::lexicon::{CharSet, Core, Entry, Lexicon, Prefix, Readings, UNKNOWN_ID};
use crate::literal;
use crate::ngram::NGram;
use crate::num::{fsum, round_int, round_to};
use crate::romaji::{Chunk, Composition, RomajiTable, Unit, default_table};
use crate::typed_first;
use crate::types::{Candidate, DecodeResult, DecoderParams, Keystroke, Segment, SpellingOrder};

const MAX_READING: usize = 16;
const STATE_BEAM: usize = 64;
const MAX_READINGS_PER_SPAN: usize = 16;
const MAX_ENTRIES_PER_SPAN_READING: usize = 8;
// A unit typed with no key at all: a vowel, or the doubled consonant of a sokuon.
const OMITTED_VOWELS: [(&str, &str); 5] = [
    ("あ", "a"),
    ("い", "i"),
    ("う", "u"),
    ("え", "e"),
    ("お", "o"),
];
const READING_SLOTS: usize = 3;
// Paths read back from the lattice; more than the per-node beam so other readings can surface.
const MAX_PATHS: usize = 24;
// Partial paths carried across each keystroke boundary; the rest cannot plausibly reach the top.
const POSITION_BEAM: usize = 128;
// Searches run at once by default; the phone has two performance cores and a few efficiency ones.
const MAX_THREADS: usize = 4;
// Candidates the rerank chooses among: the strip shows eight.
pub const RERANK_REACH: usize = 8;
// What an English form costs beyond the first the hypothesis offers.
const OTHER_FORM: i64 = 500;
// Mozc's part-of-speech id for the start and the end of a sentence.
const BOS: u16 = 0;
pub(crate) const EOS: u16 = 0;

/// FxHash, rustc's hasher. Search hashes short kana keys millions of times per second, where
/// SipHash's resistance to chosen keys buys nothing; iteration order is insertion order either way.
#[derive(Default)]
struct FxHasher(u64);

impl FxHasher {
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl Hasher for FxHasher {
    fn write(&mut self, bytes: &[u8]) {
        let mut words = bytes.chunks_exact(8);
        for word in &mut words {
            self.add(u64::from_le_bytes(word.try_into().unwrap()));
        }
        let rest = words.remainder();
        if !rest.is_empty() {
            let mut word = [0u8; 8];
            word[..rest.len()].copy_from_slice(rest);
            self.add(u64::from_le_bytes(word));
        }
    }

    fn write_u8(&mut self, n: u8) {
        self.add(u64::from(n));
    }

    fn write_u16(&mut self, n: u16) {
        self.add(u64::from(n));
    }

    fn write_u32(&mut self, n: u32) {
        self.add(u64::from(n));
    }

    fn write_u64(&mut self, n: u64) {
        self.add(n);
    }

    fn write_usize(&mut self, n: usize) {
        self.add(n as u64);
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

type Map<K, V> = IndexMap<K, V, BuildHasherDefault<FxHasher>>;

#[derive(Clone, Copy, Debug)]
struct State {
    /// The last unit of the spelling, in the search's links; NO_LINK for the empty reading.
    link: u32,
    channel: f64,
    edits: u32,
    /// Characters in the reading.
    len: usize,
    /// Where the reading leads among all readings.
    all: Prefix,
    /// Where it leads among the core readings, if it starts one; always so once corrected.
    core: Option<Prefix>,
}

/// States by reading, the reading known by where it leads among all readings.
type States = Map<Prefix, State>;

/// One unit of a state's spelling, after the unit its parent link holds. Most states are dropped
/// before a word ends on them, so their readings are only spelled out when one does.
struct Link<'a> {
    parent: u32,
    kana: &'a str,
    romaji: &'a str,
    tail_completion: bool,
}

const NO_LINK: u32 = u32::MAX;

fn link<'a>(
    links: &mut Vec<Link<'a>>,
    parent: u32,
    kana: &'a str,
    romaji: &'a str,
    tail_completion: bool,
) -> u32 {
    links.push(Link {
        parent,
        kana,
        romaji,
        tail_completion,
    });
    (links.len() - 1) as u32
}

/// The reading and romaji a link ends.
fn spell(links: &[Link], mut at: u32) -> (String, String) {
    let mut units = Vec::new();
    while at != NO_LINK {
        let unit = &links[at as usize];
        units.push(unit);
        at = unit.parent;
    }
    let reading = units.iter().rev().map(|u| u.kana).collect();
    let romaji = units.iter().rev().map(|u| u.romaji).collect();
    (reading, romaji)
}

static ASCII: [u8; 128] = {
    let mut bytes = [0u8; 128];
    let mut i = 0;
    while i < 128 {
        bytes[i] = i as u8;
        i += 1;
    }
    bytes
};

/// An ASCII character as a string that lives as long as the program.
fn ascii(ch: char) -> &'static str {
    let i = ch as usize;
    std::str::from_utf8(&ASCII[i..i + 1]).expect("an ASCII character")
}

/// Keys [start, end) read as kana (or a literal letter) at a channel cost in nats.
#[derive(Clone, Debug)]
struct Edge {
    start: usize,
    end: usize,
    kana: String,
    romaji: String,
    cost: f64,
    literal: bool,
    tail_completion: bool,
}

/// An edge as word search reads it.
#[derive(PartialEq)]
struct Step {
    cost: f64,
    kana: String,
    end: usize,
    romaji: String,
    /// Characters in the kana.
    len: usize,
    tail_completion: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Node<'a> {
    start: usize,
    end: usize,
    surface: Cow<'a, str>,
    reading: Arc<str>,
    romaji: Arc<str>,
    lid: u16,
    rid: u16,
    word_cost: i64,
    channel: f64,
    tail_completion: bool,
}

impl Node<'_> {
    fn total(&self, scale: f64) -> f64 {
        self.word_cost as f64 + scale * self.channel
    }
}

/// The unit edges from one keystroke position, grouped the way word search reads them.
struct Position<'a> {
    /// Non-literal edges by first kana, cheapest first.
    groups: Map<char, Vec<Step>>,
    /// The groups' first kana, in order.
    firsts: CharSet,
    /// The exactly typed edges as unknown words, so any typed kana can stand alone.
    unknown: Vec<Node<'a>>,
}

#[derive(Default)]
struct PairWork<'a> {
    positions: Vec<Position<'a>>,
    nodes: Vec<Node<'a>>,
    // Last position visited, and the ranges of this start in the two contiguous node runs.
    spans: Vec<(usize, std::ops::Range<usize>, std::ops::Range<usize>)>,
}

pub struct Decoder {
    lexicon: Arc<Lexicon>,
    params: DecoderParams,
    table: &'static RomajiTable,
    units: Vec<Unit>,
    trie: UnitTrie,
    sokuon_keys: HashSet<char>,
    channel: Channel,
    core: Core,
    attached: Attached,
}

/// What a decoder carries besides its settings; every copy made with other settings keeps it.
#[derive(Clone)]
struct Attached {
    threads: usize,
    learned: Option<Arc<Learned>>,
    ngram: Option<Arc<NGram>>,
    english: Option<Arc<English>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// A key that is not a letter key of the Japanese layout.
    UnknownKey(char),
    /// A part-of-speech id the connection matrix does not have.
    UnknownId(u16),
}

impl From<UnknownKey> for DecodeError {
    fn from(e: UnknownKey) -> Self {
        DecodeError::UnknownKey(e.0)
    }
}

fn chars(text: &str) -> usize {
    text.chars().count()
}

fn sort_by_cost<T>(items: &mut [T], cost: impl Fn(&T) -> f64) {
    items.sort_by(|a, b| cost(a).total_cmp(&cost(b)));
}

/// Whether the keyboard makes `surface` for `reading` itself: the reading in hiragana or
/// katakana, or the keys as typed in half or full width.
fn is_local_form(reading: &str, surface: &str) -> bool {
    let katakana = reading.chars().map(|c| match c {
        'ぁ'..='ゖ' => char::from_u32(c as u32 + 0x60).unwrap_or(c),
        _ => c,
    });
    surface == reading
        || surface.chars().eq(katakana)
        || surface.chars().all(|c| c.is_ascii_graphic())
        || surface.chars().all(|c| ('！'..='～').contains(&c))
}

impl Decoder {
    pub fn new(lexicon: Arc<Lexicon>, params: DecoderParams) -> Self {
        let table = default_table();
        let units = table.units();
        let trie = UnitTrie::new(units.iter().enumerate());
        let core = lexicon.core_for(params.core_cost);
        Decoder {
            channel: Channel::new(&params),
            sokuon_keys: table.sokuon_keys(),
            lexicon,
            params,
            table,
            units,
            trie,
            core,
            attached: Attached {
                threads: thread::available_parallelism().map_or(1, |n| n.get().min(MAX_THREADS)),
                learned: None,
                ngram: None,
                english: None,
            },
        }
    }

    pub fn params(&self) -> &DecoderParams {
        &self.params
    }

    pub fn lexicon(&self) -> &Arc<Lexicon> {
        &self.lexicon
    }

    pub fn with_params(&self, params: DecoderParams) -> Decoder {
        let mut decoder = Decoder::new(self.lexicon.clone(), params);
        decoder.attached = self.attached.clone();
        decoder
    }

    /// This decoder with the entries the user's picks taught (learning.rs), searched like a user
    /// dictionary; with None, decodes are as without learning.
    pub fn with_learned(&self, learned: Option<Arc<Learned>>) -> Decoder {
        let mut decoder = self.with_params(self.params.clone());
        decoder.attached.learned = learned;
        decoder
    }

    pub fn learned(&self) -> Option<&Learned> {
        self.attached.learned.as_deref()
    }

    /// This decoder with the character n-gram that `DecoderParams::rerank` reranks the
    /// conversions of the first reading with; without one, the rerank is off whatever the params.
    pub fn with_ngram(&self, ngram: Option<Arc<NGram>>) -> Decoder {
        let mut decoder = self.with_params(self.params.clone());
        decoder.attached.ngram = ngram;
        decoder
    }

    pub fn ngram(&self) -> Option<&NGram> {
        self.attached.ngram.as_deref()
    }

    /// This decoder with the English word list and letter n-gram that `DecoderParams::english`
    /// prices keys spelled in Latin letters with; without them, nothing is offered in letters.
    pub fn with_english(&self, english: Option<Arc<English>>) -> Decoder {
        let mut decoder = self.with_params(self.params.clone());
        decoder.attached.english = english;
        decoder
    }

    pub fn english(&self) -> Option<&English> {
        self.attached.english.as_deref()
    }

    /// Each form the English hypothesis offers for `keys`, best first, with what it costs as a
    /// word before learning.
    fn english_forms<'a>(&'a self, keys: &'a str) -> Vec<(&'a str, i64)> {
        let Some(english) = self
            .english()
            .filter(|_| self.params.english && english::is_key(keys))
        else {
            return Vec::new();
        };
        let first =
            self.params.english_cost + round_int(self.params.english_scale * english.nats(keys));
        english
            .forms(keys)
            .into_iter()
            .enumerate()
            .map(|(i, form)| (form, first + if i == 0 { 0 } else { OTHER_FORM }))
            .collect()
    }

    fn listed(&self, keys: &str) -> bool {
        self.english()
            .is_some_and(|e| e.words.forms(keys).is_some())
    }

    /// What the English `form` of `keys` costs as a word, before learning, when the hypothesis
    /// offers it.
    pub fn english_word(&self, keys: &str, form: &str) -> Option<i64> {
        self.english_forms(keys)
            .into_iter()
            .find(|&(f, _)| f == form)
            .map(|(_, cost)| cost)
    }

    /// The keys spelled in Latin letters, one candidate per form the English hypothesis offers,
    /// cheapest first.
    fn english_candidates(&self, keys: &str, start: &[u16]) -> Vec<Candidate> {
        let forms = self.english_forms(keys);
        if forms.is_empty() {
            return Vec::new();
        }
        let ends =
            self.opening(start, UNKNOWN_ID) + f64::from(self.lexicon.transition(UNKNOWN_ID, EOS));
        let mut candidates: Vec<Candidate> = forms
            .into_iter()
            .map(|(form, cost)| {
                let word = self
                    .learned()
                    .and_then(|l| l.entry(keys, form, UNKNOWN_ID, UNKNOWN_ID))
                    .map_or(cost, |e| e.cost);
                Candidate {
                    surface: form.to_owned(),
                    reading: keys.to_owned(),
                    romaji: keys.to_owned(),
                    cost: round_int(ends + word as f64),
                    channel: 0.0,
                    segments: vec![Segment {
                        surface: form.to_owned(),
                        reading: keys.to_owned(),
                        romaji: keys.to_owned(),
                        observed: keys.to_owned(),
                        edited: false,
                        lid: UNKNOWN_ID,
                        rid: UNKNOWN_ID,
                    }],
                    corrected: false,
                    english: true,
                    tail_completion: false,
                }
            })
            .collect();
        candidates.sort_by_key(|c| c.cost);
        candidates
    }

    /// How many threads a decode searches on; 1 keeps it on the calling thread, for callers that
    /// run decodes in parallel themselves.
    pub fn set_threads(&mut self, threads: usize) {
        self.attached.threads = threads.max(1);
    }

    /// `final_` false means the user is still typing: trailing romaji that has not composed yet
    /// stays pending, is left out of decoding, and nothing is applied automatically.
    pub fn decode(
        &self,
        keys: &[Keystroke],
        final_: bool,
        limit: usize,
    ) -> Result<DecodeResult, DecodeError> {
        self.decode_after(&[], keys, final_, limit)
    }

    /// The right part-of-speech ids of the dictionary entries that spell `surface` with
    /// `reading`. A committed word read on its own ends a sentence, so the id its conversion
    /// chose can be the wrong one for what follows (に as an adverbial ending, not a case
    /// particle). Literal digit runs keep their numeric id. Other words the dictionary lacks
    /// get the unknown word's id.
    pub fn left_ids(&self, reading: &str, surface: &str) -> Vec<u16> {
        // Literal digit runs get this id in the lattice even without a dictionary entry.
        if !reading.is_empty()
            && reading.bytes().all(|b| b.is_ascii_digit())
            && (reading == surface
                || literal::number_forms(reading, true)
                    .iter()
                    .any(|(form, _)| form == surface))
        {
            return vec![literal::NUMBER_ID];
        }
        let readings = self.lexicon.all();
        let entries: Vec<_> = readings
            .follow(readings.root(), reading)
            .into_iter()
            .flat_map(|at| self.lexicon.entries_at(at))
            .collect();
        let ids_of = |entries: &[Entry]| -> Vec<u16> {
            entries
                .iter()
                .filter(|e| e.surface == surface)
                .map(|e| e.rid)
                .collect()
        };
        // Word search reads only the first entries, so a word it offered keeps the ids those
        // give it. One that only the open list offers gets the ids of its own entries, except a
        // local form, which the keyboard offered before the list and learned as unknown.
        let read = entries.len().min(MAX_ENTRIES_PER_SPAN_READING);
        let mut ids = ids_of(&entries[..read]);
        if ids.is_empty() && !is_local_form(reading, surface) {
            ids = ids_of(&entries);
        }
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            ids.push(UNKNOWN_ID);
        }
        ids
    }

    /// What the first word connects to: the ids `left` with `left_context` on, else the start of
    /// a sentence.
    pub(crate) fn start_ids<'a>(&self, left: &'a [u16]) -> &'a [u16] {
        if self.params.left_context && !left.is_empty() {
            left
        } else {
            &[BOS]
        }
    }

    /// The connection cost from the best of the start ids to a first word.
    pub(crate) fn opening(&self, start: &[u16], lid: u16) -> f64 {
        start
            .iter()
            .map(|&id| self.lexicon.transition(id, lid))
            .min()
            .expect("at least one start id") as f64
    }

    /// Decodes keys typed right after a committed word that can have the right part-of-speech
    /// ids `left` (`Segment::rid`, or `left_ids`); the first word connects to whichever of them
    /// suits it best. With `left_context` off, or no ids, the keys start a sentence.
    pub fn decode_after(
        &self,
        left: &[u16],
        keys: &[Keystroke],
        final_: bool,
        limit: usize,
    ) -> Result<DecodeResult, DecodeError> {
        self.decode_with(left, keys, final_, limit, None)
    }

    /// Answers the typing and Enter requests for exactly the same keys and context.
    pub fn decode_pair(
        &self,
        left: &[u16],
        keys: &[Keystroke],
        limit: usize,
    ) -> Result<(DecodeResult, DecodeResult), DecodeError> {
        let mut pair = PairWork::default();
        let typed = self.decode_with(left, keys, false, limit, Some(&mut pair))?;
        let committed = self.decode_with(left, keys, true, limit, Some(&mut pair))?;
        Ok((typed, committed))
    }

    fn decode_with<'a>(
        &'a self,
        left: &[u16],
        keys: &[Keystroke],
        final_: bool,
        limit: usize,
        pair: Option<&mut PairWork<'a>>,
    ) -> Result<DecodeResult, DecodeError> {
        if let Some(&id) = left
            .iter()
            .find(|&&id| id as usize >= self.lexicon.matrix_size)
        {
            return Err(DecodeError::UnknownId(id));
        }
        let start = self.start_ids(left);
        if let Some(bad) = keys
            .iter()
            .find(|k| self.channel.key_index(k.key).is_none() && !literal::is_literal(k.key))
        {
            return Err(DecodeError::UnknownKey(bad.key));
        }
        let symbols = literal::trailing_symbols(keys);
        if symbols > 0 && symbols < keys.len() {
            // A symbol ends the romaji before it, so the letters are read in full: kikan。 is
            // 期間。 as kikan and Enter would read it.
            let (letters, symbols) = keys.split_at(keys.len() - symbols);
            let mut result = self.decode_keys(start, letters, true, limit, pair)?;
            let symbols = literal::symbol_segments(symbols);
            for c in result.candidates.iter_mut().chain(&mut result.baseline) {
                literal::append_symbols(c, &symbols);
            }
            result
                .preedit
                .extend(symbols.iter().map(|s| s.surface.as_str()));
            result.auto_apply &= final_;
            return Ok(result);
        }
        self.decode_keys(start, keys, final_, limit, pair)
    }

    fn decode_keys<'a>(
        &'a self,
        start: &[u16],
        keys: &[Keystroke],
        final_: bool,
        limit: usize,
        mut pair: Option<&mut PairWork<'a>>,
    ) -> Result<DecodeResult, DecodeError> {
        let typed: String = keys.iter().map(|k| k.key).collect();
        let composition = self.table.compose(&typed, final_);
        let span = if final_ {
            keys.len()
        } else {
            composition.body_end()
        };
        let english = self.english_candidates(&typed, start);
        if span == 0 {
            let mut candidates = english;
            candidates.truncate(limit);
            return Ok(DecodeResult {
                preedit: composition.display(),
                pending: composition.pending,
                baseline: candidates.first().cloned(),
                candidates,
                auto_apply: false,
                tail_rival_gap: None,
            });
        }
        let strokes = &keys[..span];
        let typed: Vec<char> = strokes.iter().map(|k| k.key).collect();
        let obs = self.channel.observe(strokes)?;
        let nodes = self.lattice(
            &typed,
            &composition,
            &obs,
            final_,
            start == [literal::NUMBER_ID],
            pair.as_deref_mut(),
        );
        let drawn_out = self
            .params
            .protect_drawn_out
            .then(|| typed_first::drawn_out_syllable(&composition))
            .flatten();
        let (baseline, candidates, wins, tail_rival_gap) = self.rank(
            &nodes,
            &typed,
            limit,
            start,
            english,
            (final_, span == keys.len(), drawn_out.as_deref()),
        );
        if let Some(pair) = pair
            && pair.nodes.is_empty()
        {
            pair.nodes = nodes;
        }
        Ok(DecodeResult {
            preedit: composition.display(),
            pending: composition.pending,
            baseline,
            candidates,
            auto_apply: final_ && wins,
            tail_rival_gap,
        })
    }

    /// The pruned nodes of every start: those of the spans that have an unknown word first, then
    /// the others, each in the order their spans first appear.
    fn lattice<'a>(
        &'a self,
        typed: &[char],
        composition: &Composition,
        obs: &Observation,
        final_: bool,
        after_number: bool,
        mut pair: Option<&mut PairWork<'a>>,
    ) -> Vec<Node<'a>> {
        let total = typed.len();
        let mut chunks: Vec<Vec<&Chunk>> = vec![Vec::new(); total];
        for chunk in &composition.chunks {
            if chunk.end <= total {
                chunks[chunk.start].push(chunk);
            }
        }
        let positions: Vec<Position> = (0..total)
            .map(|start| self.position(start, &chunks[start], obs, final_))
            .collect();
        // Each start searches on its own, so starts go to whichever thread is free and their
        // nodes are put back in start order.
        // A search also inspects the key at its last visited position (omitted units)
        // and distinguishes the terminal position for numbers. Both calls use the same
        // keystrokes; common terminal positions are safe only at equal lattice lengths.
        let common = pair.as_ref().map_or(0, |old| {
            let count = positions
                .iter()
                .zip(&old.positions)
                .take_while(|(a, b)| a.unknown == b.unknown && a.groups.iter().eq(b.groups.iter()))
                .count();
            count + usize::from(count == total && count == old.positions.len())
        });
        let next = AtomicUsize::new(0);
        let work = || {
            let mut done = Vec::new();
            loop {
                let start = next.fetch_add(1, Ordering::Relaxed);
                if start >= total {
                    break done;
                }
                let follows_number = if start == 0 {
                    after_number
                } else {
                    literal::is_digit(typed[start - 1])
                };
                if let Some(old) = pair.as_ref()
                    && let Some((last, first, rest)) = old.spans.get(start)
                    && *last < common
                {
                    done.push((
                        start,
                        *last,
                        (
                            old.nodes[first.clone()].to_vec(),
                            old.nodes[rest.clone()].to_vec(),
                        ),
                    ));
                    continue;
                }
                let (words, last) = self.search(&positions, start, typed, follows_number);
                done.push((
                    start,
                    last,
                    self.prune(&positions[start].unknown, &words, follows_number, total),
                ));
            }
        };
        let threads = self.attached.threads.min(total);
        let mut pruned: Vec<_> = if threads > 1 {
            thread::scope(|scope| {
                let helpers: Vec<_> = (1..threads).map(|_| scope.spawn(work)).collect();
                let mut all = work();
                for helper in helpers {
                    all.extend(helper.join().expect("a search thread panicked"));
                }
                all
            })
        } else {
            work()
        };
        pruned.sort_by_key(|(start, _, _)| *start);
        let save = pair.as_ref().is_some_and(|p| p.positions.is_empty());
        let mut spans = Vec::new();
        let mut rest_offset = if save {
            pruned.iter().map(|(_, _, (f, _))| f.len()).sum()
        } else {
            0
        };
        let mut first = Vec::new();
        let mut rest = Vec::new();
        for (_, last, (f, r)) in pruned {
            if save {
                spans.push((
                    last,
                    first.len()..first.len() + f.len(),
                    rest_offset..rest_offset + r.len(),
                ));
                rest_offset += r.len();
            }
            first.extend(f);
            rest.push(r);
        }
        first.extend(rest.into_iter().flatten());
        let has_literals = typed.iter().any(|&k| literal::is_literal(k));
        // The ranges refer to the node order before learned or literal nodes replace words.
        if save
            && (self.attached.learned.is_some() || after_number || has_literals)
            && let Some(pair) = pair.as_deref_mut()
        {
            pair.nodes = first.clone();
        }
        if let Some(learned) = &self.attached.learned {
            self.add_learned(&mut first, &positions, learned);
        }
        if after_number {
            first.retain(|n| !literal::shows_number(&n.surface));
        }
        if has_literals {
            add_literals(&mut first, typed, composition.pending.is_empty());
        }
        if save && let Some(pair) = pair {
            pair.spans = spans;
            pair.positions = positions;
        }
        first
    }

    /// Adds the learned entries that the keys spell as typed, in place of the same words from the
    /// dictionary, whose paths would otherwise crowd out others.
    fn add_learned<'a>(
        &'a self,
        nodes: &mut Vec<Node<'a>>,
        positions: &[Position<'a>],
        learned: &'a Learned,
    ) {
        let edges: Vec<Vec<(usize, &str, &str)>> = positions
            .iter()
            .map(|p| {
                p.unknown
                    .iter()
                    .map(|n| (n.end, n.reading.as_ref(), n.romaji.as_ref()))
                    .collect()
            })
            .collect();
        let found = learned.find(&edges, self.params.english);
        if found.is_empty() {
            return;
        }
        // Spans first, so the strings of the few nodes over a learned entry's span are all that
        // get compared.
        let width = positions.len() + 1;
        let mut spans = vec![false; width * width];
        for f in &found {
            spans[f.start * width + f.end] = true;
        }
        nodes.retain(|n| {
            !spans[n.start * width + n.end]
                || !found.iter().any(|f| {
                    (f.start, f.end, f.entry.lid, f.entry.rid) == (n.start, n.end, n.lid, n.rid)
                        && *f.entry.surface == *n.surface
                        && f.reading == *n.reading
                })
        });
        nodes.extend(found.into_iter().map(|f| Node {
            start: f.start,
            end: f.end,
            surface: Cow::Borrowed(&f.entry.surface),
            reading: f.reading.into(),
            romaji: f.romaji.into(),
            lid: f.entry.lid,
            rid: f.entry.rid,
            word_cost: f.entry.cost,
            channel: 0.0,
            tail_completion: false,
        }));
    }

    // A single edge keeps the two halves of the swap on the same path.
    fn cross_unit_edges(&self, at: usize, keys: &[Option<char>]) -> Vec<Edge> {
        use crate::channel::MAX_UNIT_SPAN;
        let mut edges = Vec::new();
        for boundary in at + 1..(at + MAX_UNIT_SPAN + 1).min(keys.len()) {
            let before = keys[boundary - 1];
            let after = keys[boundary];
            if before == after {
                continue;
            }
            let left = self
                .trie
                .exact(keys[at..boundary - 1].iter().copied().chain([after]));
            if left.is_empty() {
                continue;
            }
            for end in boundary + 1..=(boundary + MAX_UNIT_SPAN).min(keys.len()) {
                let right = self.trie.exact(
                    [before]
                        .into_iter()
                        .chain(keys[boundary + 1..end].iter().copied()),
                );
                for a in left
                    .iter()
                    .map(|&i| &self.units[i])
                    .filter(|u| !u.final_only)
                {
                    for b in right
                        .iter()
                        .map(|&i| &self.units[i])
                        .filter(|u| !u.final_only)
                    {
                        edges.push(Edge {
                            start: at,
                            end,
                            kana: format!("{}{}", a.kana, b.kana),
                            romaji: format!("{}{}", a.romaji, b.romaji),
                            cost: self.channel.transpose_cost,
                            literal: false,
                            tail_completion: false,
                        });
                    }
                }
            }
        }
        edges
    }

    fn position<'a>(
        &'a self,
        start: usize,
        chunks: &[&Chunk],
        obs: &Observation,
        final_: bool,
    ) -> Position<'a> {
        let mut by_key: Map<(usize, String), Edge> = Map::default();
        let mut add = |edge: Edge| {
            let key = (edge.end, edge.kana.clone());
            match by_key.get(&key) {
                Some(current) if edge.cost >= current.cost => {}
                _ => {
                    by_key.insert(key, edge);
                }
            }
        };
        for chunk in chunks {
            add(Edge {
                start: chunk.start,
                end: chunk.end,
                kana: chunk.text.clone(),
                romaji: chunk.romaji.clone(),
                cost: 0.0,
                literal: chunk.literal,
                tail_completion: false,
            });
        }
        for m in self
            .channel
            .match_units(&self.trie, &self.units, obs, start, final_)
        {
            let unit = &self.units[m.unit];
            add(Edge {
                start,
                end: m.end,
                kana: unit.kana.clone(),
                romaji: unit.romaji.clone(),
                cost: m.cost,
                literal: false,
                tail_completion: m.tail_completion,
            });
        }
        if self.params.cross_unit_transposition
            && self.channel.transpose_cost.is_finite()
            && self.channel.transpose_cost <= self.params.max_unit_cost
        {
            for edge in self.cross_unit_edges(start, &obs.keys) {
                add(edge);
            }
        }
        let mut groups: Map<char, Vec<Step>> = Map::default();
        let mut unknown = Vec::new();
        for edge in by_key.into_values() {
            if edge.cost == 0.0 {
                unknown.push(Node {
                    start: edge.start,
                    end: edge.end,
                    surface: Cow::Owned(edge.kana.clone()),
                    reading: edge.kana.as_str().into(),
                    romaji: edge.romaji.as_str().into(),
                    lid: UNKNOWN_ID,
                    rid: UNKNOWN_ID,
                    word_cost: self.params.unknown_cost,
                    channel: 0.0,
                    tail_completion: false,
                });
            }
            if !edge.literal {
                let first = edge.kana.chars().next().expect("kana is not empty");
                groups.entry(first).or_default().push(Step {
                    cost: edge.cost,
                    len: chars(&edge.kana),
                    kana: edge.kana,
                    end: edge.end,
                    romaji: edge.romaji,
                    tail_completion: edge.tail_completion,
                });
            }
        }
        for steps in groups.values_mut() {
            sort_by_cost(steps, |s| s.cost);
        }
        let firsts = CharSet::new(&groups.keys().copied().collect::<Vec<_>>());
        Position {
            groups,
            firsts,
            unknown,
        }
    }

    /// The nodes of one start worth keeping: those of the spans that have an unknown word, then
    /// those of the others, each in the order the spans first appear.
    fn prune<'a>(
        &self,
        unknown: &[Node<'a>],
        words: &[Node<'a>],
        follows_number: bool,
        span: usize,
    ) -> (Vec<Node<'a>>, Vec<Node<'a>>) {
        // Exact and corrected nodes are pruned separately so corrections never crowd out the
        // nodes the baseline path needs.
        type Group<'n, 'a> = Map<(&'n str, u16, u16), &'n Node<'a>>;
        let mut by_span: Map<(usize, usize, bool), Group> = Map::default();
        let mut with_unknown = None;
        for nodes in [unknown, words] {
            for node in nodes {
                let group = by_span
                    .entry((node.start, node.end, node.channel > 0.0))
                    .or_default();
                let key = (node.surface.as_ref(), node.lid, node.rid);
                match group.get(&key) {
                    Some(kept) if node.channel >= kept.channel => {}
                    _ => {
                        group.insert(key, node);
                    }
                }
            }
            with_unknown.get_or_insert(by_span.len());
        }
        let with_unknown = with_unknown.unwrap_or(0);
        let scale = self.params.scale;
        let mut first = Vec::new();
        let mut rest = Vec::new();
        for (i, group) in by_span.into_values().enumerate() {
            let kept = if i < with_unknown {
                &mut first
            } else {
                &mut rest
            };
            let mut sorted: Vec<&Node> = group.into_values().collect();
            sort_by_cost(&mut sorted, |n| {
                n.total(scale)
                    + if follows_number && n.channel == 0.0 {
                        self.number_connection(n.lid, n.rid, n.end == span) as f64
                    } else {
                        0.0
                    }
            });
            let mut by_reading: Map<&str, Vec<&Node>> = Map::default();
            for node in sorted {
                let same = by_reading.entry(node.reading.as_ref()).or_default();
                if same.len() < MAX_ENTRIES_PER_SPAN_READING {
                    same.push(node);
                }
            }
            for same in by_reading.into_values().take(MAX_READINGS_PER_SPAN) {
                kept.extend(same.into_iter().cloned());
            }
        }
        (first, rest)
    }

    /// Dictionary words whose reading can be spelled by unit edges from `start`.
    ///
    /// States are (position, reading); only the cheapest spelling of each state survives, and
    /// only edges whose first kana can continue the reading are tried.
    fn search(
        &self,
        positions: &[Position],
        start: usize,
        typed: &[char],
        follows_number: bool,
    ) -> (Vec<Node<'_>>, usize) {
        let span = typed.len();
        let mut last = start;
        let mut frontier: Vec<Option<States>> = vec![None; span + 1];
        let mut links = Vec::new();
        let root = State {
            link: NO_LINK,
            channel: 0.0,
            edits: 0,
            len: 0,
            all: self.readings(false).root(),
            core: Some(self.readings(true).root()),
        };
        frontier[start] = Some(Map::from_iter([(root.all, root)]));
        let mut words = Vec::new();
        for pos in start..=span {
            let Some(mut states) = frontier[pos].take() else {
                continue;
            };
            last = pos;
            self.add_omitted_units(&mut states, &mut links, typed.get(pos).copied());
            if states.len() > STATE_BEAM {
                states.sort_by(|_, a, _, b| a.channel.total_cmp(&b.channel));
                states.truncate(STATE_BEAM);
            }
            self.add_words(
                &mut words,
                start,
                pos,
                &states,
                &links,
                follows_number.then_some(span),
            );
            if pos < span {
                self.extend(&mut frontier, &mut links, &states, &positions[pos]);
            }
        }
        (words, last)
    }

    fn add_words<'a>(
        &'a self,
        words: &mut Vec<Node<'a>>,
        start: usize,
        end: usize,
        states: &States,
        links: &[Link],
        number_span: Option<usize>,
    ) {
        let params = &self.params;
        for state in states.values() {
            if state.edits > params.max_word_edits.min(1 + state.len as u32 / 3) {
                continue;
            }
            let mut shared: Option<(Arc<str>, Arc<str>)> = None;
            let mut add = |e: Entry<'a>| {
                if state.channel == 0.0 || e.cost <= params.core_cost {
                    let (reading, romaji) = shared
                        .get_or_insert_with(|| {
                            let (reading, romaji) = spell(links, state.link);
                            (reading.into(), romaji.into())
                        })
                        .clone();
                    words.push(Node {
                        start,
                        end,
                        surface: Cow::Borrowed(e.surface),
                        reading,
                        romaji,
                        lid: e.lid,
                        rid: e.rid,
                        word_cost: e.cost as i64,
                        channel: state.channel,
                        tail_completion: links[state.link as usize].tail_completion,
                    });
                }
            };
            let entries = self.lexicon.entries_at(state.all);
            // Rank exact entries by their cost after a number before the per-reading cap.
            // A cheap homophone on its own can otherwise crowd out the best counter.
            if let Some(span) = number_span.filter(|_| state.channel == 0.0) {
                let mut ranked: Vec<_> = entries
                    .filter(|e| !literal::shows_number(e.surface))
                    .collect();
                ranked.sort_by_key(|e| {
                    i64::from(e.cost) + self.number_connection(e.lid, e.rid, end == span)
                });
                ranked
                    .into_iter()
                    .take(MAX_ENTRIES_PER_SPAN_READING)
                    .for_each(&mut add);
            } else {
                entries
                    .take(MAX_ENTRIES_PER_SPAN_READING)
                    .for_each(&mut add);
            }
        }
    }

    fn number_connection(&self, lid: u16, rid: u16, terminal: bool) -> i64 {
        let opening = i64::from(self.lexicon.transition(literal::NUMBER_ID, lid));
        if terminal {
            opening + i64::from(self.lexicon.transition(rid, EOS))
        } else {
            opening
        }
    }

    fn readings(&self, corrected: bool) -> Readings<'_> {
        if corrected {
            self.lexicon.core(&self.core)
        } else {
            self.lexicon.all()
        }
    }

    /// Takes each state along the edges whose first kana can continue its reading.
    fn extend<'p>(
        &self,
        frontier: &mut [Option<States>],
        links: &mut Vec<Link<'p>>,
        states: &States,
        position: &'p Position,
    ) {
        let params = &self.params;
        let (all, core) = (self.readings(false), self.readings(true));
        let (mut all_follows, mut core_follows) = (Vec::new(), Vec::new());
        for state in states.values() {
            if state.len >= MAX_READING {
                continue;
            }
            let corrected = state.channel != 0.0;
            all.follow_chars(state.all, &position.firsts, &mut all_follows);
            match state.core {
                Some(at) => core.follow_chars(at, &position.firsts, &mut core_follows),
                None => {
                    core_follows.clear();
                    core_follows.resize(position.groups.len(), None);
                }
            }
            let follows = if corrected {
                &core_follows
            } else {
                &all_follows
            };
            for (g, (first, steps)) in position.groups.iter().enumerate() {
                if follows[g].is_none() {
                    continue;
                }
                let (first_all, first_core) = (all_follows[g], core_follows[g]);
                // Steps are sorted by cost, so the first one over budget ends the group.
                for step in steps {
                    let next_channel = state.channel + step.cost;
                    let next_edits = state.edits + u32::from(step.cost > 0.0);
                    if next_edits > params.max_word_edits || next_channel > params.max_word_channel
                    {
                        break;
                    }
                    let rest = &step.kana[first.len_utf8()..];
                    // A core reading is a reading, so a corrected reading that is not one is not
                    // a core reading either.
                    let Some(next_all) = first_all.and_then(|at| all.follow(at, rest)) else {
                        continue;
                    };
                    let targets = frontier[step.end].get_or_insert_with(Map::default);
                    if targets
                        .get(&next_all)
                        .is_some_and(|seen| seen.channel <= next_channel)
                    {
                        continue;
                    }
                    let next_core = first_core.and_then(|at| core.follow(at, rest));
                    if next_channel != 0.0 && next_core.is_none() {
                        continue;
                    }
                    targets.insert(
                        next_all,
                        State {
                            link: link(
                                links,
                                state.link,
                                &step.kana,
                                &step.romaji,
                                step.tail_completion,
                            ),
                            channel: next_channel,
                            edits: next_edits,
                            len: state.len + step.len,
                            all: next_all,
                            core: next_core,
                        },
                    );
                }
            }
        }
    }

    /// Adds the states that add one unit typed with no key to the states already there.
    ///
    /// Unit matching needs at least one key per unit, so a skipped vowel (ryo for ryou) or a
    /// skipped sokuon (wakata for wakatta) is only reachable here. A sokuon also has to split
    /// across words (わかっ + た), which a った unit edge cannot do.
    fn add_omitted_units(
        &self,
        states: &mut States,
        links: &mut Vec<Link>,
        next_key: Option<char>,
    ) {
        let params = &self.params;
        let delete_cost = self.channel.delete_cost;
        let (all, core) = (self.readings(false), self.readings(true));
        let mut omitted: Vec<(&str, &str)> = OMITTED_VOWELS.to_vec();
        if let Some(key) = next_key
            && self.sokuon_keys.contains(&key)
        {
            omitted.push(("っ", ascii(key)));
        }
        let kana: Vec<char> = omitted.iter().flat_map(|(kana, _)| kana.chars()).collect();
        let omitted_kana = CharSet::new(&kana);
        let (mut follows, mut all_follows) = (Vec::new(), Vec::new());
        // Each state extends as it was before any of this; a state replaced before its turn
        // keeps its old value here.
        let mut replaced: Vec<(usize, State)> = Vec::new();
        for i in 0..states.len() {
            let before = replaced.iter().position(|(j, _)| *j == i);
            let state = match before {
                Some(at) => &replaced[at].1,
                None => &states[i],
            };
            let next_channel = state.channel + delete_cost;
            if state.edits >= params.max_word_edits || next_channel > params.max_word_channel {
                continue;
            }
            let Some(at) = state.core else {
                continue;
            };
            core.follow_chars(at, &omitted_kana, &mut follows);
            if follows.iter().all(Option::is_none) {
                continue;
            }
            let (edits, len, parent) = (state.edits, state.len, state.link);
            all.follow_chars(state.all, &omitted_kana, &mut all_follows);
            for ((&(kana, key), next_core), next_all) in
                omitted.iter().zip(&follows).zip(&all_follows)
            {
                let Some(next_core) = *next_core else {
                    continue;
                };
                let next_all = next_all.expect("a core reading is a reading");
                let seen = states
                    .get_full(&next_all)
                    .map(|(j, _, seen)| (j, seen.channel));
                if seen.is_some_and(|(_, channel)| next_channel >= channel) {
                    continue;
                }
                let next = State {
                    link: link(links, parent, kana, key, next_key.is_none()),
                    channel: next_channel,
                    edits: edits + 1,
                    len: len + 1,
                    all: next_all,
                    core: Some(next_core),
                };
                match seen {
                    Some((j, _)) => {
                        if j > i && !replaced.iter().any(|(k, _)| *k == j) {
                            replaced.push((j, states[j]));
                        }
                        states[j] = next;
                    }
                    None => {
                        states.insert(next_all, next);
                    }
                }
            }
        }
    }

    /// The baseline, the candidates in commit order, and whether the top one is a correction that
    /// clears the margins.
    fn rank(
        &self,
        nodes: &[Node],
        typed: &[char],
        limit: usize,
        start: &[u16],
        english: Vec<Candidate>,
        (final_, whole_keys, drawn_out): (bool, bool, Option<&str>),
    ) -> (Option<Candidate>, Vec<Candidate>, bool, Option<i64>) {
        let span = typed.len();
        let exact: Vec<Node> = nodes.iter().filter(|n| n.channel == 0.0).cloned().collect();
        let as_typed = self
            .viterbi(&exact, typed, span, 1, start)
            .first()
            .map(|path| self.candidate(path, typed, start));
        // The keys spelled in letters are typed as exactly as their kana are, so a correction
        // has to beat the cheaper of the two.
        let baseline = match (&as_typed, english.first()) {
            (Some(kana), Some(letters)) if letters.cost <= kana.cost => Some(letters.clone()),
            (None, Some(letters)) => Some(letters.clone()),
            _ => as_typed.clone(),
        };
        let english_baseline = baseline.as_ref().is_some_and(|b| b.english);
        // Keys the list lacks are English only by the letter n-gram, which prices long romaji
        // about as cheaply as a correction, so they are offered only as the baseline.
        let english = if english.first().is_some_and(|e| self.listed(&e.reading)) {
            english
        } else {
            Vec::new()
        };

        let mut ranked: Map<String, Candidate> = Map::default();
        for path in self.viterbi(nodes, typed, span, self.params.beam, start) {
            let candidate = self.candidate(&path, typed, start);
            ranked.entry(candidate.surface.clone()).or_insert(candidate);
        }
        let mut ranked: Vec<Candidate> = ranked.into_values().collect();
        // Kana typed as they are with some keys left as letters explain the keys worse than the
        // baseline that spells every key as a letter.
        if english_baseline {
            ranked.retain(|c| c.corrected || !has_letters(&c.reading));
        }
        for letters in &english {
            if let Some(at) = ranked.iter().position(|c| c.surface == letters.surface) {
                if ranked[at].cost < letters.cost {
                    continue;
                }
                ranked.remove(at);
            }
            let at = ranked.partition_point(|c| c.cost <= letters.cost);
            ranked.insert(at, letters.clone());
        }
        let mut candidates = distinct_readings_first(ranked);
        forms_together(&mut candidates);
        let all = candidates.clone();
        candidates.truncate(limit);
        let is_completion = |candidate: &Candidate| {
            // The partial lattice can end before a pending key the user has already typed.
            (candidate.tail_completion && whole_keys)
                || as_typed.as_ref().is_some_and(|typed| {
                    !typed.reading.is_empty()
                        && candidate
                            .reading
                            .strip_prefix(&typed.reading)
                            .is_some_and(|suffix| {
                                !suffix.is_empty()
                                    && suffix.chars().all(crate::romaji::is_kana_char)
                            })
                })
        };
        let wins = match (candidates.first(), &baseline) {
            (Some(best), Some(baseline)) => {
                // In i128, with the weight's cost held within 2^100, the difference neither
                // wraps nor saturates onto auto_margin at the ends of the settings.
                let edits = if baseline.english {
                    let cost = self.params.english_edit_weight * self.params.scale * best.channel;
                    (cost.round_ties_even() as i128).clamp(-(1 << 100), 1 << 100)
                } else {
                    0
                };
                best.corrected
                    && best.reading != baseline.reading
                    && i128::from(baseline.cost) - i128::from(best.cost) - edits
                        >= i128::from(self.params.auto_margin)
                    && rival_cost(best, &candidates, baseline) - best.cost
                        >= self.params.rival_margin
            }
            _ => false,
        };
        // The strip may drop a rival. Keep its cost before ordering, which can move spellings
        // but cannot change the leading reading of an accepted correction.
        let rival = if final_ && (wins || baseline.is_none()) {
            candidates.first().and_then(|lead| {
                all.iter()
                    .chain(&baseline)
                    .filter(|c| c.reading != lead.reading)
                    .map(|c| c.cost)
                    .min()
            })
        } else {
            None
        };
        let hold_completion = !final_
            && self.params.extended_completion
            && candidates.first().is_some_and(is_completion);
        let block_ending = wins
            && drawn_out.is_some_and(|syllable| {
                candidates
                    .first()
                    .is_some_and(|c| !c.reading.ends_with(syllable))
            });
        let wins = wins && !hold_completion && !block_ending;
        // The first candidate is what a commit would insert, so a correction leads only when it
        // clears the margin; otherwise the keys as typed stay first and corrections follow.
        if let Some(baseline) = &baseline {
            if !wins {
                let mut rest: Vec<Candidate> = all
                    .into_iter()
                    .filter(|c| c.surface != baseline.surface)
                    .collect();
                let mut ordered = vec![baseline.clone()];
                if block_ending {
                    rest.sort_by_key(|c| c.cost);
                    ordered.extend(rest);
                } else {
                    match self.params.typed_margin {
                        Some(margin) => {
                            let order = self.params.spellings;
                            ordered.extend(typed_first(
                                rest,
                                margin,
                                order == SpellingOrder::ByCost,
                            ));
                            place_spellings(&mut ordered, limit, order);
                        }
                        None => ordered.extend(rest),
                    }
                }
                ordered.truncate(limit);
                candidates = ordered;
            } else if candidates.iter().all(|c| c.surface != baseline.surface) {
                candidates.truncate(limit.saturating_sub(1));
                candidates.push(baseline.clone());
            }
        }
        if let Some(letters) = english.first() {
            let keys: String = letters.reading.clone();
            let kept: Vec<&Candidate> = english
                .iter()
                .take(1)
                .chain(english.iter().find(|c| c.surface == keys))
                .collect();
            keep_in_list(&mut candidates, &kept, baseline.as_ref(), limit);
        }
        if let (true, Some(ngram)) = (self.params.rerank, self.ngram()) {
            self.rerank(ngram, &mut candidates, baseline.as_ref());
        }
        if self.params.extended_completion
            && let Some(lead) = candidates.first_mut().filter(|c| c.corrected)
        {
            lead.tail_completion = is_completion(lead);
        }
        let tail_rival_gap = candidates
            .first()
            .filter(|c| c.tail_completion)
            .and_then(|c| rival.map(|cost| cost.saturating_sub(c.cost)));
        (baseline, candidates, wins, tail_rival_gap)
    }

    /// Puts first the conversion of the first reading the n-gram prefers by the rule of
    /// `rerank_choice`, unless the first is a conversion the user picked for these keys.
    fn rerank(&self, ngram: &NGram, candidates: &mut [Candidate], baseline: Option<&Candidate>) {
        if candidates.first().is_some_and(|c| c.english) {
            return;
        }
        if let (Some(first), Some(learned)) = (candidates.first(), self.learned())
            && learned.picked(&first.reading, &first.surface)
        {
            return;
        }
        let group = rerank_group(candidates, baseline);
        if group.len() < 2 {
            return;
        }
        let lm: Vec<f64> = group
            .iter()
            .map(|&i| ngram.logprob(&candidates[i].surface))
            .collect();
        let delta: Vec<i64> = group
            .iter()
            .map(|&i| candidates[i].cost - candidates[0].cost)
            .collect();
        let pick = rerank_choice(
            &lm,
            &delta,
            self.params.rerank_lambda,
            self.params.rerank_tau,
            self.params.scale,
        );
        candidates.swap(0, group[pick]);
    }

    /// k-best paths through the word lattice after the part-of-speech ids `start`, best first.
    fn viterbi<'n, 'a>(
        &self,
        nodes: &'n [Node<'a>],
        typed: &[char],
        span: usize,
        beam: usize,
        start: &[u16],
    ) -> Vec<Vec<&'n Node<'a>>> {
        if nodes.is_empty() {
            return Vec::new();
        }
        let (best, back, before) = self.forward(nodes, typed, span, beam, start);
        let mut finals: Vec<(usize, f64)> = Vec::new();
        for (i, node) in nodes.iter().enumerate() {
            if node.end == span {
                for k in 0..beam {
                    let close = self.connection(start, before[i * beam + k], EOS);
                    finals.push((i * beam + k, best[i * beam + k] + close));
                }
            }
        }
        finals.sort_by(|a, b| a.1.total_cmp(&b.1));
        let mut paths = Vec::new();
        for &(flat, cost) in finals.iter().take(MAX_PATHS) {
            if !cost.is_finite() {
                break;
            }
            let mut path = Vec::new();
            let (mut node, mut k) = (flat / beam, flat % beam);
            loop {
                path.push(&nodes[node]);
                match back[node * beam + k] {
                    Some((n, slot)) => (node, k) = (n, slot),
                    None => break,
                }
            }
            path.reverse();
            paths.push(path);
        }
        paths
    }

    /// The k-best forward pass: per node and slot, the cost of the best paths ending in it, the
    /// node and slot they came from, and the right id the next word connects to (`OPENING` for
    /// the start ids).
    #[allow(clippy::type_complexity)]
    fn forward(
        &self,
        nodes: &[Node],
        typed: &[char],
        span: usize,
        beam: usize,
        start: &[u16],
    ) -> (Vec<f64>, Vec<Option<(usize, usize)>>, Vec<u16>) {
        let lex = &self.lexicon;
        let scale = self.params.scale;
        let own: Vec<f64> = nodes.iter().map(|n| n.total(scale)).collect();
        let through = see_through(nodes, typed);
        let mut starts: Vec<Vec<usize>> = vec![Vec::new(); span + 1];
        let mut ends: Vec<Vec<usize>> = vec![Vec::new(); span + 1];
        for (i, n) in nodes.iter().enumerate() {
            starts[n.start].push(i);
            ends[n.end].push(i);
        }
        let mut best = vec![f64::INFINITY; nodes.len() * beam];
        let mut back: Vec<Option<(usize, usize)>> = vec![None; nodes.len() * beam];
        let mut before = vec![OPENING; nodes.len() * beam];
        for &i in &starts[0] {
            if through[i] {
                best[i * beam] = own[i];
            } else {
                best[i * beam] = self.opening(start, nodes[i].lid) + own[i];
                before[i * beam] = nodes[i].rid;
            }
        }
        let mut keep: Vec<(f64, usize)> = Vec::new();
        let mut rows: Vec<(usize, usize, f64, usize)> = Vec::new();
        let mut top: Vec<(f64, usize)> = Vec::with_capacity(beam + 1);
        // The rows have few distinct right ids and the next nodes few distinct left ids, so
        // their connection costs are read into a small table once instead of per pair from the
        // matrix, whose rows lie kilobytes apart.
        const UNSEEN: usize = usize::MAX;
        let mut rid_slot = vec![UNSEEN; lex.matrix_size + 1];
        let mut lid_slot = vec![UNSEEN; lex.matrix_size];
        let (mut rids, mut lids, mut lid_of): (Vec<u16>, Vec<u16>, Vec<usize>) =
            (Vec::new(), Vec::new(), Vec::new());
        let mut table: Vec<f64> = Vec::new();
        for pos in 1..span {
            let (prev, nxt) = (&ends[pos], &starts[pos]);
            if prev.is_empty() || nxt.is_empty() {
                continue;
            }
            // Flat index into prev × beam, as numpy reshapes best[prev].
            let arriving = |flat: usize| best[prev[flat / beam] * beam + flat % beam];
            keep.clear();
            keep.extend(
                (0..prev.len() * beam)
                    .map(|f| (arriving(f), f))
                    .filter(|(cost, _)| cost.is_finite()),
            );
            if keep.len() > POSITION_BEAM {
                // Cost then index orders the entries as a stable sort by cost would.
                let order =
                    |a: &(f64, usize), b: &(f64, usize)| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1));
                keep.select_nth_unstable_by(POSITION_BEAM - 1, order);
                keep.truncate(POSITION_BEAM);
                keep.sort_unstable_by(order);
            }
            if keep.is_empty() {
                continue;
            }
            rows.clear();
            rids.clear();
            for &(cost, f) in &keep {
                let node = prev[f / beam];
                let rid = before[node * beam + f % beam];
                let slot = &mut rid_slot[usize::from(rid).min(lex.matrix_size)];
                if *slot == UNSEEN {
                    *slot = rids.len();
                    rids.push(rid);
                }
                rows.push((node, f % beam, cost, *slot));
            }
            lids.clear();
            lid_of.clear();
            for &j in nxt {
                let lid = nodes[j].lid;
                let slot = &mut lid_slot[lid as usize];
                if *slot == UNSEEN {
                    *slot = lids.len();
                    lids.push(lid);
                }
                lid_of.push(*slot);
            }
            table.clear();
            for &rid in &rids {
                table.extend(lids.iter().map(|&lid| self.connection(start, rid, lid)));
                rid_slot[usize::from(rid).min(lex.matrix_size)] = UNSEEN;
            }
            for &lid in &lids {
                lid_slot[lid as usize] = UNSEEN;
            }
            let k = beam.min(rows.len());
            for (&j, &lid) in nxt.iter().zip(&lid_of) {
                // The k cheapest rows, ties in row order, as a stable sort would leave them.
                top.clear();
                for (r, &(_, _, cost, rid)) in rows.iter().enumerate() {
                    let total = if through[j] {
                        cost + own[j]
                    } else {
                        cost + table[rid * lids.len() + lid] + own[j]
                    };
                    if top.len() == k && top[k - 1].0.total_cmp(&total).is_le() {
                        continue;
                    }
                    let at = top.partition_point(|&(t, _)| t.total_cmp(&total).is_le());
                    if at < k {
                        if top.len() == k {
                            top.pop();
                        }
                        top.insert(at, (total, r));
                    }
                }
                for (slot, &(total, r)) in top.iter().enumerate() {
                    let (node, k) = (rows[r].0, rows[r].1);
                    best[j * beam + slot] = total;
                    back[j * beam + slot] = Some((node, k));
                    before[j * beam + slot] = if through[j] {
                        before[node * beam + k]
                    } else {
                        nodes[j].rid
                    };
                }
            }
        }
        (best, back, before)
    }

    /// The connection cost from a word with right id `rid` to one with left id `lid`; from
    /// `OPENING`, the opening cost after the start ids.
    fn connection(&self, start: &[u16], rid: u16, lid: u16) -> f64 {
        if rid == OPENING {
            self.opening(start, lid)
        } else {
            self.lexicon.transition(rid, lid) as f64
        }
    }

    fn candidate(&self, path: &[&Node], typed: &[char], start: &[u16]) -> Candidate {
        let scale = self.params.scale;
        let through = see_through(path.iter().copied(), typed);
        let mut cost = 0.0;
        let mut before = OPENING;
        for (node, through) in path.iter().zip(through) {
            if !through {
                cost += self.connection(start, before, node.lid);
                before = node.rid;
            }
        }
        cost += self.connection(start, before, EOS);
        cost += fsum(path.iter().map(|n| n.total(scale)));
        let channel = round_to(fsum(path.iter().map(|n| n.channel)), 3);
        Candidate {
            surface: path.iter().map(|n| n.surface.as_ref()).collect(),
            reading: path.iter().map(|n| n.reading.as_ref()).collect(),
            romaji: path.iter().map(|n| n.romaji.as_ref()).collect(),
            cost: round_int(cost),
            channel,
            segments: path
                .iter()
                .map(|n| Segment {
                    surface: n.surface.to_string(),
                    reading: n.reading.to_string(),
                    romaji: n.romaji.to_string(),
                    observed: typed[n.start..n.end].iter().collect(),
                    edited: n.channel > 0.0,
                    lid: n.lid,
                    rid: n.rid,
                })
                .collect(),
            corrected: channel > 0.0,
            english: false,
            tail_completion: path.last().is_some_and(|n| n.tail_completion),
        }
    }
}

/// Puts the keys of the number and symbol pages in the lattice in place of the unknown words of
/// their literal chunks: a run of digits as one number in each of its forms, which counters such
/// as 時 and 円 follow, and each symbol with the part of speech of its kind. `whole` is false
/// while romaji waits after the keys, which then do not stand alone. Beside a typed digit no word
/// read from letters shows a number, learned or not, so the numbers are exactly the digits typed:
/// にい beside a typed 2 does not read 2位. A symbol alone leaves the letters' words as they are.
/// A right id no word has, for the start of the keys.
const OPENING: u16 = u16::MAX;

/// Whether each node is a symbol typed between letters, which a path crosses at no connection
/// cost, the word before it connecting to the word after it as if it were not there: 荷物が、
/// would otherwise lose to に持つが、, whose conjunctive が takes a comma more cheaply, though
/// 荷物が comes first without the comma. Symbols alone keep their connection costs.
fn see_through<'n, 'a: 'n>(
    nodes: impl IntoIterator<Item = &'n Node<'a>>,
    typed: &[char],
) -> Vec<bool> {
    let letters = typed.iter().any(|&k| !literal::is_literal(k));
    nodes
        .into_iter()
        .map(|n| {
            letters
                && n.end == n.start + 1
                && literal::is_literal(typed[n.start])
                && !literal::is_digit(typed[n.start])
        })
        .collect()
}

fn add_literals(nodes: &mut Vec<Node>, typed: &[char], whole: bool) {
    let digit = typed.iter().any(|&k| literal::is_digit(k));
    let latin: Vec<bool> = literal::latin_keys(typed.iter().copied()).collect();
    nodes.retain(|n| {
        let over_literal =
            latin[n.start] || (n.end == n.start + 1 && literal::is_literal(typed[n.start]));
        let untyped_number = digit && literal::shows_number(&n.surface);
        !over_literal && !untyped_number
    });
    let alone = |start: usize, end: usize| whole && start == 0 && end == typed.len();
    let mut at = 0;
    while at < typed.len() {
        let key = typed[at];
        if !literal::is_literal(key) {
            at += 1;
            continue;
        }
        let end = if key.is_ascii_uppercase() {
            at + 1
                + typed[at + 1..]
                    .iter()
                    .take_while(|&&k| literal::continues_latin(k))
                    .count()
        } else if literal::is_digit(key) {
            at + typed[at..]
                .iter()
                .take_while(|&&k| literal::is_digit(k))
                .count()
        } else {
            at + 1
        };
        let keys: String = typed[at..end].iter().collect();
        let reading: String = keys.chars().map(literal::text).collect();
        let (forms, id) = if key.is_ascii_uppercase() {
            (vec![(reading.clone(), 0)], UNKNOWN_ID)
        } else if literal::is_digit(key) {
            (
                literal::number_forms(&keys, alone(at, end)),
                literal::NUMBER_ID,
            )
        } else {
            (
                literal::symbol_forms(key, alone(at, end)),
                literal::symbol_id(key),
            )
        };
        let (reading, romaji): (Arc<str>, Arc<str>) = (reading.into(), keys.into());
        nodes.extend(forms.into_iter().map(|(surface, extra)| Node {
            start: at,
            end,
            surface: Cow::Owned(surface),
            reading: reading.clone(),
            romaji: romaji.clone(),
            lid: id,
            rid: id,
            word_cost: literal::WORD_COST + extra,
            channel: 0.0,
            tail_completion: false,
        }));
        at = end;
    }
}

/// Where the candidates the rerank may put first sit in `candidates`, the first of them first:
/// those among the first RERANK_REACH with the first one's reading and correction. A strip of
/// eight shows the baseline in its last slot when a correction leads without it, so then the
/// group ends a slot early, and a longer list commits what a strip of eight does.
pub fn rerank_group(candidates: &[Candidate], baseline: Option<&Candidate>) -> Vec<usize> {
    let Some(first) = candidates.first() else {
        return Vec::new();
    };
    let mut reach = RERANK_REACH.min(candidates.len());
    if let Some(b) = baseline
        && b.reading != first.reading
        && candidates[..reach].iter().all(|c| c.surface != b.surface)
    {
        reach -= 1;
    }
    (0..reach)
        .filter(|&i| {
            candidates[i].reading == first.reading && candidates[i].corrected == first.corrected
        })
        .collect()
}

/// The rerank's rule over a group, the first entry being the decoder's first: each scores its
/// log-probability less `lambda` nats per `scale` of cost above the first, and the best replaces
/// the first only when it scores more than `tau` higher. Returns its index in the group.
pub fn rerank_choice(lm: &[f64], delta: &[i64], lambda: f64, tau: f64, scale: f64) -> usize {
    let score = |i: usize| lm[i] - lambda * delta[i] as f64 / scale;
    let best = (0..lm.len()).max_by(|&a, &b| score(a).total_cmp(&score(b)).then(b.cmp(&a)));
    match best {
        Some(b) if b != 0 && score(b) - score(0) > tau => b,
        _ => 0,
    }
}

/// Whether a reading keeps keys that did not compose as letters.
fn has_letters(reading: &str) -> bool {
    reading.bytes().any(|b| b.is_ascii())
}

/// Moves the English forms after the first right behind it. They spell the same letters, so they
/// are one choice in different capitals, which reading slots would otherwise put past the third.
fn forms_together(candidates: &mut Vec<Candidate>) {
    let Some(first) = candidates.iter().position(|c| c.english) else {
        return;
    };
    let (mut others, rest): (Vec<_>, Vec<_>) =
        candidates.drain(first + 1..).partition(|c| c.english);
    candidates.append(&mut others);
    candidates.extend(rest);
}

/// Puts each of `kept` in `candidates` when it is not there yet, in place of the last one that
/// is neither the first, the baseline nor another of `kept`, so the strip never loses them.
fn keep_in_list(
    candidates: &mut Vec<Candidate>,
    kept: &[&Candidate],
    baseline: Option<&Candidate>,
    limit: usize,
) {
    for (i, candidate) in kept.iter().enumerate() {
        if candidates.iter().any(|c| c.surface == candidate.surface) {
            continue;
        }
        if candidates.len() < limit {
            candidates.push((*candidate).clone());
            continue;
        }
        let protected = |c: &Candidate| {
            baseline.is_some_and(|b| b.surface == c.surface)
                || kept[..i].iter().any(|k| k.surface == c.surface)
        };
        if let Some(at) = (1..candidates.len())
            .rev()
            .find(|&at| !protected(&candidates[at]))
        {
            candidates[at] = (*candidate).clone();
        }
    }
}

/// The cheapest candidate of each of the first READING_SLOTS readings, then the rest by cost.
///
/// Kanji variants of one reading would otherwise fill the visible slots and hide a different
/// correction.
fn distinct_readings_first(candidates: Vec<Candidate>) -> Vec<Candidate> {
    let mut leaders = Vec::new();
    let mut readings: Vec<String> = Vec::new();
    for (i, c) in candidates.iter().enumerate() {
        if leaders.len() < READING_SLOTS && !readings.contains(&c.reading) {
            leaders.push(i);
            readings.push(c.reading.clone());
        }
    }
    let mut ordered: Vec<Candidate> = leaders.iter().map(|&i| candidates[i].clone()).collect();
    ordered.extend(
        candidates
            .into_iter()
            .enumerate()
            .filter(|(i, _)| !leaders.contains(i))
            .map(|(_, c)| c),
    );
    ordered
}

/// `candidates` in their order, except that a conversion of the keys as typed goes ahead of
/// each correction before it that costs `margin` or more above it. Kept in order among
/// themselves, the conversions as typed run cheapest first. With `by_cost`, a correction that
/// costs less than the one at the head of the queue does not wait behind it for conversions
/// that would not go ahead of it.
fn typed_first(candidates: Vec<Candidate>, margin: i64, by_cost: bool) -> Vec<Candidate> {
    let (typed, corrections): (Vec<_>, Vec<_>) = candidates
        .into_iter()
        .enumerate()
        .partition(|(_, c)| !c.corrected);
    let mut typed = typed.into_iter().peekable();
    let mut corrections: VecDeque<(usize, Candidate)> = corrections.into();
    let passes = |(t_at, t): &(usize, Candidate), (c_at, c): &(usize, Candidate)| {
        t_at < c_at || i128::from(c.cost) >= i128::from(t.cost) + i128::from(margin)
    };
    let mut ordered = Vec::new();
    loop {
        let next = match (typed.peek(), corrections.front()) {
            (Some(t), Some(head)) if !passes(t, head) => corrections.pop_front(),
            (Some(t), Some(head)) => {
                let cheaper = by_cost
                    .then(|| corrections.iter().position(|c| c.1.cost < head.1.cost))
                    .flatten()
                    .filter(|&at| !passes(t, &corrections[at]));
                match cheaper {
                    Some(at) => corrections.remove(at),
                    None => typed.next(),
                }
            }
            (Some(_), None) => typed.next(),
            (None, Some(_)) => corrections.pop_front(),
            (None, None) => break,
        };
        ordered.extend(next.map(|(_, c)| c));
    }
    ordered
}

/// Moves the other spellings of the readings of the corrections in the first `limit` of
/// `ordered` by `order`. The first candidate never moves.
fn place_spellings(ordered: &mut Vec<Candidate>, limit: usize, order: SpellingOrder) {
    match order {
        SpellingOrder::Queued | SpellingOrder::ByCost => {}
        SpellingOrder::InsteadOfTyped => instead_of_typed(ordered, limit),
        SpellingOrder::NextTo => {
            instead_of_typed(ordered, limit);
            ordered.truncate(limit);
            next_to(ordered);
        }
        SpellingOrder::NextToAll => next_to(ordered),
    }
}

/// Cuts `ordered` to `limit`, and gives the places of the costliest conversions as typed in it to
/// the spellings left out of the readings of its corrections that cost less, cheapest first and
/// each after the first of its reading. Corrections keep their places. A place keeps its
/// conversion when no spelling left fits it: putting them in order can bring a spelling to a
/// place other than the one it was chosen for.
fn instead_of_typed(ordered: &mut Vec<Candidate>, limit: usize) {
    if ordered.len() <= limit {
        return;
    }
    let left_out = ordered.split_off(limit);
    let first_at = |reading: &str| {
        ordered
            .iter()
            .position(|c| c.corrected && c.reading == reading)
    };
    let mut spellings: Vec<(Candidate, usize)> = left_out
        .into_iter()
        .filter(|c| c.corrected)
        .filter_map(|c| first_at(&c.reading).map(|at| (c, at)))
        .collect();
    spellings.sort_by_key(|(c, _)| c.cost);
    let mut places = Vec::new();
    let mut taken = Vec::new();
    for (spelling, after) in spellings {
        let place = (after + 1..ordered.len())
            .filter(|&i| {
                let c = &ordered[i];
                !c.corrected && !c.english && c.cost > spelling.cost && !places.contains(&i)
            })
            .max_by_key(|&i| ordered[i].cost);
        if let Some(i) = place {
            places.push(i);
            taken.push((spelling, after));
        }
    }
    places.sort_unstable();
    for place in places {
        let cost = ordered[place].cost;
        if let Some(pick) = taken
            .iter()
            .position(|(spelling, after)| *after < place && spelling.cost < cost)
        {
            ordered[place] = taken.remove(pick).0;
        }
    }
}

/// `ordered` with every later candidate of a correction's reading right behind the first of it.
fn next_to(ordered: &mut Vec<Candidate>) {
    let mut rest: Vec<Option<Candidate>> = ordered.drain(..).map(Some).collect();
    for i in 0..rest.len() {
        let Some(c) = rest[i].take() else { continue };
        let reading = c.corrected.then(|| c.reading.clone());
        ordered.push(c);
        let Some(reading) = reading else { continue };
        for later in rest[i + 1..].iter_mut() {
            if later
                .as_ref()
                .is_some_and(|l| l.corrected && l.reading == reading)
            {
                ordered.extend(later.take());
            }
        }
    }
}

/// Cost of the cheapest reading other than the best one's.
///
/// Two different corrections scoring close together means the keys do not pin down what was
/// meant, so neither should be applied silently. Kanji variants of the same reading are not
/// rivals: choosing among them is ordinary conversion.
fn rival_cost(best: &Candidate, candidates: &[Candidate], baseline: &Candidate) -> i64 {
    candidates
        .iter()
        .chain(std::iter::once(baseline))
        .filter(|c| c.reading != best.reading)
        .map(|c| c.cost)
        .min()
        .expect("the baseline's reading differs from the best one's")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_unit_edges_use_only_units_available_while_typing() {
        use std::collections::BTreeSet;
        use std::path::Path;

        let lexicon = Lexicon::open(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/lexicon/mozc.tlex"),
        )
        .unwrap();
        let ordinary = Decoder::new(
            Arc::new(lexicon),
            DecoderParams {
                sigma_x: 0.02,
                sigma_y: 0.02,
                tail_weight: 0.0,
                max_unit_cost: -0.03_f64.ln(),
                ..DecoderParams::default()
            },
        );
        let enabled = ordinary.with_params(DecoderParams {
            cross_unit_transposition: true,
            ..ordinary.params().clone()
        });
        let units = ["n", "nn", "a", "ka", "te", "shi", "rya", "-", "xyu"];
        let mut covered = [0; 2];
        for a in units {
            for b in units {
                let mut observed: Vec<char> = a.chars().chain(b.chars()).collect();
                observed.swap(a.len() - 1, a.len());
                for tail in ["", "ka"] {
                    let keys: String = observed.iter().copied().chain(tail.chars()).collect();
                    let obs = enabled.channel.observe(&crate::keystrokes(&keys)).unwrap();
                    let steps = |d: &Decoder, at, final_| {
                        d.position(at, &[], &obs, final_)
                            .groups
                            .into_values()
                            .flatten()
                            .map(|e| (e.end, e.kana, e.romaji, e.cost.to_bits()))
                            .collect::<BTreeSet<_>>()
                    };
                    for at in 0..keys.len() {
                        let added = |final_| {
                            steps(&enabled, at, final_)
                                .difference(&steps(&ordinary, at, final_))
                                .cloned()
                                .collect::<BTreeSet<_>>()
                        };
                        let mid = added(false);
                        assert_eq!(mid, added(true), "{keys} at {at}");
                        for (end, kana, romaji, _) in mid {
                            let observed = &keys.as_bytes()[at..end];
                            assert!(
                                enabled.units.iter().filter(|u| !u.final_only).any(|left| {
                                    let n = left.romaji.len();
                                    let Some(right_keys) = romaji.strip_prefix(&left.romaji) else {
                                        return false;
                                    };
                                    n < observed.len()
                                        && observed[n - 1] != observed[n]
                                        && romaji.as_bytes()[n - 1] == observed[n]
                                        && romaji.as_bytes()[n] == observed[n - 1]
                                        && romaji.as_bytes()[..n - 1] == observed[..n - 1]
                                        && romaji.as_bytes()[n + 1..] == observed[n + 1..]
                                        && enabled.units.iter().any(|right| {
                                            !right.final_only
                                                && right.romaji == right_keys
                                                && kana.strip_prefix(&left.kana)
                                                    == Some(right.kana.as_str())
                                        })
                                }),
                                "{keys} at {at}: {romaji} → {kana}"
                            );
                            covered[usize::from(romaji.contains('-'))] += 1;
                        }
                    }
                }
            }
        }
        assert!(covered.iter().all(|&count| count > 0), "{covered:?}");
    }

    fn candidate(reading: &str, cost: i64, corrected: bool) -> Candidate {
        Candidate {
            surface: format!("{reading} {cost}"),
            reading: reading.into(),
            romaji: String::new(),
            cost,
            channel: 0.0,
            segments: vec![],
            corrected,
            english: false,
            tail_completion: false,
        }
    }

    /// The strip `instead_of_typed` makes of `ordered` cut at `limit`, checked against what
    /// `docs/experiments.md` records of it: corrections keep their places, and each place that
    /// changes held a conversion as typed costing more than the left-out spelling that takes it,
    /// which stands after the first of its reading. Cheapest first: no spelling placed later could
    /// have stood in an earlier place for less.
    fn check(ordered: &[Candidate], limit: usize) {
        let mut placed = ordered.to_vec();
        instead_of_typed(&mut placed, limit);
        assert_eq!(placed.len(), ordered.len().min(limit));
        let first_at = |reading: &str| {
            placed
                .iter()
                .position(|c| c.corrected && c.reading == reading)
        };
        let mut swaps: Vec<(usize, &Candidate)> = Vec::new();
        for (i, (was, now)) in ordered.iter().zip(&placed).enumerate() {
            if was == now {
                continue;
            }
            let swap = format!("place {i}: {} for {}", now.surface, was.surface);
            assert!(i > 0 && !was.corrected && !was.english, "{swap}");
            assert!(now.corrected && ordered[limit..].contains(now), "{swap}");
            assert!(now.cost < was.cost, "{swap} costs more");
            assert!(
                first_at(&now.reading).is_some_and(|at| at < i),
                "{swap} comes before the first of its reading"
            );
            for &(j, earlier) in &swaps {
                let fits =
                    first_at(&now.reading).is_some_and(|at| at < j) && now.cost < ordered[j].cost;
                assert!(
                    !fits || earlier.cost <= now.cost,
                    "{swap} is not cheapest first: place {j} holds {}",
                    earlier.surface
                );
            }
            swaps.push((i, now));
        }
    }

    #[test]
    fn a_left_out_spelling_takes_only_the_place_of_a_conversion_as_typed_that_costs_more() {
        let ordered = [
            candidate("typed", 10, false),
            candidate("correction", 50, true),
            candidate("typed", 90, false),
            candidate("second", 55, true),
            candidate("typed", 100, false),
            candidate("typed", 80, false),
            candidate("correction", 60, true),
            candidate("second", 70, true),
            candidate("correction", 85, true),
        ];
        check(&ordered, 6);
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let readings = ["a", "b"];
        for _ in 0..20_000 {
            let limit = 2 + next(7) as usize;
            let len = limit + next(8) as usize;
            let ordered: Vec<_> = (0..len)
                .map(|i| {
                    let corrected = i > 0 && next(if i < limit { 2 } else { 4 }) != 1;
                    let reading = if corrected {
                        readings[next(readings.len() as u64) as usize]
                    } else {
                        "typed"
                    };
                    candidate(reading, 1 + next(100) as i64, corrected)
                })
                .collect();
            check(&ordered, limit);
        }
    }
}
