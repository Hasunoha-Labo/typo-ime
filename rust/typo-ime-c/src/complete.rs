use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use serde_json::Value;
use typo_ime::lexicon::{Entry, Prefix};
use typo_ime::romaji::{Unit, default_table, is_kana_char};
use typo_ime::{Candidate, DecodeResult, Decoder, Keystroke, Segment, learning::Pick};

use crate::candidate;

const MAX_EXTRA_KEYS: usize = 3;
const EXTRA_KEY_COST: i64 = 400;
const MAX_DICTIONARY_COST: u16 = 5500;
const MAX_CHECKS: usize = 2;
const CACHE_SIZE: usize = 512;

#[derive(Default)]
pub(crate) struct EnterGate {
    decoder: Option<Arc<Decoder>>,
    by_reading: HashMap<String, Checked>,
}

struct Checked {
    spelling: String,
    enter: String,
    alternate: Option<Candidate>,
}

impl EnterGate {
    fn check(&mut self, decoder: &Arc<Decoder>, word: &Candidate) -> Option<&Checked> {
        if !self
            .decoder
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, decoder))
        {
            self.by_reading.clear();
            self.decoder = Some(Arc::clone(decoder));
        }
        // An alternate romaji spelling can compete with a different English word.
        if self
            .by_reading
            .get(&word.reading)
            .is_none_or(|result| result.spelling != word.romaji)
        {
            if default_table().compose(&word.romaji, true).display() != word.reading {
                return None;
            }
            let answer = decoder
                .decode_after(&[], &typo_ime::keystrokes(&word.romaji), true, crate::LIMIT)
                .ok()?;
            let enter = answer.commit_text();
            let alternate = answer
                .candidates
                .iter()
                .skip(1)
                .find(|candidate| {
                    let [s] = candidate.segments.as_slice() else {
                        return false;
                    };
                    candidate.reading == word.reading
                        && !candidate.english
                        && decoder.lexicon().lookup(&s.reading).any(|entry| {
                            entry.surface == s.surface
                                && entry.lid == s.lid
                                && entry.rid == s.rid
                                && common_word(&entry)
                        })
                })
                .cloned()
                .map(|mut candidate| {
                    candidate.romaji.clone_from(&word.romaji);
                    candidate
                });
            if self.by_reading.len() == CACHE_SIZE {
                self.by_reading.clear();
            }
            self.by_reading.insert(
                word.reading.clone(),
                Checked {
                    spelling: word.romaji.clone(),
                    enter: enter.to_owned(),
                    alternate,
                },
            );
        }
        self.by_reading
            .get(&word.reading)
            .filter(|result| result.enter == word.surface)
    }
}

fn completion_json(decoder: &Decoder, word: &Candidate) -> Value {
    let mut json = candidate(word, Some(&Pick::of(word, 0, decoder)));
    json["pending"] = Value::String(String::new());
    json
}

// Both ends of a lexicon entry must be able to stand alone, even for prejoined entries.
// The ids are of Mozc's id.def: nouns that stand alone, adverbs, interjections, and the plain and
// spoken imperative forms of verbs and adjectives. Literary forms (文語, ラ変, 四段, 命令ｙｏ, an
// adjective's 命令ｅ) stay out: 安んず for `yasun` and うつくし for `utsuku` were pinned through them. So does
// 地域,一般 (1924), which holds 沖の and given names beside 富士山; the prefectures and countries
// (1925 to 1928) are kept.
fn standalone(id: u16) -> bool {
    match id {
        577..=856 => matches!(
            id,
            586..=587 | 590..=591 | 605..=606 | 609..=610 | 619 | 621 | 630..=631 | 633
                | 666..=672 | 680..=686 | 710..=711 | 713 | 719 | 722..=723 | 730..=731
                | 738..=739 | 759..=766 | 789..=791 | 798..=799 | 809..=816 | 836..=837
        ),
        2391..=2472 => matches!(id, 2392 | 2418..=2419 | 2425..=2429 | 2459..=2460 | 2467),
        _ => {
            matches!(id, 12..=28 | 1841..=1849 | 1851..=1918 | 1925..=1928 | 1931..=1935 | 2591..=2592)
        }
    }
}

fn common_word(entry: &Entry<'_>) -> bool {
    if entry.cost > MAX_DICTIONARY_COST || !standalone(entry.lid) || !standalone(entry.rid) {
        return false;
    }
    let mut letters = entry.surface.chars();
    let Some(first) = letters.next() else {
        return false;
    };
    let kana = |c| is_kana_char(c) || matches!(c, 'ァ'..='ヺ');
    let japanese = |c| {
        kana(c)
            || matches!(c, 'ゝ'..='ゞ' | 'ヽ'..='ヾ' | '々' | '〆' | '㐀'..='䶿' | '一'..='鿿' | '𠀀'..='𮯯')
    };
    japanese(first)
        && letters.clone().all(japanese)
        && !(kana(first) && letters.clone().nth(1).is_some() && letters.all(|c| c == first))
}

static UNITS: LazyLock<Vec<Unit>> = LazyLock::new(|| {
    let mut units = default_table().units();
    units.sort_by_key(|u| u.romaji.len());
    units
});

struct Search<'a> {
    decoder: &'a Decoder,
    typed: &'a str,
    body: &'a str,
    pending: &'a str,
    result: &'a DecodeResult,
    best: Vec<Candidate>,
}

impl Search<'_> {
    fn extend(&mut self, at: Prefix, suffix: &mut String, kana: &mut String) {
        let readings = self.decoder.lexicon().all();
        let first = suffix.is_empty();
        let room = self.pending.len() + MAX_EXTRA_KEYS - suffix.len();
        for unit in UNITS.iter().take_while(|u| u.romaji.len() <= room) {
            if first && !unit.romaji.starts_with(self.pending) {
                continue;
            }
            let Some(end) = readings.follow(at, &unit.kana) else {
                continue;
            };
            let keys = suffix.len();
            let reading = kana.len();
            suffix.push_str(&unit.romaji);
            kana.push_str(&unit.kana);
            let extra = suffix.len() - self.pending.len();
            if extra != 0
                && readings.value_at(end).is_some()
                && default_table().compose(suffix, true).display() == *kana
            {
                self.record(end, suffix, kana, extra);
            }
            if extra < MAX_EXTRA_KEYS && !unit.final_only {
                self.extend(end, suffix, kana);
            }
            suffix.truncate(keys);
            kana.truncate(reading);
        }
    }

    fn record(&mut self, at: Prefix, suffix: &str, kana: &str, extra: usize) {
        let reading = format!("{}{kana}", self.body);
        let lexicon = self.decoder.lexicon();
        for entry in lexicon
            .entries_at(at)
            .take_while(|e| e.cost <= MAX_DICTIONARY_COST)
        {
            if !common_word(&entry)
                || (extra == MAX_EXTRA_KEYS
                    && !matches!(entry.rid, 12..=28 | 1841..=1918 | 1931..=1935))
                || (self.pending.is_empty()
                    && self
                        .result
                        .candidates
                        .iter()
                        .any(|c| c.surface == entry.surface))
            {
                continue;
            }
            let word_cost = self
                .decoder
                .learned()
                .and_then(|l| l.entry(&reading, entry.surface, entry.lid, entry.rid))
                .map_or(i64::from(entry.cost), |e| e.cost);
            let cost = word_cost
                + i64::from(lexicon.transition(0, entry.lid))
                + EXTRA_KEY_COST * extra as i64;
            if let Some(old) = self
                .best
                .iter()
                .position(|word| word.surface == entry.surface && word.reading == reading)
            {
                if self.best[old].cost <= cost {
                    continue;
                }
                self.best.remove(old);
            }
            let at = self.best.partition_point(|word| word.cost <= cost);
            if at == MAX_CHECKS {
                continue;
            }
            let romaji = format!("{}{}", self.typed, &suffix[self.pending.len()..]);
            self.best.insert(
                at,
                Candidate {
                    surface: entry.surface.to_owned(),
                    reading: reading.clone(),
                    romaji: romaji.clone(),
                    cost,
                    channel: 0.0,
                    segments: vec![Segment {
                        surface: entry.surface.to_owned(),
                        reading: reading.clone(),
                        romaji: romaji.clone(),
                        observed: self.typed.to_owned(),
                        edited: false,
                        lid: entry.lid,
                        rid: entry.rid,
                    }],
                    corrected: false,
                    english: false,
                    tail_completion: false,
                },
            );
            self.best.truncate(MAX_CHECKS);
        }
    }
}

fn continued_word(
    decoder: &Decoder,
    keys: &[Keystroke],
    result: &DecodeResult,
    body: &str,
) -> Vec<Candidate> {
    let pending = &result.pending;
    let lexicon = decoder.lexicon();
    let readings = lexicon.all();
    let Some(at) = readings.follow(readings.root(), body) else {
        return Vec::new();
    };
    if pending.is_empty() && readings.value_at(at).is_some() {
        return Vec::new();
    }
    let typed: String = keys.iter().map(|k| k.key).collect();
    let mut search = Search {
        decoder,
        typed: &typed,
        body,
        pending,
        result,
        best: Vec::new(),
    };
    search.extend(at, &mut String::new(), &mut String::new());
    search.best
}

fn closing_n(decoder: &Decoder, body: &str, first: &Candidate) -> Option<Candidate> {
    if first.english
        || first.surface == first.reading
        || first.reading.strip_suffix('ん') != Some(body)
    {
        return None;
    }
    let [segment] = first.segments.as_slice() else {
        return None;
    };
    let entry = decoder
        .lexicon()
        .lookup(&first.reading)
        .filter(|e| e.surface == first.surface && common_word(e))
        .min_by_key(|e| (e.lid != segment.lid || e.rid != segment.rid, e.cost))?;
    // Some standalone words have a cheaper suffix entry for the same spelling (感).
    let mut word = first.clone();
    word.segments[0].lid = entry.lid;
    word.segments[0].rid = entry.rid;
    Some(word)
}

pub(crate) fn suggestion(
    gate: &mut EnterGate,
    decoder: &Arc<Decoder>,
    keys: &[Keystroke],
    result: &DecodeResult,
    final_word: Option<&Candidate>,
) -> Option<(Value, Option<Value>)> {
    let pending = &result.pending;
    let body = result.preedit.strip_suffix(pending)?;
    if keys.len() < 2
        || result.candidates.is_empty()
        || body.is_empty()
        || (pending.is_empty() && body.chars().count() == 1)
        || !body.chars().all(is_kana_char)
    {
        return None;
    }
    let closed = (pending == "n")
        .then(|| closing_n(decoder, body, final_word?))
        .flatten()
        .map(|mut word| {
            word.romaji = keys.iter().map(|key| key.key).collect();
            word
        });
    if let Some(word) = &closed
        && let Some(checked) = gate.check(decoder, word)
    {
        return Some((
            completion_json(decoder, word),
            checked
                .alternate
                .as_ref()
                .map(|candidate| completion_json(decoder, candidate)),
        ));
    }
    let mut available = continued_word(decoder, keys, result, body)
        .into_iter()
        .take(MAX_CHECKS - usize::from(closed.is_some()));
    while let Some(primary) = available.next() {
        if let Some(checked) = gate.check(decoder, &primary) {
            let alternate = checked.alternate.clone();
            let other = available.find(|word| {
                word.reading != primary.reading
                    && word.surface != primary.surface
                    && gate.check(decoder, word).is_some()
            });
            let secondary = other
                .or(alternate)
                .map(|word| completion_json(decoder, &word));
            return Some((completion_json(decoder, &primary), secondary));
        }
    }
    None
}
