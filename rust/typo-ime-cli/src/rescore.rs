//! Commit-time rescoring: the conversions of the reading a commit inserts, reranked by a language
//! model. The reading stays the decoder's, so a typo the decoder corrected stays corrected and
//! only the surface can change. docs/experiments.md (Commit-time rescoring) has the results.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use serde::Serialize;
use sha2::{Digest, Sha256};
use typo_ime::{Candidate, DecodeResult, Decoder, DecoderParams, keystrokes};

use crate::data::{CaseKind, Cases, Result, Sample};

/// Candidates read back per decode: the decoder reads back at most 24 paths.
pub const POOL_LIMIT: usize = 24;

/// A conversion of the committed reading.
#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    pub surface: String,
    /// Surfaces of its dictionary words.
    pub words: Vec<String>,
    /// Cost against the committed candidate, in the decoder's units.
    pub delta: i64,
    /// Position in the decoder's candidates; None when only the decode of the reading itself
    /// found it.
    pub rank: Option<usize>,
}

/// One committed decode and the conversions a rescorer may pick from; `pool[0]` is what the
/// decoder commits.
#[derive(Clone, Debug, Serialize)]
pub struct Input {
    pub id: String,
    pub sentence: String,
    /// clean or typo for synthetic samples, the case kind for hand-written cases.
    pub group: String,
    pub gold_reading: Option<String>,
    pub gold_surface: Option<String>,
    pub reading: String,
    pub pool: Vec<Entry>,
}

impl Input {
    pub fn reading_ok(&self) -> bool {
        self.gold_reading.as_deref() == Some(self.reading.as_str())
    }
}

/// A decoder over the same lexicon that only converts the keys as typed, for the pool's other
/// conversions of the committed reading.
pub fn exact_decoder(decoder: &Decoder) -> Decoder {
    decoder.with_params(DecoderParams {
        max_word_edits: 0,
        ..decoder.params().clone()
    })
}

fn entry(c: &Candidate, anchor: i64, rank: Option<usize>) -> Entry {
    Entry {
        surface: c.surface.clone(),
        words: c.segments.iter().map(|s| s.surface.clone()).collect(),
        delta: c.cost - anchor,
        rank,
    }
}

/// The candidates sharing the first one's reading, then the other conversions an exact decode of
/// that reading's romaji finds.
pub fn pool(exact: &Decoder, result: &DecodeResult) -> Option<(String, Vec<Entry>)> {
    let top = result.candidates.first()?;
    let mut pool: Vec<Entry> = result
        .candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| c.reading == top.reading)
        .map(|(i, c)| entry(c, top.cost, Some(i)))
        .collect();
    if let Ok(again) = exact.decode(&keystrokes(&top.romaji), true, POOL_LIMIT) {
        let same: Vec<&Candidate> = again
            .candidates
            .iter()
            .filter(|c| c.reading == top.reading)
            .collect();
        let anchor = same
            .iter()
            .find(|c| c.surface == top.surface)
            .or_else(|| same.iter().min_by_key(|c| c.cost))
            .map(|c| c.cost);
        if let Some(anchor) = anchor {
            for c in same {
                if pool.iter().all(|e| e.surface != c.surface) {
                    pool.push(entry(c, anchor, None));
                }
            }
        }
    }
    Some((top.reading.clone(), pool))
}

pub fn inputs(decoder: &Decoder, samples: &[Sample], cases: &Cases) -> Result<Vec<Input>> {
    let exact = exact_decoder(decoder);
    let mut out = Vec::new();
    for s in samples {
        let result = decoder
            .decode(&s.keys, true, POOL_LIMIT)
            .map_err(|e| format!("{}: {e:?}", s.id))?;
        if let Some((reading, pool)) = pool(&exact, &result) {
            out.push(Input {
                id: s.id.clone(),
                sentence: s.sentence.clone(),
                group: s.kind.clone(),
                gold_reading: Some(s.reading.clone()),
                gold_surface: Some(s.surface.clone()),
                reading,
                pool,
            });
        }
    }
    for (kind, list) in cases {
        match kind {
            CaseKind::MustFix | CaseKind::MustNotChange | CaseKind::Ambiguous => {}
            // None of these names a conversion to grade.
            CaseKind::Incomplete
            | CaseKind::English
            | CaseKind::EnglishTypo
            | CaseKind::Both
            | CaseKind::Deliberate => {
                continue;
            }
        }
        for case in list {
            let result = decoder
                .decode(&case.keystrokes(), case.final_, POOL_LIMIT)
                .map_err(|e| format!("{}: {e:?}", case.id))?;
            if let Some((reading, pool)) = pool(&exact, &result) {
                out.push(Input {
                    id: case.id.clone(),
                    sentence: case.id.clone(),
                    group: kind.name().to_owned(),
                    gold_reading: case.str("reading").map(str::to_owned),
                    gold_surface: case.str("surface").map(str::to_owned),
                    reading,
                    pool,
                });
            }
        }
    }
    Ok(out)
}

pub fn katakana(hiragana: &str) -> String {
    hiragana
        .chars()
        .map(|c| match c {
            'ぁ'..='ゖ' => char::from_u32(c as u32 + 0x60).unwrap_or(c),
            _ => c,
        })
        .collect()
}

/// A language model that scores the conversions of one reading.
pub trait Scorer {
    fn name(&self) -> String;
    /// Natural-log probability of each entry's surface as a conversion of `reading`.
    fn score(&mut self, reading: &str, pool: &[Entry]) -> Result<Vec<f64>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Char,
    /// Space-separated tokens in the corpus, the dictionary words of a candidate.
    Word,
}

const BOS: u32 = 0;
const EOS: u32 = 1;
const UNK: u32 = 2;

/// Interpolated Kneser-Ney over characters or words, counted in memory from a corpus with one
/// sentence per line.
pub struct NGram {
    name: String,
    unit: Unit,
    order: usize,
    ids: HashMap<String, u32>,
    /// Per order n (index n - 1): raw counts at the top order, continuation counts below, except
    /// for n-grams that open a sentence, which have no left neighbor and keep raw counts.
    counts: Vec<HashMap<Vec<u32>, u32>>,
    /// Per order n >= 2: for each context, the sum and the number of distinct followers.
    contexts: Vec<HashMap<Vec<u32>, (u32, u32)>>,
    unigram_total: u32,
    unigram_types: u32,
    discounts: Vec<f64>,
    pub sentences: usize,
    pub excluded: usize,
}

impl NGram {
    /// `exclude` holds sentences the model must not have seen, compared without final
    /// punctuation and spaces; with `within`, a corpus sentence that holds one goes too. N-grams
    /// of two tokens or more counted fewer than `min` times are dropped, and what they held goes
    /// to the shorter contexts.
    pub fn build(
        name: &str,
        corpus: &Path,
        unit: Unit,
        order: usize,
        min: u32,
        exclude: &HashSet<String>,
        within: bool,
    ) -> Result<NGram> {
        let text =
            std::fs::read_to_string(corpus).map_err(|e| format!("{}: {e}", corpus.display()))?;
        let mut ids: HashMap<String, u32> = HashMap::new();
        let mut sentences: Vec<Vec<u32>> = Vec::new();
        let mut excluded = 0;
        for line in text.lines() {
            let line = typo_ime::ngram::trim_sentence(line);
            if line.is_empty() {
                continue;
            }
            if crate::corpus::excluded(line, exclude, within) {
                excluded += 1;
                continue;
            }
            let tokens: Vec<String> = match unit {
                Unit::Char => line.chars().map(String::from).collect(),
                Unit::Word => line
                    .split(' ')
                    .filter(|t| !t.is_empty())
                    .map(str::to_owned)
                    .collect(),
            };
            let mut sentence = vec![BOS];
            for t in tokens {
                let next = ids.len() as u32 + 3;
                sentence.push(*ids.entry(t).or_insert(next));
            }
            sentence.push(EOS);
            sentences.push(sentence);
        }
        let mut raw: HashMap<Vec<u32>, u32> = HashMap::new();
        for s in &sentences {
            for end in 1..s.len() {
                for n in 1..=order.min(end + 1) {
                    *raw.entry(s[end + 1 - n..=end].to_vec()).or_default() += 1;
                }
            }
        }
        // Below the top order an n-gram counts the distinct tokens seen before it. One that opens
        // a sentence has none and keeps its raw count.
        let mut counts: Vec<HashMap<Vec<u32>, u32>> = vec![HashMap::new(); order];
        for (gram, &c) in &raw {
            let n = gram.len();
            if n == order || gram[0] == BOS {
                *counts[n - 1].entry(gram.clone()).or_default() += c;
            }
            if n >= 2 {
                *counts[n - 2].entry(gram[1..].to_vec()).or_default() += 1;
            }
        }
        for table in counts.iter_mut().skip(1) {
            table.retain(|_, c| *c >= min);
        }
        let mut contexts: Vec<HashMap<Vec<u32>, (u32, u32)>> = vec![HashMap::new(); order];
        for n in 2..=order {
            for (gram, &c) in &counts[n - 1] {
                let e = contexts[n - 1].entry(gram[..n - 1].to_vec()).or_default();
                e.0 += c;
                e.1 += 1;
            }
        }
        let unigram_total = counts[0].values().sum();
        let unigram_types = counts[0].len() as u32;
        let discounts = counts
            .iter()
            .map(|table| {
                let n1 = table.values().filter(|&&c| c == 1).count() as f64;
                let n2 = table.values().filter(|&&c| c == 2).count() as f64;
                if n1 + n2 > 0.0 {
                    (n1 / (n1 + 2.0 * n2)).clamp(0.1, 0.95)
                } else {
                    0.75
                }
            })
            .collect();
        Ok(NGram {
            name: name.to_owned(),
            unit,
            order,
            ids,
            counts,
            contexts,
            unigram_total,
            unigram_types,
            discounts,
            sentences: sentences.len(),
            excluded,
        })
    }

    pub fn entries(&self) -> usize {
        self.counts.iter().map(HashMap::len).sum()
    }

    /// Bytes of an FST holding every n-gram and its count, the form a keyboard could map as it
    /// maps the lexicon.
    pub fn table_bytes(&self) -> Result<usize> {
        let mut names: Vec<String> = vec![String::new(); self.ids.len() + 3];
        names[BOS as usize] = "\u{2}".into();
        names[EOS as usize] = "\u{3}".into();
        for (t, &id) in &self.ids {
            names[id as usize] = t.clone();
        }
        let sep = if self.unit == Unit::Word { "\u{1}" } else { "" };
        let mut keys: Vec<(String, u64)> = self
            .counts
            .iter()
            .flat_map(|table| table.iter())
            .map(|(gram, &c)| {
                let key: Vec<&str> = gram.iter().map(|&t| names[t as usize].as_str()).collect();
                (key.join(sep), u64::from(c))
            })
            .collect();
        keys.sort();
        keys.dedup_by(|a, b| a.0 == b.0);
        let mut builder = fst::MapBuilder::memory();
        for (k, v) in keys {
            builder.insert(k, v)?;
        }
        Ok(builder.into_inner()?.len())
    }

    fn vocab(&self) -> f64 {
        self.ids.len() as f64 + 2.0
    }

    fn prob(&self, history: &[u32], w: u32) -> f64 {
        if history.is_empty() {
            let d = self.discounts[0];
            let uniform = 1.0 / self.vocab();
            let c = self.counts[0].get(&vec![w]).copied().unwrap_or(0) as f64;
            let total = self.unigram_total as f64;
            return ((c - d).max(0.0) + d * self.unigram_types as f64 * uniform) / total;
        }
        let lower = self.prob(&history[1..], w);
        let n = history.len() + 1;
        let Some(&(total, types)) = self.contexts[n - 1].get(history) else {
            return lower;
        };
        let mut gram = history.to_vec();
        gram.push(w);
        let c = self.counts[n - 1].get(&gram).copied().unwrap_or(0) as f64;
        let d = self.discounts[n - 1];
        ((c - d).max(0.0) + d * types as f64 * lower) / total as f64
    }

    pub fn logprob(&self, tokens: &[String]) -> f64 {
        let mut s = vec![BOS];
        s.extend(
            tokens
                .iter()
                .map(|t| self.ids.get(t).copied().unwrap_or(UNK)),
        );
        s.push(EOS);
        (1..s.len())
            .map(|end| {
                let start = end.saturating_sub(self.order - 1);
                self.prob(&s[start..end], s[end]).ln()
            })
            .sum()
    }
}

impl Scorer for NGram {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn score(&mut self, _reading: &str, pool: &[Entry]) -> Result<Vec<f64>> {
        Ok(pool
            .iter()
            .map(|e| {
                let tokens: Vec<String> = match self.unit {
                    Unit::Char => e.surface.chars().map(String::from).collect(),
                    Unit::Word => e.words.clone(),
                };
                self.logprob(&tokens)
            })
            .collect())
    }
}

/// Which entries a rescorer may pick: the decoder's first `k` candidates, or the whole pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Reach {
    List(usize),
    Pool,
}

impl Reach {
    fn admits(self, e: &Entry) -> bool {
        match self {
            Reach::List(k) => e.rank.is_some_and(|r| r < k),
            Reach::Pool => true,
        }
    }

    pub fn label(self) -> String {
        match self {
            Reach::List(k) => format!("top{k}"),
            Reach::Pool => "pool".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Rule {
    pub reach: Reach,
    /// Weight of the decoder's cost, in nats per `scale` cost units.
    pub lambda: f64,
    /// How many nats the best entry must beat the committed one by.
    pub tau: f64,
}

/// The entry the rule commits.
pub fn choose(rule: Rule, pool: &[Entry], lm: &[f64], scale: f64) -> usize {
    let score = |i: usize| lm[i] - rule.lambda * pool[i].delta as f64 / scale;
    let best = (0..pool.len())
        .filter(|&i| rule.reach.admits(&pool[i]))
        .max_by(|&a, &b| score(a).total_cmp(&score(b)).then(b.cmp(&a)));
    match best {
        Some(b) if b != 0 && score(b) - score(0) > rule.tau => b,
        _ => 0,
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Tally {
    pub n: usize,
    pub reading_ok: usize,
    pub before: usize,
    pub after: usize,
    /// Wrong surface made right, right made wrong, wrong changed to another wrong.
    pub wins: usize,
    pub losses: usize,
    pub neutral: usize,
    pub changed: usize,
    /// The right surface is among the entries the rule may pick.
    pub reachable: usize,
    pub win_sentences: usize,
    pub loss_sentences: usize,
}

pub fn tally(rule: Rule, inputs: &[&Input], lm: &[&Vec<f64>], scale: f64) -> Tally {
    let mut t = Tally::default();
    let (mut ws, mut ls) = (BTreeSet::new(), BTreeSet::new());
    for (input, lm) in inputs.iter().zip(lm) {
        t.n += 1;
        let pick = choose(rule, &input.pool, lm, scale);
        if pick != 0 {
            t.changed += 1;
        }
        if input.reading_ok() {
            t.reading_ok += 1;
        }
        let Some(gold) = &input.gold_surface else {
            continue;
        };
        let before = &input.pool[0].surface == gold;
        let after = &input.pool[pick].surface == gold;
        t.before += usize::from(before);
        t.after += usize::from(after);
        if input
            .pool
            .iter()
            .any(|e| rule.reach.admits(e) && &e.surface == gold)
        {
            t.reachable += 1;
        }
        match (before, after, pick != 0) {
            (false, true, _) => {
                t.wins += 1;
                ws.insert(input.sentence.clone());
            }
            (true, false, _) => {
                t.losses += 1;
                ls.insert(input.sentence.clone());
            }
            (false, false, true) => t.neutral += 1,
            _ => {}
        }
    }
    t.win_sentences = ws.len();
    t.loss_sentences = ls.len();
    t
}

/// Two folds of the dev sentences by a hash of the id, so a rule chosen on one is scored on
/// the other.
pub fn fold(sentence: &str) -> usize {
    usize::from(Sha256::digest(format!("rescore-fold:{sentence}").as_bytes())[0] & 1)
}

pub const LAMBDAS: [f64; 6] = [0.0, 0.25, 0.5, 1.0, 2.0, 4.0];
pub const TAUS: [f64; 6] = [0.0, 1.0, 2.0, 3.0, 5.0, 8.0];

pub fn grid(reach: Reach) -> Vec<Rule> {
    let mut rules = Vec::new();
    for &lambda in &LAMBDAS {
        for &tau in &TAUS {
            rules.push(Rule { reach, lambda, tau });
        }
    }
    rules
}

/// Net wins on the synthetic samples of `inputs`; the rule a fold would choose maximizes it.
pub fn net(rule: Rule, inputs: &[&Input], lm: &[&Vec<f64>], scale: f64) -> i64 {
    let t = tally(rule, inputs, lm, scale);
    t.wins as i64 - t.losses as i64
}

impl Tally {
    fn add(&mut self, t: &Tally) {
        self.n += t.n;
        self.reading_ok += t.reading_ok;
        self.before += t.before;
        self.after += t.after;
        self.wins += t.wins;
        self.losses += t.losses;
        self.neutral += t.neutral;
        self.changed += t.changed;
        self.reachable += t.reachable;
        self.win_sentences += t.win_sentences;
        self.loss_sentences += t.loss_sentences;
    }
}

/// For each fold, the rule with the most net wins on the other fold's synthetic samples.
pub fn fold_rules(reach: Reach, inputs: &[&Input], lm: &[&Vec<f64>], scale: f64) -> [Rule; 2] {
    let pick = |f: usize| {
        let (train, train_lm): (Vec<&Input>, Vec<&Vec<f64>>) = inputs
            .iter()
            .zip(lm)
            .filter(|(i, _)| synthetic(i) && fold(&i.sentence) != f)
            .map(|(i, l)| (*i, *l))
            .unzip();
        grid(reach)
            .into_iter()
            .max_by_key(|&r| net(r, &train, &train_lm, scale))
            .expect("a grid")
    };
    [pick(0), pick(1)]
}

/// Each input scored with its fold's rule.
pub fn tally_folds(rules: &[Rule; 2], inputs: &[&Input], lm: &[&Vec<f64>], scale: f64) -> Tally {
    let mut total = Tally::default();
    for (f, &rule) in rules.iter().enumerate() {
        let (held, held_lm): (Vec<&Input>, Vec<&Vec<f64>>) = inputs
            .iter()
            .zip(lm)
            .filter(|(i, _)| fold(&i.sentence) == f)
            .map(|(i, l)| (*i, *l))
            .unzip();
        total.add(&tally(rule, &held, &held_lm, scale));
    }
    total
}

fn synthetic(input: &Input) -> bool {
    input.group == "clean" || input.group == "typo"
}

pub const GROUPS: [&str; 5] = ["clean", "typo", "must_fix", "must_not_change", "ambiguous"];
pub const REACHES: [Reach; 3] = [Reach::List(8), Reach::List(24), Reach::Pool];

fn percentile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    sorted[((sorted.len() - 1) as f64 * q).round() as usize]
}

/// Scores every pool with every scorer and tallies what each rule changes. Returns the printed
/// summary, the report and the per-input rows.
pub fn report(
    inputs: &[Input],
    scorers: &mut [Box<dyn Scorer>],
    scale: f64,
    show: bool,
) -> Result<(String, serde_json::Value, String)> {
    let mut text = String::new();
    let by_group = |g: &str| -> Vec<usize> {
        (0..inputs.len())
            .filter(|&i| inputs[i].group == g)
            .collect()
    };
    let _ = writeln!(
        text,
        "pools (the right surface reachable at each reach, no rescoring)"
    );
    let mut ceiling = serde_json::Map::new();
    for g in GROUPS {
        let idx = by_group(g);
        let subset: Vec<&Input> = idx.iter().map(|&i| &inputs[i]).collect();
        let flat: Vec<Vec<f64>> = subset.iter().map(|i| vec![0.0; i.pool.len()]).collect();
        let lm: Vec<&Vec<f64>> = flat.iter().collect();
        let mut row = serde_json::Map::new();
        let mut line = format!("  {g:<16} n={:<4}", subset.len());
        for reach in REACHES {
            let t = tally(
                Rule {
                    reach,
                    lambda: 0.0,
                    tau: f64::INFINITY,
                },
                &subset,
                &lm,
                scale,
            );
            if reach == Reach::List(8) {
                let _ = write!(
                    line,
                    " reading right {:<4} surface right {:<4}",
                    t.reading_ok, t.before
                );
                row.insert("reading_ok".into(), t.reading_ok.into());
                row.insert("surface_ok".into(), t.before.into());
            }
            let _ = write!(line, " reach {} {}", reach.label(), t.reachable);
            row.insert(format!("reachable_{}", reach.label()), t.reachable.into());
        }
        let sizes: f64 =
            subset.iter().map(|i| i.pool.len() as f64).sum::<f64>() / subset.len().max(1) as f64;
        let _ = writeln!(line, " mean pool {sizes:.1}");
        text.push_str(&line);
        row.insert("n".into(), subset.len().into());
        ceiling.insert(g.into(), row.into());
    }

    let mut scores: Vec<Vec<Vec<f64>>> = Vec::new();
    let mut results = serde_json::Map::new();
    for scorer in scorers.iter_mut() {
        let name = scorer.name();
        let mut per = Vec::with_capacity(inputs.len());
        let mut ms = Vec::with_capacity(inputs.len());
        for input in inputs {
            let t0 = std::time::Instant::now();
            per.push(scorer.score(&input.reading, &input.pool)?);
            ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        ms.sort_by(f64::total_cmp);
        let _ = writeln!(
            text,
            "\n{name}: {:.2} / {:.2} / {:.2} ms per pool (p50 / p95 / max)",
            percentile(&ms, 0.5),
            percentile(&ms, 0.95),
            ms.last().copied().unwrap_or(0.0)
        );
        let mut entry = serde_json::Map::new();
        entry.insert("ms_p50".into(), percentile(&ms, 0.5).into());
        entry.insert("ms_p95".into(), percentile(&ms, 0.95).into());
        for reach in REACHES {
            let all: Vec<&Input> = inputs.iter().collect();
            let all_lm: Vec<&Vec<f64>> = per.iter().collect();
            let rules = fold_rules(reach, &all, &all_lm, scale);
            let argmax = Rule {
                reach,
                lambda: 0.0,
                tau: 0.0,
            };
            let synth: Vec<&Input> = all.iter().copied().filter(|i| synthetic(i)).collect();
            let synth_lm: Vec<&Vec<f64>> = all
                .iter()
                .zip(&all_lm)
                .filter(|(i, _)| synthetic(i))
                .map(|(_, l)| *l)
                .collect();
            let best = grid(reach)
                .into_iter()
                .max_by_key(|&r| net(r, &synth, &synth_lm, scale))
                .expect("a grid");
            let _ = writeln!(
                text,
                "  {}: folds chose lambda {} tau {} and lambda {} tau {}; all dev chooses lambda {} tau {}",
                reach.label(),
                rules[0].lambda,
                rules[0].tau,
                rules[1].lambda,
                rules[1].tau,
                best.lambda,
                best.tau
            );
            let mut r = serde_json::Map::new();
            r.insert("fold_rules".into(), serde_json::to_value(rules)?);
            r.insert("best_on_all_dev".into(), serde_json::to_value(best)?);
            for g in GROUPS {
                let idx = by_group(g);
                let subset: Vec<&Input> = idx.iter().map(|&i| &inputs[i]).collect();
                let lm: Vec<&Vec<f64>> = idx.iter().map(|&i| &per[i]).collect();
                let a = tally(argmax, &subset, &lm, scale);
                let c = if g == "clean" || g == "typo" {
                    tally_folds(&rules, &subset, &lm, scale)
                } else {
                    tally(best, &subset, &lm, scale)
                };
                let _ = writeln!(text, "    {}", render_tally(&format!("{g} argmax"), &a));
                let _ = writeln!(
                    text,
                    "    {}",
                    render_tally(&format!("{g} cross-validated"), &c)
                );
                r.insert(format!("{g}_argmax"), serde_json::to_value(&a)?);
                r.insert(format!("{g}_cv"), serde_json::to_value(&c)?);
            }
            let mut grid_rows = Vec::new();
            for rule in grid(reach) {
                let t = tally(rule, &synth, &synth_lm, scale);
                grid_rows.push(serde_json::json!({"lambda": rule.lambda, "tau": rule.tau, "wins": t.wins, "losses": t.losses, "neutral": t.neutral, "changed": t.changed}));
            }
            r.insert("grid".into(), grid_rows.into());
            entry.insert(reach.label(), r.into());
            if show && reach != Reach::List(24) {
                for (input, lm) in inputs.iter().zip(&per) {
                    let rule = if synthetic(input) {
                        rules[fold(&input.sentence)]
                    } else {
                        best
                    };
                    let pick = choose(rule, &input.pool, lm, scale);
                    if pick == 0 {
                        continue;
                    }
                    let gold = input.gold_surface.as_deref().unwrap_or("?");
                    let verdict = match (
                        input.pool[0].surface == gold,
                        input.pool[pick].surface == gold,
                    ) {
                        (false, true) => "win",
                        (true, false) => "loss",
                        _ => "neutral",
                    };
                    let _ = writeln!(
                        text,
                        "    change {} {} {} gold {gold}: {} -> {} ({:+.2} nats, delta {})",
                        reach.label(),
                        verdict,
                        input.id,
                        input.pool[0].surface,
                        input.pool[pick].surface,
                        lm[pick] - lm[0],
                        input.pool[pick].delta
                    );
                }
            }
        }
        results.insert(name, entry.into());
        scores.push(per);
    }

    let mut rows = String::new();
    for (k, input) in inputs.iter().enumerate() {
        let names: Vec<String> = scorers.iter().map(|s| s.name()).collect();
        let pool: Vec<serde_json::Value> = input
            .pool
            .iter()
            .enumerate()
            .map(|(j, e)| {
                let mut v = serde_json::to_value(e).unwrap_or_default();
                for (s, name) in names.iter().enumerate() {
                    v[name] = scores[s][k][j].into();
                }
                v
            })
            .collect();
        let row = serde_json::json!({
            "id": input.id, "group": input.group, "sentence": input.sentence,
            "gold_reading": input.gold_reading, "gold_surface": input.gold_surface,
            "reading": input.reading, "pool": pool,
        });
        rows.push_str(&serde_json::to_string(&row)?);
        rows.push('\n');
    }
    let report = serde_json::json!({"pools": ceiling, "scorers": results});
    Ok((text, report, rows))
}

pub fn render_tally(label: &str, t: &Tally) -> String {
    let mut s = String::new();
    let _ = write!(
        s,
        "{label:<34} n={:<4} right {:>4} -> {:<4} +{} -{} ~{} ({} / {} sentences) changed {} reachable {}",
        t.n,
        t.before,
        t.after,
        t.wins,
        t.losses,
        t.neutral,
        t.win_sentences,
        t.loss_sentences,
        t.changed,
        t.reachable
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn corpus(name: &str, text: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("rescore-{}-{name}.txt", std::process::id()));
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn kneser_ney_sums_to_one_after_every_history() {
        let text =
            "雨が降ってきた\n雨が降る\n雪が降ってきた\n今日は雨\n今日は晴れ\n雨が降ってきたね\n";
        let path = corpus("sum", text);
        for (order, min) in [(1, 1), (3, 1), (5, 1), (5, 2)] {
            let lm =
                NGram::build("t", &path, Unit::Char, order, min, &HashSet::new(), false).unwrap();
            let mut tokens: Vec<u32> = lm.ids.values().copied().collect();
            tokens.extend([EOS, UNK]);
            for history in [
                vec![BOS],
                vec![BOS, 3],
                vec![3, 4],
                vec![4, 5, 6, 7],
                vec![UNK, UNK],
            ] {
                let start = history.len().saturating_sub(order - 1);
                let history = &history[start..];
                let sum: f64 = tokens.iter().map(|&w| lm.prob(history, w)).sum();
                assert!(
                    (sum - 1.0).abs() < 1e-9,
                    "order {order} min {min} {history:?}: {sum}"
                );
            }
        }
    }

    #[test]
    fn excluded_sentences_are_not_counted() {
        let path = corpus("exclude", "雨が降ってきた。\n雨が降ってきたね\n今日は雨\n");
        let exclude: HashSet<String> = ["雨が降ってきた".to_owned()].into();
        let equal = NGram::build("t", &path, Unit::Char, 3, 1, &exclude, false).unwrap();
        let within = NGram::build("t", &path, Unit::Char, 3, 1, &exclude, true).unwrap();
        assert_eq!((equal.sentences, equal.excluded), (2, 1));
        assert_eq!((within.sentences, within.excluded), (1, 2));
    }

    fn entry(surface: &str, delta: i64, rank: Option<usize>) -> Entry {
        Entry {
            surface: surface.into(),
            words: vec![surface.into()],
            delta,
            rank,
        }
    }

    #[test]
    fn a_rule_switches_only_past_its_margin_and_reach() {
        let pool = [
            entry("提示", 0, Some(0)),
            entry("定時", 700, Some(4)),
            entry("低次", 0, None),
        ];
        let rule = |reach, lambda, tau| Rule { reach, lambda, tau };
        let lm = [-10.0, -7.0, -6.0];
        assert_eq!(choose(rule(Reach::List(8), 0.0, 0.0), &pool, &lm, 700.0), 1);
        assert_eq!(choose(rule(Reach::Pool, 0.0, 0.0), &pool, &lm, 700.0), 2);
        // A gain of 3 nats, less 1 for the cost at lambda 1.
        assert_eq!(choose(rule(Reach::List(8), 1.0, 1.9), &pool, &lm, 700.0), 1);
        assert_eq!(choose(rule(Reach::List(8), 1.0, 2.0), &pool, &lm, 700.0), 0);
        assert_eq!(choose(rule(Reach::List(4), 0.0, 0.0), &pool, &lm, 700.0), 0);
    }
}
