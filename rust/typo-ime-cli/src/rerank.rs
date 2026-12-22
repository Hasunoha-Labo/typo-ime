//! Choosing and checking the rerank in every decode (docs/experiments.md, Rerank in every decode).
//! Each sample is decoded once with the rerank off, and the decoder's own rule is then applied to
//! its group at every (λ, τ) of the grid, which gives what a decode with the rerank on commits.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::Serialize;
use typo_ime::decoder::{rerank_choice, rerank_group};
use typo_ime::ngram::NGram;
use typo_ime::{Candidate, Decoder, Segment};

use crate::data::{Result, Sample};
use crate::eval::LIMIT;
use crate::rescore::fold;

pub const LAMBDAS: [f64; 6] = [0.0, 0.25, 0.5, 1.0, 2.0, 4.0];
pub const TAUS: [f64; 6] = [0.0, 1.0, 2.0, 3.0, 5.0, 8.0];

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Rule {
    pub lambda: f64,
    pub tau: f64,
}

pub fn grid() -> Vec<Rule> {
    LAMBDAS
        .iter()
        .flat_map(|&lambda| TAUS.iter().map(move |&tau| Rule { lambda, tau }))
        .collect()
}

/// One sample of one set, decoded with the rerank off.
pub struct Item {
    pub set: usize,
    pub id: String,
    pub sentence: String,
    pub clean: bool,
    pub gold: String,
    pub candidates: Vec<Candidate>,
    pub baseline: Option<Candidate>,
    /// `rerank_group` of the candidates.
    pub group: Vec<usize>,
}

pub fn items(decoder: &Decoder, set: usize, samples: &[Sample]) -> Result<Vec<Item>> {
    samples
        .iter()
        .map(|s| {
            let result = decoder
                .decode(&s.keys, true, LIMIT)
                .map_err(|e| format!("{}: {e:?}", s.id))?;
            Ok(Item {
                set,
                id: s.id.clone(),
                sentence: s.sentence.clone(),
                clean: s.kind == "clean",
                gold: s.surface.clone(),
                group: rerank_group(&result.candidates, result.baseline.as_ref()),
                candidates: result.candidates,
                baseline: result.baseline,
            })
        })
        .collect()
}

impl Item {
    pub fn delta(&self) -> Vec<i64> {
        self.group
            .iter()
            .map(|&i| self.candidates[i].cost - self.candidates[0].cost)
            .collect()
    }

    pub fn first(&self) -> Option<&Candidate> {
        self.candidates.first()
    }
}

/// The n-gram log-probability of each member of each item's group.
pub fn score(ngram: &NGram, items: &[Item]) -> Vec<Vec<f64>> {
    items
        .iter()
        .map(|item| {
            item.group
                .iter()
                .map(|&i| ngram.logprob(&item.candidates[i].surface))
                .collect()
        })
        .collect()
}

/// The candidate a rule puts first, by its index in the candidates.
pub fn pick(item: &Item, lm: &[f64], rule: Rule, scale: f64) -> usize {
    if item.group.len() < 2 {
        return 0;
    }
    item.group[rerank_choice(lm, &item.delta(), rule.lambda, rule.tau, scale)]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Word,
    Spelling,
}

fn is_kanji(c: char) -> bool {
    matches!(c, '\u{3005}'..='\u{3007}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}')
}

fn same_segment(a: &Segment, b: &Segment) -> bool {
    (&a.surface, &a.reading, a.lid, a.rid) == (&b.surface, &b.reading, b.lid, b.rid)
}

/// The segments of each candidate left once those they share at both ends are stripped.
pub fn middles<'a>(a: &'a Candidate, b: &'a Candidate) -> (&'a [Segment], &'a [Segment]) {
    let (mut x, mut y) = (a.segments.as_slice(), b.segments.as_slice());
    while let (Some(p), Some(q)) = (x.first(), y.first()) {
        if !same_segment(p, q) {
            break;
        }
        (x, y) = (&x[1..], &y[1..]);
    }
    while let (Some(p), Some(q)) = (x.last(), y.last()) {
        if !same_segment(p, q) {
            break;
        }
        (x, y) = (&x[..x.len() - 1], &y[..y.len() - 1]);
    }
    (x, y)
}

/// The characters of `a` and `b` between their common prefix and common suffix.
fn remainders<'a>(a: &'a str, b: &'a str) -> (Vec<char>, Vec<char>) {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    (
        a[prefix..a.len() - suffix].to_vec(),
        b[prefix..b.len() - suffix].to_vec(),
    )
}

/// Whether two conversions of one reading differ in a word or only in how it is spelled, by the
/// rule docs/experiments.md states.
pub fn kind(a: &Candidate, b: &Candidate) -> Kind {
    let (x, y) = middles(a, b);
    if x.len() != y.len()
        || x.iter()
            .zip(y)
            .any(|(p, q)| (&p.reading, p.lid, p.rid) != (&q.reading, q.lid, q.rid))
    {
        return Kind::Word;
    }
    for (p, q) in x.iter().zip(y) {
        if p.surface == q.surface {
            continue;
        }
        let (r, s) = remainders(&p.surface, &q.surface);
        let word = |a: &[char], b: &[char]| {
            a.iter().any(|&c| is_kanji(c)) && (b.is_empty() || b.iter().any(|&c| is_kanji(c)))
        };
        if word(&r, &s) || word(&s, &r) {
            return Kind::Word;
        }
    }
    Kind::Spelling
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Win,
    Loss,
    Neutral,
}

/// A surface category of a change, read off the two first surfaces. The katakana category is a
/// proxy for proper-noun and loanword-like surfaces, not a detector of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tag {
    Digit,
    Latin,
    KatakanaHeavy,
}

impl Tag {
    pub fn counts(self, tally: &Tally) -> &TagCounts {
        match self {
            Tag::Digit => &tally.digit,
            Tag::Latin => &tally.latin,
            Tag::KatakanaHeavy => &tally.katakana_heavy,
        }
    }
}

fn katakana_heavy(surface: &str) -> bool {
    let (mut chars, mut katakana) = (0, 0);
    for c in surface.chars() {
        if c.is_ascii() {
            continue;
        }
        chars += 1;
        if ('\u{30a0}'..='\u{30ff}').contains(&c) {
            katakana += 1;
        }
    }
    chars > 0 && 2 * katakana >= chars
}

/// The categories of a change, from the surface before and the surface after: a category holds
/// when either surface is in it.
pub fn tags(before: &str, after: &str) -> Vec<Tag> {
    let mut tags = Vec::new();
    if [before, after]
        .iter()
        .any(|s| s.chars().any(|c| c.is_ascii_digit()))
    {
        tags.push(Tag::Digit);
    }
    if [before, after]
        .iter()
        .any(|s| s.chars().any(|c| c.is_ascii_alphabetic()))
    {
        tags.push(Tag::Latin);
    }
    if katakana_heavy(before) || katakana_heavy(after) {
        tags.push(Tag::KatakanaHeavy);
    }
    tags
}

#[derive(Clone, Debug, Serialize)]
pub struct Change {
    pub set: usize,
    pub id: String,
    pub sentence: String,
    pub clean: bool,
    pub verdict: Verdict,
    pub kind: Kind,
    pub before: String,
    pub after: String,
    pub tags: Vec<Tag>,
    /// A loss of a different word whose right segments the corpus never shows.
    pub artifact: bool,
}

pub fn changes(items: &[Item], picks: &[usize], absent: &dyn Fn(&str) -> bool) -> Vec<Change> {
    items
        .iter()
        .zip(picks)
        .filter(|&(_, &p)| p != 0)
        .map(|(item, &p)| {
            let (before, after) = (&item.candidates[0], &item.candidates[p]);
            let verdict = match (before.surface == item.gold, after.surface == item.gold) {
                (false, true) => Verdict::Win,
                (true, false) => Verdict::Loss,
                _ => Verdict::Neutral,
            };
            let kind = kind(before, after);
            let artifact = verdict == Verdict::Loss && kind == Kind::Word && {
                let (right, _) = middles(before, after);
                let text: String = right.iter().map(|s| s.surface.as_str()).collect();
                absent(&text)
            };
            Change {
                set: item.set,
                id: item.id.clone(),
                sentence: item.sentence.clone(),
                clean: item.clean,
                verdict,
                kind,
                before: before.surface.clone(),
                after: after.surface.clone(),
                tags: tags(&before.surface, &after.surface),
                artifact,
            }
        })
        .collect()
}

/// The wins, losses and neutral changes carrying one tag. A change with several tags counts
/// under each of them, so a tally's three can add to more than its changes.
#[derive(Clone, Debug, Default, Serialize)]
pub struct TagCounts {
    pub wins: usize,
    pub losses: usize,
    pub neutral: usize,
}

impl TagCounts {
    fn add(&mut self, verdict: Verdict) {
        match verdict {
            Verdict::Win => self.wins += 1,
            Verdict::Loss => self.losses += 1,
            Verdict::Neutral => self.neutral += 1,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Tally {
    pub n: usize,
    pub before: usize,
    pub after: usize,
    pub wins: usize,
    pub losses: usize,
    pub neutral: usize,
    pub word_wins: usize,
    pub spelling_wins: usize,
    pub word_losses: usize,
    pub artifact_losses: usize,
    pub spelling_losses: usize,
    pub digit: TagCounts,
    pub latin: TagCounts,
    pub katakana_heavy: TagCounts,
    pub win_sentences: usize,
    pub loss_sentences: usize,
}

impl Tally {
    pub fn net(&self) -> i64 {
        self.wins as i64 - self.losses as i64
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwapGate {
    pub tag: Tag,
    pub max_losses: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GateVerdict {
    pub tag: Tag,
    pub max_losses: i64,
    pub losses: Vec<usize>,
    pub passed: bool,
}

pub fn gate_verdicts(gate: &[SwapGate], tallies: &[&Tally]) -> Vec<GateVerdict> {
    gate.iter()
        .map(|entry| {
            let losses: Vec<usize> = tallies
                .iter()
                .map(|tally| entry.tag.counts(tally).losses)
                .collect();
            let passed = losses
                .iter()
                .all(|&losses| losses as i64 <= entry.max_losses);
            GateVerdict {
                tag: entry.tag,
                max_losses: entry.max_losses,
                losses,
                passed,
            }
        })
        .collect()
}

pub fn swap_gate(baseline: &serde_json::Value) -> Result<Option<Vec<SwapGate>>> {
    let Some(value) = baseline.get("swap_gate") else {
        return Ok(None);
    };
    let Some(entries) = value.as_array() else {
        return Err("swap_gate in the baseline is not an array".into());
    };
    let mut gate = Vec::new();
    let mut seen: Vec<Tag> = Vec::new();
    for entry in entries {
        let Some(category) = entry.get("category").and_then(|v| v.as_str()) else {
            return Err("a swap_gate entry in the baseline has no category string".into());
        };
        let tag = match category {
            "digit" => Tag::Digit,
            "latin" => Tag::Latin,
            "katakana_heavy" => Tag::KatakanaHeavy,
            _ => {
                return Err(
                    format!("unknown swap_gate category {category:?} in the baseline").into(),
                );
            }
        };
        let Some(max_losses) = entry.get("max_losses").and_then(|v| v.as_i64()) else {
            return Err(format!(
                "swap_gate category {category:?} in the baseline has no integer max_losses"
            )
            .into());
        };
        if seen.contains(&tag) {
            return Err(
                format!("swap_gate category {category:?} appears twice in the baseline").into(),
            );
        }
        seen.push(tag);
        gate.push(SwapGate { tag, max_losses });
    }
    Ok(Some(gate))
}

pub fn render_gate(verdicts: &[GateVerdict]) -> String {
    let mut text = String::new();
    for verdict in verdicts {
        let category = match verdict.tag {
            Tag::Digit => "digit",
            Tag::Latin => "latin",
            Tag::KatakanaHeavy => "katakana_heavy",
        };
        let _ = writeln!(
            text,
            "  swap gate {category}: losses {:?} (max {}) {}",
            verdict.losses,
            verdict.max_losses,
            if verdict.passed { "PASS" } else { "FAIL" }
        );
    }
    text
}

/// The tally of the items with `clean` as given, the rule's picks and their changes.
pub fn tally(items: &[Item], picks: &[usize], changes: &[Change], clean: bool) -> Tally {
    let mut t = Tally::default();
    for (item, &p) in items.iter().zip(picks) {
        if item.clean != clean {
            continue;
        }
        t.n += 1;
        let first = |i: usize| {
            item.candidates
                .get(i)
                .is_some_and(|c| c.surface == item.gold)
        };
        t.before += usize::from(first(0));
        t.after += usize::from(first(p));
    }
    let (mut ws, mut ls) = (BTreeSet::new(), BTreeSet::new());
    for c in changes.iter().filter(|c| c.clean == clean) {
        match (c.verdict, c.kind) {
            (Verdict::Win, k) => {
                t.wins += 1;
                ws.insert(&c.sentence);
                match k {
                    Kind::Word => t.word_wins += 1,
                    Kind::Spelling => t.spelling_wins += 1,
                }
            }
            (Verdict::Loss, k) => {
                t.losses += 1;
                ls.insert(&c.sentence);
                match (k, c.artifact) {
                    (Kind::Word, true) => t.artifact_losses += 1,
                    (Kind::Word, false) => t.word_losses += 1,
                    (Kind::Spelling, _) => t.spelling_losses += 1,
                }
            }
            (Verdict::Neutral, _) => t.neutral += 1,
        }
        for tag in &c.tags {
            match tag {
                Tag::Digit => t.digit.add(c.verdict),
                Tag::Latin => t.latin.add(c.verdict),
                Tag::KatakanaHeavy => t.katakana_heavy.add(c.verdict),
            }
        }
    }
    t.win_sentences = ws.len();
    t.loss_sentences = ls.len();
    t
}

/// Wins minus losses over clean and typo samples, the quantity a rule is chosen by.
pub fn net(items: &[&Item], lm: &[&Vec<f64>], rule: Rule, scale: f64) -> i64 {
    items
        .iter()
        .zip(lm)
        .map(|(item, lm)| {
            let p = pick(item, lm, rule, scale);
            let right = |i: usize| {
                item.candidates
                    .get(i)
                    .is_some_and(|c| c.surface == item.gold)
            };
            i64::from(right(p)) - i64::from(right(0))
        })
        .sum()
}

/// The rule with the most wins minus losses, ties going to the larger τ and then the larger λ.
pub fn best(items: &[&Item], lm: &[&Vec<f64>], scale: f64) -> Rule {
    grid()
        .into_iter()
        .max_by(|a, b| {
            net(items, lm, *a, scale)
                .cmp(&net(items, lm, *b, scale))
                .then(a.tau.total_cmp(&b.tau))
                .then(a.lambda.total_cmp(&b.lambda))
        })
        .expect("a grid")
}

/// For each fold, the rule `best` chooses on the other fold of the selection set's items.
pub fn fold_rules(items: &[Item], lm: &[Vec<f64>], selection: usize, scale: f64) -> [Rule; 2] {
    let rule = |f: usize| {
        let (train, train_lm): (Vec<&Item>, Vec<&Vec<f64>>) = items
            .iter()
            .zip(lm)
            .filter(|(i, _)| i.set == selection && fold(&i.sentence) != f)
            .unzip();
        best(&train, &train_lm, scale)
    };
    [rule(0), rule(1)]
}

/// Each item's pick under its fold's rule, or under one rule for all.
pub fn picks(items: &[Item], lm: &[Vec<f64>], rules: &[Rule; 2], scale: f64) -> Vec<usize> {
    items
        .iter()
        .zip(lm)
        .map(|(item, lm)| pick(item, lm, rules[fold(&item.sentence)], scale))
        .collect()
}

pub fn render_tally(label: &str, t: &Tally) -> String {
    format!(
        "{label:<22} n={:<4} right {:>4} -> {:<4} +{} -{} ~{} ({} / {} sentences)  wins word {} spelling {}  losses word {} artifact {} spelling {}  tags digit +{} -{} ~{}  latin +{} -{} ~{}  katakana-heavy +{} -{} ~{}",
        t.n,
        t.before,
        t.after,
        t.wins,
        t.losses,
        t.neutral,
        t.win_sentences,
        t.loss_sentences,
        t.word_wins,
        t.spelling_wins,
        t.word_losses,
        t.artifact_losses,
        t.spelling_losses,
        t.digit.wins,
        t.digit.losses,
        t.digit.neutral,
        t.latin.wins,
        t.latin.losses,
        t.latin.neutral,
        t.katakana_heavy.wins,
        t.katakana_heavy.losses,
        t.katakana_heavy.neutral
    )
}

/// The distinct changes, with how many samples made each.
pub fn render_changes(changes: &[Change]) -> String {
    let mut counts: BTreeMap<(bool, &str, &str, &str, String), usize> = BTreeMap::new();
    for c in changes {
        let verdict = match c.verdict {
            Verdict::Win => "win",
            Verdict::Loss => "loss",
            Verdict::Neutral => "neutral",
        };
        let kind = match (c.kind, c.artifact) {
            (Kind::Word, true) => "word (artifact)".to_owned(),
            (Kind::Word, false) => "word".to_owned(),
            (Kind::Spelling, _) => "spelling".to_owned(),
        };
        *counts
            .entry((!c.clean, verdict, &c.before, &c.after, kind))
            .or_default() += 1;
    }
    let mut text = String::new();
    for ((typo, verdict, before, after, kind), n) in counts {
        let group = if typo { "typo" } else { "clean" };
        let _ = writeln!(
            text,
            "      {group} {verdict} {kind}: {before} -> {after} ({n})"
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(surface: &str, reading: &str, id: u16) -> Segment {
        Segment {
            surface: surface.into(),
            reading: reading.into(),
            romaji: String::new(),
            observed: String::new(),
            edited: false,
            lid: id,
            rid: id,
        }
    }

    fn cand(segments: Vec<Segment>) -> Candidate {
        Candidate {
            surface: segments.iter().map(|s| s.surface.as_str()).collect(),
            reading: segments.iter().map(|s| s.reading.as_str()).collect(),
            romaji: String::new(),
            cost: 0,
            channel: 0.0,
            segments,
            corrected: false,
            english: false,
            tail_completion: false,
        }
    }

    #[test]
    fn a_different_kanji_or_part_of_speech_is_a_different_word() {
        let pairs = [
            (
                vec![seg("提示", "ていじ", 1)],
                vec![seg("定時", "ていじ", 1)],
            ),
            (
                vec![seg("振っ", "ふっ", 2), seg("て", "て", 3)],
                vec![seg("降っ", "ふっ", 2), seg("て", "て", 3)],
            ),
            (
                vec![seg("風", "かぜ", 1), seg("を", "を", 4)],
                vec![seg("風邪", "かぜ", 1), seg("を", "を", 4)],
            ),
            (
                vec![seg("使用", "しよう", 1)],
                vec![seg("し", "し", 2), seg("よう", "よう", 5)],
            ),
            (
                vec![seg("こんにちは", "こんにちは", 6)],
                vec![seg("今日", "こんにち", 1), seg("は", "は", 4)],
            ),
        ];
        for (a, b) in pairs {
            let (a, b) = (cand(a), cand(b));
            assert_eq!(kind(&a, &b), Kind::Word, "{} {}", a.surface, b.surface);
        }
    }

    #[test]
    fn tags_read_the_two_surfaces() {
        assert_eq!(tags("提示", "定時"), Vec::<Tag>::new());
        assert_eq!(tags("あした", "明日"), Vec::<Tag>::new());
        assert_eq!(tags("第3回", "第三回"), vec![Tag::Digit]);
        assert_eq!(tags("100円", "百円"), vec![Tag::Digit]);
        assert_eq!(tags("GPT-4", "GPT-4"), vec![Tag::Digit, Tag::Latin]);
        assert_eq!(tags("東京", "トウキョウ"), vec![Tag::KatakanaHeavy]);
        assert_eq!(
            tags("Wi-Fi", "ワイファイ"),
            vec![Tag::Latin, Tag::KatakanaHeavy]
        );
        // Half katakana is heavy, a third is not, and ASCII counts for neither side.
        assert_eq!(tags("カナ語文", "カナ語文"), vec![Tag::KatakanaHeavy]);
        assert_eq!(tags("カ漢字", "漢字カ"), Vec::<Tag>::new());
        assert_eq!(tags("カA", "カA"), vec![Tag::Latin, Tag::KatakanaHeavy]);
    }

    fn item(id: &str, gold: &str, candidates: Vec<Candidate>) -> Item {
        Item {
            set: 0,
            id: id.into(),
            sentence: format!("sentence-{id}"),
            clean: true,
            gold: gold.into(),
            group: (0..candidates.len()).collect(),
            candidates,
            baseline: None,
        }
    }

    #[test]
    fn changes_carry_the_verdict_and_the_tags_and_the_tally_counts_them() {
        let items = vec![
            item(
                "win",
                "トウキョウ",
                vec![
                    cand(vec![seg("東京", "とうきょう", 1)]),
                    cand(vec![seg("トウキョウ", "とうきょう", 1)]),
                ],
            ),
            item(
                "loss",
                "第3回",
                vec![
                    cand(vec![seg("第3回", "だいさんかい", 1)]),
                    cand(vec![seg("第三回", "だいさんかい", 1)]),
                ],
            ),
            item(
                "neutral",
                "定時",
                vec![
                    cand(vec![seg("提示", "ていじ", 1)]),
                    cand(vec![seg("低事", "ていじ", 1)]),
                ],
            ),
        ];
        let picks = [1, 1, 1];
        let changes = changes(&items, &picks, &|_| false);
        assert_eq!(changes.len(), 3);
        assert_eq!(changes[0].verdict, Verdict::Win);
        assert_eq!(changes[0].tags, vec![Tag::KatakanaHeavy]);
        assert_eq!(changes[1].verdict, Verdict::Loss);
        assert_eq!(changes[1].tags, vec![Tag::Digit]);
        assert_eq!(changes[2].verdict, Verdict::Neutral);
        assert_eq!(changes[2].tags, Vec::<Tag>::new());

        let t = tally(&items, &picks, &changes, true);
        assert_eq!((t.wins, t.losses, t.neutral), (1, 1, 1));
        assert_eq!(
            (
                t.digit.wins,
                t.digit.losses,
                t.digit.neutral,
                t.latin.wins,
                t.latin.losses,
                t.latin.neutral,
                t.katakana_heavy.wins,
                t.katakana_heavy.losses,
                t.katakana_heavy.neutral
            ),
            (0, 1, 0, 0, 0, 0, 1, 0, 0)
        );
        let line = render_tally("test", &t);
        assert!(line.contains("tags digit +0 -1 ~0"), "{line}");
        assert!(line.contains("katakana-heavy +1 -0 ~0"), "{line}");
    }

    #[test]
    fn gate_verdicts_collect_losses_per_tally_in_order() {
        let mut first = Tally::default();
        first.digit.losses = 1;
        first.latin.losses = 2;
        let mut second = Tally::default();
        second.digit.losses = 0;
        second.latin.losses = 3;
        let tallies: Vec<&Tally> = vec![&first, &second];

        let gate = [SwapGate {
            tag: Tag::Digit,
            max_losses: 0,
        }];
        let verdicts = gate_verdicts(&gate, &tallies);
        assert_eq!(verdicts.len(), 1);
        assert_eq!(verdicts[0].tag, Tag::Digit);
        assert_eq!(verdicts[0].losses, vec![1, 0]);
        assert!(!verdicts[0].passed);

        let gate = [SwapGate {
            tag: Tag::Digit,
            max_losses: 1,
        }];
        let verdicts = gate_verdicts(&gate, &tallies);
        assert_eq!(verdicts[0].losses, vec![1, 0]);
        assert!(verdicts[0].passed);

        let gate = [SwapGate {
            tag: Tag::Latin,
            max_losses: 2,
        }];
        let verdicts = gate_verdicts(&gate, &tallies);
        assert_eq!(verdicts[0].losses, vec![2, 3]);
        assert!(!verdicts[0].passed);
    }

    #[test]
    fn swap_gate_reads_the_baseline_declaration() {
        let without = serde_json::json!({"report": "reports/example.json"});
        assert_eq!(swap_gate(&without).unwrap(), None);

        let with = serde_json::json!({
            "swap_gate": [
                {"category": "latin", "max_losses": 0},
                {"category": "digit", "max_losses": 2},
                {"category": "katakana_heavy", "max_losses": 0}
            ]
        });
        assert_eq!(
            swap_gate(&with).unwrap(),
            Some(vec![
                SwapGate {
                    tag: Tag::Latin,
                    max_losses: 0
                },
                SwapGate {
                    tag: Tag::Digit,
                    max_losses: 2
                },
                SwapGate {
                    tag: Tag::KatakanaHeavy,
                    max_losses: 0
                },
            ])
        );

        let unknown = serde_json::json!({
            "swap_gate": [{"category": "kanji", "max_losses": 0}]
        });
        assert!(swap_gate(&unknown).is_err());
    }

    #[test]
    fn kana_for_kanji_in_the_same_word_is_a_spelling() {
        let pairs = [
            (
                vec![
                    seg("お", "お", 7),
                    seg("ねがい", "ねがい", 1),
                    seg("します", "します", 2),
                ],
                vec![
                    seg("お", "お", 7),
                    seg("願い", "ねがい", 1),
                    seg("します", "します", 2),
                ],
            ),
            (
                vec![seg("子ども", "こども", 1)],
                vec![seg("子供", "こども", 1)],
            ),
            (
                vec![seg("見積もり", "みつもり", 1)],
                vec![seg("見積", "みつもり", 1)],
            ),
            (vec![seg("為", "ため", 8)], vec![seg("ため", "ため", 8)]),
        ];
        for (a, b) in pairs {
            let (a, b) = (cand(a), cand(b));
            assert_eq!(kind(&a, &b), Kind::Spelling, "{} {}", a.surface, b.surface);
        }
    }
}
