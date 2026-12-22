//! Romaji composition following Mozc's romaji table, and the units the decoder edits over.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use crate::literal;

/// After a bare "n", these keys extend the syllable instead of closing it as ん.
pub const N_CONTINUATIONS: &str = "aiueoyn";

pub fn is_key_char(ch: char) -> bool {
    ch.is_ascii_lowercase() || ch == '-'
}

pub fn is_kana_char(ch: char) -> bool {
    ('\u{3041}'..='\u{3096}').contains(&ch) || ch == 'ー'
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub romaji: String,
    pub output: String,
    pub pending: String,
}

/// A piece of composed text and the keystrokes [start, end) that produced it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub start: usize,
    pub end: usize,
    pub romaji: String,
    pub text: String,
    pub literal: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Composition {
    pub chunks: Vec<Chunk>,
    pub pending: String,
}

impl Composition {
    pub fn body_end(&self) -> usize {
        self.chunks.last().map_or(0, |c| c.end)
    }

    pub fn display(&self) -> String {
        let mut text: String = self.chunks.iter().map(|c| c.text.as_str()).collect();
        text.push_str(&self.pending);
        text
    }
}

/// A romaji spelling that composes to kana on its own, the step the decoder corrects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unit {
    pub romaji: String,
    pub kana: String,
    pub final_only: bool,
}

fn chars(text: &str) -> usize {
    text.chars().count()
}

/// The first `n` characters of `text`.
fn head(text: &str, n: usize) -> &str {
    text.char_indices()
        .nth(n)
        .map_or(text, |(at, _)| &text[..at])
}

pub struct RomajiTable {
    /// In first appearance order; a later rule with the same romaji replaces the value in place.
    rules: Vec<Rule>,
    index: HashMap<String, usize>,
    prefixes: HashSet<String>,
    extendable: HashSet<String>,
}

impl RomajiTable {
    pub fn new(rules: Vec<Rule>) -> Self {
        let mut ordered: Vec<Rule> = Vec::new();
        let mut index = HashMap::new();
        let mut prefixes = HashSet::new();
        let mut extendable = HashSet::new();
        for rule in rules {
            let n = chars(&rule.romaji);
            for i in 1..=n {
                prefixes.insert(head(&rule.romaji, i).to_owned());
                if i < n {
                    extendable.insert(head(&rule.romaji, i).to_owned());
                }
            }
            match index.get(&rule.romaji) {
                Some(&at) => ordered[at] = rule,
                None => {
                    index.insert(rule.romaji.clone(), ordered.len());
                    ordered.push(rule);
                }
            }
        }
        RomajiTable {
            rules: ordered,
            index,
            prefixes,
            extendable,
        }
    }

    pub fn parse(text: &str) -> Self {
        let rules = text
            .lines()
            .filter_map(|line| {
                let cols: Vec<&str> = line.split('\t').collect();
                (cols.len() >= 2 && !cols[0].is_empty()).then(|| Rule {
                    romaji: cols[0].to_owned(),
                    output: cols[1].to_owned(),
                    pending: cols.get(2).copied().unwrap_or("").to_owned(),
                })
            })
            .collect();
        RomajiTable::new(rules)
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    pub fn rule(&self, romaji: &str) -> Option<&Rule> {
        self.index.get(romaji).map(|&at| &self.rules[at])
    }

    pub fn compose(&self, keys: &str, final_: bool) -> Composition {
        let mut chunks = Vec::new();
        let mut pending = String::new();
        let mut total = 0;
        for (i, (ch, latin)) in keys
            .chars()
            .zip(literal::latin_keys(keys.chars()))
            .enumerate()
        {
            total = i + 1;
            // A key of the number or symbol page is never part of a romaji rule: the built-in
            // keyboard keeps . and [ as typed, where Mozc's table reads 。 and 「.
            if latin || literal::is_literal(ch) {
                while !pending.is_empty() {
                    self.resolve(i, &mut pending, &mut chunks);
                }
                chunks.push(Chunk {
                    start: i,
                    end: i + 1,
                    romaji: ch.to_string(),
                    text: literal::text(ch).to_string(),
                    literal: true,
                });
                continue;
            }
            loop {
                if pending.is_empty() {
                    break;
                }
                let mut extended = pending.clone();
                extended.push(ch);
                if self.prefixes.contains(&extended) {
                    break;
                }
                self.resolve(i, &mut pending, &mut chunks);
            }
            let mut candidate = pending.clone();
            candidate.push(ch);
            if !self.prefixes.contains(&candidate) {
                chunks.push(Chunk {
                    start: i,
                    end: i + 1,
                    romaji: ch.to_string(),
                    text: ch.to_string(),
                    literal: true,
                });
                continue;
            }
            pending = candidate;
            if let Some(rule) = self.rule(&pending)
                && !self.extendable.contains(&pending)
            {
                let len = chars(&pending);
                let start = i + 1 - len;
                let consumed = len - chars(&rule.pending);
                chunks.push(Chunk {
                    start,
                    end: start + consumed,
                    romaji: head(&pending, consumed).to_owned(),
                    text: rule.output.clone(),
                    literal: false,
                });
                pending = rule.pending.clone();
            }
        }
        while final_ && !pending.is_empty() {
            self.resolve(total, &mut pending, &mut chunks);
        }
        Composition { chunks, pending }
    }

    fn resolve(&self, end: usize, pending: &mut String, chunks: &mut Vec<Chunk>) {
        let len = chars(pending);
        let start = end - len;
        if let Some(rule) = self.rule(pending)
            && chars(&rule.pending) < len
        {
            let consumed = len - chars(&rule.pending);
            chunks.push(Chunk {
                start,
                end: start + consumed,
                romaji: head(pending, consumed).to_owned(),
                text: rule.output.clone(),
                literal: false,
            });
            *pending = rule.pending.clone();
            return;
        }
        for (offset, ch) in pending.chars().enumerate() {
            chunks.push(Chunk {
                start: start + offset,
                end: start + offset + 1,
                romaji: ch.to_string(),
                text: ch.to_string(),
                literal: true,
            });
        }
        pending.clear();
    }

    pub fn units(&self) -> Vec<Unit> {
        let plain: Vec<Unit> = self
            .rules
            .iter()
            .filter(|r| {
                r.pending.is_empty()
                    && r.romaji != "n"
                    && r.romaji.chars().all(is_key_char)
                    && r.output.chars().all(is_kana_char)
            })
            .map(|r| Unit {
                romaji: r.romaji.clone(),
                kana: r.output.clone(),
                final_only: false,
            })
            .collect();
        let mut sokuon = Vec::new();
        for r in &self.rules {
            if r.pending.is_empty() || r.output != "っ" || !r.romaji.ends_with(&r.pending) {
                continue;
            }
            let stem = head(&r.romaji, chars(&r.romaji) - chars(&r.pending));
            for u in &plain {
                if u.romaji.starts_with(&r.pending) {
                    sokuon.push(Unit {
                        romaji: format!("{stem}{}", u.romaji),
                        kana: format!("{}{}", r.output, u.kana),
                        final_only: false,
                    });
                }
            }
        }
        let closed_n: Vec<Unit> = plain
            .iter()
            .chain(&sokuon)
            .filter(|u| !N_CONTINUATIONS.contains(u.romaji.chars().next().unwrap()))
            .map(|u| Unit {
                romaji: format!("n{}", u.romaji),
                kana: format!("ん{}", u.kana),
                final_only: false,
            })
            .collect();
        let mut units = plain;
        units.extend(sokuon);
        units.extend(closed_n);
        units.push(Unit {
            romaji: "n".into(),
            kana: "ん".into(),
            final_only: true,
        });
        units
    }

    /// Consonants whose doubling writes っ, as in tt or kk.
    pub fn sokuon_keys(&self) -> HashSet<char> {
        self.rules
            .iter()
            .filter(|r| {
                r.output == "っ" && chars(&r.pending) == 1 && r.romaji == r.pending.repeat(2)
            })
            .filter_map(|r| r.pending.chars().next())
            .collect()
    }

    /// Romaji spellings for each kana unit, shortest first, for generating typing input. In the
    /// order each kana first appears among the units.
    pub fn kana_spellings(&self) -> Vec<(String, Vec<String>)> {
        let mut spellings: Vec<(String, Vec<String>)> = Vec::new();
        let mut at: HashMap<String, usize> = HashMap::new();
        for unit in self.units() {
            if unit.final_only {
                continue;
            }
            let i = *at.entry(unit.kana.clone()).or_insert_with(|| {
                spellings.push((unit.kana.clone(), Vec::new()));
                spellings.len() - 1
            });
            spellings[i].1.push(unit.romaji);
        }
        for (_, list) in &mut spellings {
            list.sort_by(|a, b| chars(a).cmp(&chars(b)).then_with(|| a.cmp(b)));
        }
        spellings
    }
}

pub const TABLE_TSV: &str = include_str!("../resources/romanji-hiragana.tsv");

pub fn default_table() -> &'static RomajiTable {
    static TABLE: OnceLock<RomajiTable> = OnceLock::new();
    TABLE.get_or_init(|| RomajiTable::parse(TABLE_TSV))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keys of the number and symbol pages stay as typed even where Mozc's table has a rule for
    /// them, as the built-in keyboard keeps . and [, and they end the romaji before them.
    #[test]
    fn number_and_symbol_keys_stay_as_typed() {
        let table = default_table();
        for (keys, display) in [
            (".", "."),
            ("ka,", "か,"),
            ("z.", "z."),
            ("[ka]", "[か]"),
            ("~", "~"),
            ("n1", "ん1"),
            ("kit2", "きt2"),
            ("ra\u{2010}men", "ら-めn"),
            ("ra-men", "らーめn"),
        ] {
            let c = table.compose(keys, false);
            assert_eq!(c.display(), display, "{keys}");
            for chunk in c
                .chunks
                .iter()
                .filter(|c| literal::is_literal(c.romaji.chars().next().unwrap()))
            {
                assert!(chunk.literal && chunk.end == chunk.start + 1, "{keys}");
            }
        }
    }

    #[test]
    fn the_bundled_table_is_current() {
        let bundled = include_str!("../../../ios/Keyboard/romaji.tsv");
        assert!(
            bundled == TABLE_TSV,
            "ios/Keyboard/romaji.tsv is stale; run `just ios-data`"
        );
    }

    fn display(keys: &str, final_: bool) -> String {
        default_table().compose(keys, final_).display()
    }

    #[test]
    fn composes_like_mozc() {
        assert_eq!(
            display("yoroshikuonehaidmaus", false),
            "よろしくおねはいdまうs"
        );
        assert_eq!(display("konnnichiha", true), "こんにちは");
        assert_eq!(display("kitte", true), "きって");
        assert_eq!(display("matcha", true), "まっちゃ");
        assert_eq!(display("ra-men", true), "らーめん");
        assert_eq!(display("ra-men", false), "らーめn");
        assert_eq!(display("shinbun", true), "しんぶん");
    }

    #[test]
    fn pending_stays_until_final() {
        let table = default_table();
        let c = table.compose("kak", false);
        assert_eq!(c.pending, "k");
        assert_eq!(c.body_end(), 2);
        assert_eq!(table.compose("kak", true).pending, "");
    }

    #[test]
    fn chunk_ends_follow_the_keys() {
        let c = default_table().compose("kitte", true);
        let ends: Vec<usize> = c.chunks.iter().map(|c| c.end).collect();
        assert_eq!(ends, vec![2, 3, 5]);
    }

    #[test]
    fn chunks_cover_every_key_once() {
        let keys = "yoroshikuonehaidmaus";
        let c = default_table().compose(keys, true);
        let covered: Vec<usize> = c.chunks.iter().flat_map(|c| c.start..c.end).collect();
        assert_eq!(covered, (0..keys.len()).collect::<Vec<_>>());
        let literal: Vec<&str> = c
            .chunks
            .iter()
            .filter(|c| c.literal)
            .map(|c| c.text.as_str())
            .collect();
        assert_eq!(literal, ["d", "s"]);
        assert_eq!(c.pending, "");
        assert_eq!(default_table().compose(keys, false).pending, "s");
    }

    #[test]
    fn units_compose_to_their_kana() {
        let table = default_table();
        for unit in table.units() {
            assert_eq!(
                table.compose(&unit.romaji, true).display(),
                unit.kana,
                "{unit:?}"
            );
        }
    }

    #[test]
    fn spellings_include_both_romanizations() {
        let spellings = default_table().kana_spellings();
        let of = |kana: &str| &spellings.iter().find(|(k, _)| k == kana).unwrap().1;
        for (kana, both) in [("し", ["si", "shi"]), ("つ", ["tu", "tsu"])] {
            for romaji in both {
                assert!(of(kana).iter().any(|s| s == romaji), "{kana} {romaji}");
            }
        }
    }

    #[test]
    fn sokuon_keys_are_the_consonants_that_double() {
        let table = default_table();
        let keys = table.sokuon_keys();
        assert!(['k', 't', 's', 'p'].iter().all(|k| keys.contains(k)));
        assert!(!"naiueo".chars().any(|k| keys.contains(&k)));
        for key in keys {
            let doubled = format!("{key}{key}a");
            assert!(
                table.compose(&doubled, true).display().starts_with('っ'),
                "{doubled}"
            );
        }
    }

    #[test]
    fn units_cover_sokuon_and_closed_n() {
        let units = default_table().units();
        let has =
            |romaji: &str, kana: &str| units.iter().any(|u| u.romaji == romaji && u.kana == kana);
        assert!(has("ka", "か"));
        assert!(has("kka", "っか"));
        assert!(has("nka", "んか"));
        assert!(!has("nna", "んな"));
        assert!(units.last().unwrap().final_only);
        assert!(default_table().sokuon_keys().contains(&'t'));
        assert!(!default_table().sokuon_keys().contains(&'n'));
    }
}
