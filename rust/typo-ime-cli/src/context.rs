//! The split-sentence evaluation of left context. A dev sentence is cut at a word boundary of its
//! gold conversion, the part before the cut is taken as committed, and the keys after it are
//! decoded twice: as the start of a sentence, and after the committed word's part of speech.
//! The gold conversion is the clean keys' candidate that spells the corpus surface, else the one
//! with its reading that keeps to that surface longest.
//!
//! The committed word goes in two ways. `rid` is the id the prefix's own conversion gave its last
//! word: the clean prefix decoded on its own, and of its candidates the one spelling the corpus
//! surface (else the one ending in the gold word, else its reading). `word` is every id the
//! dictionary has for the gold word before the cut (`Decoder::left_ids`).

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Instant;

use serde::Serialize;
use typo_ime::romaji::default_table;
use typo_ime::{Candidate, DecodeResult, Decoder, Keystroke, keystrokes};

use crate::data::{Edit, Result, Sample};
use crate::eval::{LIMIT, Latency, Ordered, TOP_K, latency_of};
use crate::py;

/// Candidates searched for the gold conversion of a sentence or a prefix.
const GOLD_LIMIT: usize = 32;
/// The ways the committed word is passed, as `Split::lefts` holds them.
pub const VARIANTS: [&str; 2] = ["rid", "word"];

pub struct Split<'a> {
    pub sample: &'a Sample,
    /// Kana of the reading committed before the cut.
    pub cut: usize,
    pub keys: Vec<Keystroke>,
    pub typed: String,
    pub reading: String,
    /// The corpus surface after the cut, when the gold conversion spells the whole surface.
    pub surface: Option<String>,
    /// The keys after the cut are typed as intended, whatever happened before it.
    pub clean: bool,
    /// The committed word's right part-of-speech ids, by VARIANTS.
    pub lefts: [Vec<u16>; 2],
    /// The first word after the cut is a particle, an auxiliary, a suffix or a dependent word.
    pub function_word: bool,
}

#[derive(Default, Serialize)]
pub struct Skipped {
    /// Sentences whose clean keys have no candidate with the corpus reading.
    pub no_gold: usize,
    /// Cuts the romaji cannot make: no unit ends there, or a side does not compose on its own.
    pub composition: usize,
    /// Cuts with an error across them or an inserted key next to them.
    pub error_at_cut: usize,
    /// Cuts whose clean prefix has no candidate with its reading.
    pub no_prefix: usize,
}

struct Gold {
    /// Reading, surface and left id of each word.
    words: Vec<(String, String, u16)>,
    surface_known: bool,
}

fn gold(decoder: &Decoder, intended: &str, sample: &Sample) -> Result<Option<Gold>> {
    let result = decoder
        .decode(&keystrokes(intended), true, GOLD_LIMIT)
        .map_err(|e| format!("{}: {e:?}", sample.id))?;
    // Without the corpus surface, the candidate that keeps to it longest, so the words before
    // most cuts are the ones a user would commit (電話に, not the 電話2 that ranks first).
    let shared = |c: &&Candidate| {
        c.surface
            .chars()
            .zip(sample.surface.chars())
            .take_while(|(a, b)| a == b)
            .count()
    };
    let all = result.candidates.iter().chain(&result.baseline);
    let mut with_reading: Vec<&Candidate> = all.filter(|c| c.reading == sample.reading).collect();
    with_reading.reverse();
    let Some(best) = with_reading.into_iter().max_by_key(shared) else {
        return Ok(None);
    };
    Ok(Some(Gold {
        words: best
            .segments
            .iter()
            .map(|s| (s.reading.clone(), s.surface.clone(), s.lid))
            .collect(),
        surface_known: best.surface == sample.surface,
    }))
}

/// The candidate with this surface if there is one, else the first with this reading.
fn pick<'r>(
    result: &'r DecodeResult,
    reading: &str,
    surface: Option<&str>,
) -> Option<&'r Candidate> {
    let all = || result.candidates.iter().chain(&result.baseline);
    surface
        .and_then(|surface| all().find(|c| c.surface == surface && c.reading == reading))
        .or_else(|| all().find(|c| c.reading == reading))
}

/// The id the prefix's own conversion gives the word before the cut.
fn prefix_rid(
    decoder: &Decoder,
    romaji: &str,
    reading: &str,
    surface: Option<&str>,
    last: (&str, &str),
) -> Option<u16> {
    let result = decoder.decode(&keystrokes(romaji), true, GOLD_LIMIT).ok()?;
    let ends_in_last = |c: &&Candidate| {
        c.reading == reading
            && c.segments
                .last()
                .is_some_and(|s| (s.reading.as_str(), s.surface.as_str()) == last)
    };
    let all = || result.candidates.iter().chain(&result.baseline);
    let chosen = surface
        .and_then(|surface| all().find(|c| c.surface == surface && c.reading == reading))
        .or_else(|| all().find(ends_in_last))
        .or_else(|| pick(&result, reading, None))?;
    chosen.segments.last().map(|s| s.rid)
}

fn composes(romaji: &str, reading: &str) -> bool {
    default_table().compose(romaji, true).display() == reading
}

/// The key the intended romaji's position `cut` became, unless an error spans it or an inserted
/// key sits next to it, where it is unclear which side the key belongs to.
fn key_cut(edits: &[Edit], cut: usize) -> Option<usize> {
    let mut at = cut as isize;
    for e in edits {
        let end = e.pos + e.intended.len();
        let inserted = e.typed.len() > e.intended.len();
        if (e.pos < cut && cut < end) || (inserted && (end == cut || e.pos == cut)) {
            return None;
        }
        if end <= cut {
            at += e.typed.len() as isize - e.intended.len() as isize;
        }
    }
    Some(at as usize)
}

fn function_word(pos: &str) -> bool {
    pos.starts_with("助詞")
        || pos.starts_with("助動詞")
        || pos.contains("非自立")
        || pos.contains("接尾")
}

/// Part-of-speech names by id from Mozc's id.def.
pub fn pos_names(path: &Path) -> Result<HashMap<u16, String>> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut names = HashMap::new();
    for line in text.lines() {
        if let Some((id, name)) = line.split_once(' ') {
            names.insert(id.parse()?, name.to_owned());
        }
    }
    Ok(names)
}

/// Every cut of every sample at a word boundary of its sentence's gold conversion.
pub fn splits<'a>(
    decoder: &Decoder,
    samples: &'a [Sample],
    pos: &HashMap<u16, String>,
) -> Result<(Vec<Split<'a>>, Skipped)> {
    let mut skipped = Skipped::default();
    let mut golds: HashMap<&str, Option<Gold>> = HashMap::new();
    let mut rids: HashMap<(String, usize), Option<u16>> = HashMap::new();
    let mut splits = Vec::new();
    for sample in samples {
        if !golds.contains_key(sample.sentence.as_str()) {
            let found = gold(decoder, &sample.intended, sample)?;
            skipped.no_gold += usize::from(found.is_none());
            golds.insert(&sample.sentence, found);
        }
        let Some(gold) = &golds[sample.sentence.as_str()] else {
            continue;
        };
        let reading: Vec<char> = sample.reading.chars().collect();
        let composition = default_table().compose(&sample.intended, true);
        let mut kana = 0;
        for i in 1..gold.words.len() {
            kana += gold.words[i - 1].0.chars().count();
            let mut made = 0;
            let Some(romaji_cut) = composition.chunks.iter().find_map(|c| {
                made += c.text.chars().count();
                (made == kana).then_some(c.end)
            }) else {
                skipped.composition += 1;
                continue;
            };
            let (before, after): (String, String) = (
                reading[..kana].iter().collect(),
                reading[kana..].iter().collect(),
            );
            let (intended_before, intended_after) = sample.intended.split_at(romaji_cut);
            if !composes(intended_before, &before) || !composes(intended_after, &after) {
                skipped.composition += 1;
                continue;
            }
            let Some(at) = key_cut(&sample.edits, romaji_cut) else {
                skipped.error_at_cut += 1;
                continue;
            };
            let committed: String = gold.words[..i].iter().map(|w| w.1.as_str()).collect();
            let last = &gold.words[i - 1];
            let rid = *rids
                .entry((intended_before.to_owned(), kana))
                .or_insert_with(|| {
                    let surface = gold.surface_known.then_some(committed.as_str());
                    prefix_rid(
                        decoder,
                        intended_before,
                        &before,
                        surface,
                        (&last.0, &last.1),
                    )
                });
            let Some(rid) = rid else {
                skipped.no_prefix += 1;
                continue;
            };
            let typed = &sample.typed[at..];
            splits.push(Split {
                sample,
                cut: kana,
                keys: sample.keys[at..].to_vec(),
                typed: typed.to_owned(),
                reading: after,
                surface: gold
                    .surface_known
                    .then(|| gold.words[i..].iter().map(|w| w.1.as_str()).collect()),
                clean: typed == intended_after,
                lefts: [vec![rid], decoder.left_ids(&last.0, &last.1)],
                function_word: pos.get(&gold.words[i].2).is_some_and(|p| function_word(p)),
            });
        }
    }
    Ok((splits, skipped))
}

/// What one decode of the keys after a cut gave, judged against what follows the cut.
#[derive(Clone, Serialize)]
pub struct Judged {
    pub reading: String,
    pub surface: String,
    pub top1: bool,
    pub top3: bool,
    pub ranked_top1: bool,
    pub surface_top1: Option<bool>,
    pub auto_apply: bool,
    #[serde(skip)]
    pub ms: f64,
}

fn judge(split: &Split, result: &DecodeResult, ms: f64) -> Judged {
    let empty = String::new();
    let top = result.candidates.first();
    let ranked = result.candidates.iter().min_by_key(|c| c.cost);
    Judged {
        reading: top.map_or(&empty, |c| &c.reading).clone(),
        surface: top.map_or(&empty, |c| &c.surface).clone(),
        top1: top.is_some_and(|c| c.reading == split.reading),
        top3: result
            .candidates
            .iter()
            .take(TOP_K)
            .any(|c| c.reading == split.reading),
        ranked_top1: ranked.is_some_and(|c| c.reading == split.reading),
        surface_top1: split
            .surface
            .as_ref()
            .map(|s| top.is_some_and(|c| c.surface == *s)),
        auto_apply: result.auto_apply,
        ms,
    }
}

/// The whole sentence decoded at once, judged on how it ends: the reference the cut gives up.
fn judge_whole(split: &Split, result: &DecodeResult) -> Judged {
    let empty = String::new();
    let top = result.candidates.first();
    let ends = |c: &Candidate| c.reading.ends_with(&split.reading);
    Judged {
        reading: top.map_or(&empty, |c| &c.reading).clone(),
        surface: top.map_or(&empty, |c| &c.surface).clone(),
        top1: top.is_some_and(ends),
        top3: result.candidates.iter().take(TOP_K).any(ends),
        ranked_top1: result
            .candidates
            .iter()
            .min_by_key(|c| c.cost)
            .is_some_and(ends),
        surface_top1: split
            .surface
            .as_ref()
            .map(|s| top.is_some_and(|c| c.surface.ends_with(s.as_str()))),
        auto_apply: result.auto_apply,
        ms: 0.0,
    }
}

pub struct Outcome<'a> {
    pub split: Split<'a>,
    pub start: Judged,
    /// By VARIANTS.
    pub after: [Judged; 2],
    pub whole: Judged,
}

/// Decodes every split from the start of a sentence (`start`, left context off) and after its
/// committed word (`after`, each variant), one decode at a time so each one's time is its own.
pub fn run<'a>(
    start: &Decoder,
    after: &Decoder,
    splits: Vec<Split<'a>>,
    mut progress: impl FnMut(usize, usize),
) -> Result<Vec<Outcome<'a>>> {
    let total = splits.len();
    let mut wholes: HashMap<&str, DecodeResult> = HashMap::new();
    let mut outcomes = Vec::with_capacity(total);
    for (i, split) in splits.into_iter().enumerate() {
        let sample = split.sample;
        let timed = |decoder: &Decoder, left: &[u16]| -> Result<Judged> {
            let began = Instant::now();
            let result = decoder
                .decode_after(left, &split.keys, true, LIMIT)
                .map_err(|e| format!("{}: {e:?}", sample.id))?;
            Ok(judge(
                &split,
                &result,
                began.elapsed().as_secs_f64() * 1000.0,
            ))
        };
        let from_start = timed(start, &split.lefts[0])?;
        let from_left = [
            timed(after, &split.lefts[0])?,
            timed(after, &split.lefts[1])?,
        ];
        if !wholes.contains_key(sample.id.as_str()) {
            let result = start
                .decode(&sample.keys, true, LIMIT)
                .map_err(|e| format!("{}: {e:?}", sample.id))?;
            wholes.insert(&sample.id, result);
        }
        let whole = judge_whole(&split, &wholes[sample.id.as_str()]);
        outcomes.push(Outcome {
            split,
            start: from_start,
            after: from_left,
            whole,
        });
        progress(i + 1, total);
    }
    Ok(outcomes)
}

fn rate(hits: usize, n: usize) -> Option<f64> {
    (n > 0).then(|| py::round(hits as f64 / n as f64, 4))
}

#[derive(Clone, Serialize)]
pub struct Metrics {
    pub typo_n: usize,
    pub typo_top1: Option<f64>,
    pub typo_top3: Option<f64>,
    pub typo_ranked_top1: Option<f64>,
    pub typo_surface_n: usize,
    pub typo_surface_top1: Option<f64>,
    pub auto_fired: usize,
    pub auto_precision: Option<f64>,
    pub clean_n: usize,
    pub false_corrections: usize,
    pub false_correction: Option<f64>,
    pub clean_surface_n: usize,
    pub clean_surface_top1: Option<f64>,
}

#[derive(Clone, Copy)]
enum Condition {
    Start,
    After(usize),
    Whole,
}

impl Outcome<'_> {
    fn judged(&self, condition: Condition) -> &Judged {
        match condition {
            Condition::Start => &self.start,
            Condition::After(variant) => &self.after[variant],
            Condition::Whole => &self.whole,
        }
    }
}

fn metrics(outcomes: &[&Outcome], condition: Condition) -> Metrics {
    let (mut typo, mut clean): (Vec<&Judged>, Vec<&Judged>) = (Vec::new(), Vec::new());
    for o in outcomes {
        if o.split.clean {
            // The whole sentence of a typo sample has its errors before the cut, where a
            // correction is right.
            if matches!(condition, Condition::Whole) && o.split.sample.kind != "clean" {
                continue;
            }
            clean.push(o.judged(condition));
        } else {
            typo.push(o.judged(condition));
        }
    }
    let count = |items: &[&Judged], f: fn(&Judged) -> bool| items.iter().filter(|j| f(j)).count();
    let surfaced = |items: &[&Judged]| -> (usize, usize) {
        let known: Vec<bool> = items.iter().filter_map(|j| j.surface_top1).collect();
        (known.len(), known.iter().filter(|&&hit| hit).count())
    };
    let fired: Vec<&Judged> = typo.iter().copied().filter(|j| j.auto_apply).collect();
    let (typo_surface_n, typo_surface_hits) = surfaced(&typo);
    let (clean_surface_n, clean_surface_hits) = surfaced(&clean);
    let false_corrections = count(&clean, |j| j.auto_apply);
    Metrics {
        typo_n: typo.len(),
        typo_top1: rate(count(&typo, |j| j.top1), typo.len()),
        typo_top3: rate(count(&typo, |j| j.top3), typo.len()),
        typo_ranked_top1: rate(count(&typo, |j| j.ranked_top1), typo.len()),
        typo_surface_n,
        typo_surface_top1: rate(typo_surface_hits, typo_surface_n),
        auto_fired: fired.len(),
        auto_precision: rate(count(&fired, |j| j.top1), fired.len()),
        clean_n: clean.len(),
        false_corrections,
        false_correction: rate(false_corrections, clean.len()),
        clean_surface_n,
        clean_surface_top1: rate(clean_surface_hits, clean_surface_n),
    }
}

/// Samples whose result one condition gets right and the other wrong, and their sentences.
#[derive(Clone, Serialize)]
pub struct Flips {
    pub fixed: usize,
    pub broken: usize,
    pub fixed_sentences: usize,
    pub broken_sentences: usize,
}

fn flips<'o>(
    outcomes: &'o [Outcome<'o>],
    variant: usize,
    keep: impl Fn(&Outcome) -> bool,
    right: impl Fn(&Judged) -> Option<bool>,
) -> Flips {
    let (mut fixed, mut broken) = (Vec::new(), Vec::new());
    for o in outcomes.iter().filter(|o| keep(o)) {
        match (right(&o.start), right(&o.after[variant])) {
            (Some(false), Some(true)) => fixed.push(o.split.sample.sentence.as_str()),
            (Some(true), Some(false)) => broken.push(o.split.sample.sentence.as_str()),
            _ => {}
        }
    }
    let sentences = |ids: &mut Vec<&str>| {
        ids.sort_unstable();
        ids.dedup();
        ids.len()
    };
    Flips {
        fixed: fixed.len(),
        broken: broken.len(),
        fixed_sentences: sentences(&mut fixed),
        broken_sentences: sentences(&mut broken),
    }
}

#[derive(Serialize)]
pub struct Summary {
    pub splits: usize,
    pub samples: usize,
    pub sentences: usize,
    pub clean_after_typos: usize,
    pub skipped: Skipped,
    /// start, each variant, whole.
    pub conditions: Ordered<Metrics>,
    /// From start to each variant.
    pub flips: Ordered<Ordered<Flips>>,
    pub by_first_word: Ordered<Ordered<Metrics>>,
    pub latency_ms: Ordered<Latency>,
}

fn unique<'a>(items: impl Iterator<Item = &'a str>) -> usize {
    let mut items: Vec<&str> = items.collect();
    items.sort_unstable();
    items.dedup();
    items.len()
}

pub fn summarize(outcomes: &[Outcome], skipped: Skipped) -> Summary {
    let typo = |o: &Outcome| !o.split.clean;
    let clean = |o: &Outcome| o.split.clean;
    let named = |part: &[&Outcome]| {
        let mut out = vec![("start".to_owned(), metrics(part, Condition::Start))];
        for (v, name) in VARIANTS.iter().enumerate() {
            out.push(((*name).to_owned(), metrics(part, Condition::After(v))));
        }
        out
    };
    let all: Vec<&Outcome> = outcomes.iter().collect();
    let mut conditions = named(&all);
    conditions.push(("whole".to_owned(), metrics(&all, Condition::Whole)));
    let by_word = |function: bool| {
        let part: Vec<&Outcome> = outcomes
            .iter()
            .filter(|o| o.split.function_word == function)
            .collect();
        Ordered(named(&part))
    };
    let mut latency = vec![(
        "start".to_owned(),
        latency_of(outcomes.iter().map(|o| o.start.ms).collect()),
    )];
    for (v, name) in VARIANTS.iter().enumerate() {
        latency.push((
            (*name).to_owned(),
            latency_of(outcomes.iter().map(|o| o.after[v].ms).collect()),
        ));
    }
    Summary {
        splits: outcomes.len(),
        samples: unique(outcomes.iter().map(|o| o.split.sample.id.as_str())),
        sentences: unique(outcomes.iter().map(|o| o.split.sample.sentence.as_str())),
        clean_after_typos: outcomes
            .iter()
            .filter(|o| o.split.clean && o.split.sample.kind != "clean")
            .count(),
        skipped,
        conditions: Ordered(conditions),
        flips: Ordered(
            VARIANTS
                .iter()
                .enumerate()
                .map(|(v, name)| {
                    let rows = vec![
                        (
                            "typo_top1".to_owned(),
                            flips(outcomes, v, typo, |j| Some(j.top1)),
                        ),
                        (
                            "typo_surface_top1".to_owned(),
                            flips(outcomes, v, typo, |j| j.surface_top1),
                        ),
                        (
                            "clean_surface_top1".to_owned(),
                            flips(outcomes, v, clean, |j| j.surface_top1),
                        ),
                        (
                            "clean_not_corrected".to_owned(),
                            flips(outcomes, v, clean, |j| Some(!j.auto_apply)),
                        ),
                    ];
                    ((*name).to_owned(), Ordered(rows))
                })
                .collect(),
        ),
        by_first_word: Ordered(vec![
            ("function".to_owned(), by_word(true)),
            ("content".to_owned(), by_word(false)),
        ]),
        latency_ms: Ordered(latency),
    }
}

fn opt(v: Option<f64>) -> String {
    v.map_or("-".to_owned(), |v| format!("{v:.3}"))
}

pub fn render(name: &str, s: &Summary) -> String {
    let mut out = format!(
        "context-eval {name}: {} cuts of {} samples in {} sentences ({} clean cuts of typo samples)\n\
         skipped: {} sentences without a gold conversion, {} cuts the romaji cannot make, {} with an \
         error at the cut, {} without a prefix candidate\n\n",
        s.splits,
        s.samples,
        s.sentences,
        s.clean_after_typos,
        s.skipped.no_gold,
        s.skipped.composition,
        s.skipped.error_at_cut,
        s.skipped.no_prefix
    );
    let columns = &s.conditions.0;
    let row = |label: &str, f: &dyn Fn(&Metrics) -> String| {
        let mut line = format!("{label:<22}");
        for (_, m) in columns {
            line += &format!(" {:>11}", f(m));
        }
        line + "\n"
    };
    out += &format!("{:<22}", "");
    for (key, _) in columns {
        out += &format!(" {key:>11}");
    }
    out += "\n";
    out += &row("typo top1", &|m| {
        format!("{}/{}", opt(m.typo_top1), m.typo_n)
    });
    out += &row("typo top3", &|m| opt(m.typo_top3));
    out += &row("typo ranked_top1", &|m| opt(m.typo_ranked_top1));
    out += &row("typo surface_top1", &|m| {
        format!("{}/{}", opt(m.typo_surface_top1), m.typo_surface_n)
    });
    out += &row("auto fired", &|m| m.auto_fired.to_string());
    out += &row("auto precision", &|m| opt(m.auto_precision));
    out += &row("clean false_corr", &|m| {
        format!("{}/{}", m.false_corrections, m.clean_n)
    });
    out += &row("clean surface_top1", &|m| {
        format!("{}/{}", opt(m.clean_surface_top1), m.clean_surface_n)
    });
    for (variant, rows) in &s.flips.0 {
        out += &format!("\nstart -> {variant}, samples fixed / broken (sentences):\n");
        for (key, f) in &rows.0 {
            out += &format!(
                "  {key:<22} +{} / -{}  ({} / {})\n",
                f.fixed, f.broken, f.fixed_sentences, f.broken_sentences
            );
        }
    }
    out += "\nby the first word after the cut:\n";
    for (key, parts) in &s.by_first_word.0 {
        let pick = |f: &dyn Fn(&Metrics) -> String| {
            parts
                .0
                .iter()
                .map(|(_, m)| f(m))
                .collect::<Vec<_>>()
                .join(" -> ")
        };
        out += &format!(
            "  {key:<9} typo top1 {} (n={}), typo surface {}, clean surface {} (n={}), false_corr {}\n",
            pick(&|m| opt(m.typo_top1)),
            parts.0[0].1.typo_n,
            pick(&|m| opt(m.typo_surface_top1)),
            pick(&|m| opt(m.clean_surface_top1)),
            parts.0[0].1.clean_n,
            pick(&|m| m.false_corrections.to_string()),
        );
    }
    for (key, l) in &s.latency_ms.0 {
        out += &format!(
            "latency {key}: p50 {} / p95 {} ms\n",
            l.p50.map_or("-".into(), |v| v.to_string()),
            l.p95.map_or("-".into(), |v| v.to_string())
        );
    }
    out
}

#[derive(Serialize)]
struct RunRow<'a> {
    id: &'a str,
    cut: usize,
    clean: bool,
    function_word: bool,
    lefts: &'a [Vec<u16>; 2],
    typed: &'a str,
    reading: &'a str,
    surface: Option<&'a str>,
    start: &'a Judged,
    rid: &'a Judged,
    word: &'a Judged,
}

pub fn run_lines(outcomes: &[Outcome]) -> Result<String> {
    let mut out = String::new();
    for o in outcomes {
        let s = &o.split;
        out += &py::dumps(&RunRow {
            id: &s.sample.id,
            cut: s.cut,
            clean: s.clean,
            function_word: s.function_word,
            lefts: &s.lefts,
            typed: &s.typed,
            reading: &s.reading,
            surface: s.surface.as_deref(),
            start: &o.start,
            rid: &o.after[0],
            word: &o.after[1],
        })?;
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(kind: &str, pos: usize, intended: &str, typed: &str) -> Edit {
        Edit {
            kind: kind.into(),
            pos,
            intended: intended.into(),
            typed: typed.into(),
        }
    }

    #[test]
    fn errors_move_the_cut_or_rule_it_out() {
        // "kakuninnshite" cut after "kakuninn" (8).
        assert_eq!(key_cut(&[], 8), Some(8));
        assert_eq!(key_cut(&[edit("omission", 2, "k", "")], 8), Some(7));
        assert_eq!(key_cut(&[edit("substitution", 9, "h", "j")], 8), Some(8));
        assert_eq!(key_cut(&[edit("transposition", 7, "ns", "sn")], 8), None);
        assert_eq!(key_cut(&[edit("insertion", 8, "s", "as")], 8), None);
        assert_eq!(key_cut(&[edit("insertion", 7, "n", "nm")], 8), None);
        assert_eq!(key_cut(&[edit("insertion", 3, "u", "yu")], 8), Some(9));
    }
}
