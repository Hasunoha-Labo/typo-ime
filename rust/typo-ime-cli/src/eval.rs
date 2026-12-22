//! The evaluation on the synthetic set and the hand-written cases, the parameter sweep and the
//! auto-apply operating curve. The report and run formats are those the Python tools wrote, so
//! reports/ stays comparable across the port.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::time::Instant;

use serde::Serialize as DeriveSerialize;
use serde::ser::{Serialize, SerializeMap, Serializer};
use serde_json::{Map, Value};
use typo_ime::{Candidate, DecodeResult, Decoder, DecoderParams};

use crate::data::{Case, CaseKind, Cases, ERROR_KINDS, Result, Sample};
use crate::py;

pub const LIMIT: usize = 8;
pub const TOP_K: usize = 3;
/// The limit of a decode that returns every candidate the decoder has.
pub const WHOLE: usize = usize::MAX;

/// Entries serialized as a JSON object in this order.
#[derive(Clone, Debug)]
pub struct Ordered<T>(pub Vec<(String, T)>);

impl<T: Serialize> Serialize for Ordered<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

impl<T> Ordered<T> {
    pub fn get(&self, key: &str) -> Option<&T> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

pub struct Outcome<'a> {
    pub sample: &'a Sample,
    pub readings: Vec<String>,
    pub surfaces: Vec<String>,
    pub costs: Vec<i64>,
    pub corrected: Vec<bool>,
    pub baseline_reading: Option<String>,
    pub baseline_surface: Option<String>,
    pub auto_apply: bool,
    pub ms: f64,
    pub spellings: Option<Spellings>,
}

/// What the strip shows of the spellings that the decoder's whole list has for each reading the
/// strip shows a correction of.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spellings {
    /// Readings of corrections in the strip that the whole list spells more than one way, and no
    /// way as typed.
    pub readings: usize,
    /// Their spellings beyond one per reading, in the strip and in the whole list.
    pub shown: usize,
    pub produced: usize,
    /// One of those spellings is left out of the strip while a conversion as typed in it costs
    /// more. The baseline and English forms stand where they do by rule, so they are left aside.
    pub passed: bool,
    /// Wall time of the decode of the whole list.
    pub ms: f64,
}

impl Spellings {
    fn of(strip: &Outcome, list: &DecodeResult, ms: f64) -> Self {
        let in_strip = |surface: &str| strip.surfaces.iter().any(|s| s == surface);
        let english = |surface: &str| {
            list.candidates
                .iter()
                .any(|c| c.surface == surface && c.english)
        };
        let typed_max = (0..strip.surfaces.len())
            .filter(|&i| {
                !strip.corrected[i]
                    && strip.baseline_surface.as_ref() != Some(&strip.surfaces[i])
                    && !english(&strip.surfaces[i])
            })
            .map(|i| strip.costs[i])
            .max();
        let mut readings: Vec<&str> = strip
            .readings
            .iter()
            .zip(&strip.corrected)
            .filter(|&(_, &corrected)| corrected)
            .map(|(r, _)| r.as_str())
            .collect();
        readings.sort_unstable();
        readings.dedup();
        let mut out = Spellings {
            ms,
            ..Spellings::default()
        };
        for reading in readings {
            let all: Vec<&Candidate> = list
                .candidates
                .iter()
                .filter(|c| c.reading == reading)
                .collect();
            if all.len() < 2 || all.iter().any(|c| !c.corrected) {
                continue;
            }
            out.readings += 1;
            out.produced += all.len() - 1;
            out.shown += all
                .iter()
                .filter(|c| in_strip(&c.surface))
                .count()
                .saturating_sub(1);
            out.passed |= typed_max
                .is_some_and(|max| all.iter().any(|c| !in_strip(&c.surface) && c.cost < max));
        }
        out
    }
}

impl<'a> Outcome<'a> {
    fn new(sample: &'a Sample, result: &DecodeResult, ms: f64) -> Self {
        Outcome {
            sample,
            readings: result
                .candidates
                .iter()
                .map(|c| c.reading.clone())
                .collect(),
            surfaces: result
                .candidates
                .iter()
                .map(|c| c.surface.clone())
                .collect(),
            costs: result.candidates.iter().map(|c| c.cost).collect(),
            corrected: result.candidates.iter().map(|c| c.corrected).collect(),
            baseline_reading: result.baseline.as_ref().map(|b| b.reading.clone()),
            baseline_surface: result.baseline.as_ref().map(|b| b.surface.clone()),
            auto_apply: result.auto_apply,
            ms,
            spellings: None,
        }
    }

    pub fn top1(&self) -> bool {
        self.readings.first() == Some(&self.sample.reading)
    }

    pub fn top3(&self) -> bool {
        self.readings
            .iter()
            .take(TOP_K)
            .any(|r| *r == self.sample.reading)
    }

    /// The lowest-cost candidate is right: the ranking without the auto-apply margin.
    pub fn ranked_top1(&self) -> bool {
        let Some(min) = self.costs.iter().min() else {
            return false;
        };
        let at = self.costs.iter().position(|c| c == min).unwrap_or(0);
        self.readings[at] == self.sample.reading
    }

    pub fn surface_top1(&self) -> bool {
        self.surfaces.first() == Some(&self.sample.surface)
    }

    /// The intended reading is anywhere in the strip.
    pub fn listed(&self) -> bool {
        self.readings.contains(&self.sample.reading)
    }

    fn surface_at(&self) -> Option<usize> {
        self.surfaces.iter().position(|s| *s == self.sample.surface)
    }

    pub fn surface_top3(&self) -> bool {
        self.surface_at().is_some_and(|at| at < TOP_K)
    }

    pub fn surface_listed(&self) -> bool {
        self.surface_at().is_some()
    }

    /// A correction comes before the corpus surface, so the space key passes it on the way.
    pub fn corrected_before_surface(&self) -> bool {
        self.surface_at()
            .is_some_and(|at| self.corrected[..at].iter().any(|&c| c))
    }

    pub fn corrected_top3(&self) -> bool {
        self.corrected.iter().take(TOP_K).any(|&c| c)
    }

    pub fn baseline_top1(&self) -> bool {
        self.baseline_reading.as_ref() == Some(&self.sample.reading)
    }

    pub fn baseline_surface_top1(&self) -> bool {
        self.baseline_surface.as_ref() == Some(&self.sample.surface)
    }

    pub fn auto_correct(&self) -> bool {
        self.auto_apply && self.top1()
    }

    fn row(&self) -> RunRow<'_> {
        let s = self.sample;
        RunRow {
            id: &s.id,
            kind: &s.kind,
            reading: &s.reading,
            surface: &s.surface,
            typed: &s.typed,
            errors: &s.error_kinds,
            readings: &self.readings[..self.readings.len().min(TOP_K)],
            surfaces: &self.surfaces[..self.surfaces.len().min(TOP_K)],
            baseline: self.baseline_reading.as_deref(),
            auto_apply: self.auto_apply,
            top1: self.top1(),
            top3: self.top3(),
            listed: self.listed(),
            surface_at: self.surface_at(),
            corrected_before_surface: self.corrected_before_surface(),
            ms: py::round(self.ms, 1),
            ranked_top1: self.ranked_top1(),
            spellings_left: self.spellings.map(|s| s.produced - s.shown),
            spellings_passed: self.spellings.map(|s| s.passed),
        }
    }
}

#[derive(DeriveSerialize)]
struct RunRow<'a> {
    id: &'a str,
    kind: &'a str,
    reading: &'a str,
    surface: &'a str,
    typed: &'a str,
    errors: &'a [String],
    readings: &'a [String],
    surfaces: &'a [String],
    baseline: Option<&'a str>,
    auto_apply: bool,
    top1: bool,
    top3: bool,
    listed: bool,
    surface_at: Option<usize>,
    corrected_before_surface: bool,
    ms: f64,
    ranked_top1: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    spellings_left: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    spellings_passed: Option<bool>,
}

/// Decodes the samples one at a time, so each one's latency is its own.
pub fn run_samples<'a>(
    decoder: &Decoder,
    samples: &'a [Sample],
    progress: impl FnMut(usize),
) -> Result<Vec<Outcome<'a>>> {
    decode_samples(decoder, samples, true, progress)
}

/// `run_samples` with `final_` as given: false decodes the keys as the strip shows them while
/// the user is still typing.
pub fn decode_samples<'a>(
    decoder: &Decoder,
    samples: &'a [Sample],
    final_: bool,
    mut progress: impl FnMut(usize),
) -> Result<Vec<Outcome<'a>>> {
    let mut outcomes = Vec::with_capacity(samples.len());
    for (i, sample) in samples.iter().enumerate() {
        let started = Instant::now();
        let result = decoder
            .decode(&sample.keys, final_, LIMIT)
            .map_err(|e| format!("{}: {e:?}", sample.id))?;
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        outcomes.push(Outcome::new(sample, &result, ms));
        progress(i + 1);
    }
    Ok(outcomes)
}

/// Decodes each sample again for every candidate the decoder has, untimed in the outcome's own
/// latency, and records what its strip shows of the spellings of its corrections.
pub fn add_spellings(decoder: &Decoder, outcomes: &mut [Outcome], final_: bool) -> Result<()> {
    for outcome in outcomes {
        let started = Instant::now();
        let list = decoder
            .decode(&outcome.sample.keys, final_, WHOLE)
            .map_err(|e| format!("{}: {e:?}", outcome.sample.id))?;
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        outcome.spellings = Some(Spellings::of(outcome, &list, ms));
    }
    Ok(())
}

fn rate<'a>(items: &[&Outcome<'a>], pred: impl Fn(&Outcome<'a>) -> bool) -> Option<f64> {
    if items.is_empty() {
        return None;
    }
    let hits = items.iter().filter(|o| pred(o)).count();
    Some(py::round(hits as f64 / items.len() as f64, 4))
}

#[derive(Clone, Debug, DeriveSerialize)]
pub struct TypoMetrics {
    pub n: usize,
    pub top1: Option<f64>,
    pub top3: Option<f64>,
    pub ranked_top1: Option<f64>,
    pub surface_top1: Option<f64>,
    pub baseline_top1: Option<f64>,
    pub listed: Option<f64>,
    pub auto_fired: usize,
    pub auto_precision: Option<f64>,
    pub auto_recall: Option<f64>,
}

fn typo_metrics<'a>(outcomes: &[&Outcome<'a>]) -> TypoMetrics {
    let fired: Vec<&Outcome<'a>> = outcomes.iter().copied().filter(|o| o.auto_apply).collect();
    TypoMetrics {
        n: outcomes.len(),
        top1: rate(outcomes, Outcome::top1),
        top3: rate(outcomes, Outcome::top3),
        ranked_top1: rate(outcomes, Outcome::ranked_top1),
        surface_top1: rate(outcomes, Outcome::surface_top1),
        baseline_top1: rate(outcomes, Outcome::baseline_top1),
        listed: rate(outcomes, Outcome::listed),
        auto_fired: fired.len(),
        auto_precision: rate(&fired, Outcome::top1),
        auto_recall: rate(outcomes, Outcome::auto_correct),
    }
}

#[derive(Clone, Debug, DeriveSerialize)]
pub struct CleanMetrics {
    pub n: usize,
    pub false_correction: Option<f64>,
    pub top1: Option<f64>,
    pub surface_top1: Option<f64>,
    pub baseline_top1: Option<f64>,
    pub baseline_surface_top1: Option<f64>,
    pub surface_top3: Option<f64>,
    pub surface_listed: Option<f64>,
    pub corrected_top3: Option<f64>,
    pub corrected_before_surface: Option<f64>,
}

fn clean_metrics<'a>(outcomes: &[&Outcome<'a>]) -> CleanMetrics {
    CleanMetrics {
        n: outcomes.len(),
        false_correction: rate(outcomes, |o| o.auto_apply),
        top1: rate(outcomes, Outcome::top1),
        surface_top1: rate(outcomes, Outcome::surface_top1),
        baseline_top1: rate(outcomes, Outcome::baseline_top1),
        baseline_surface_top1: rate(outcomes, Outcome::baseline_surface_top1),
        surface_top3: rate(outcomes, Outcome::surface_top3),
        surface_listed: rate(outcomes, Outcome::surface_listed),
        corrected_top3: rate(outcomes, Outcome::corrected_top3),
        corrected_before_surface: rate(outcomes, Outcome::corrected_before_surface),
    }
}

#[derive(Clone, Debug, DeriveSerialize)]
pub struct SpellingsMetrics {
    pub n: usize,
    /// Samples whose strip shows a correction the whole list spells more than one way.
    pub with_readings: usize,
    pub readings: usize,
    pub shown: usize,
    pub produced: usize,
    /// shown over produced.
    pub listed: Option<f64>,
    /// The share of samples with `Spellings::passed`.
    pub passed: Option<f64>,
}

fn spellings_metrics(outcomes: &[&Outcome]) -> SpellingsMetrics {
    let all: Vec<Spellings> = outcomes.iter().filter_map(|o| o.spellings).collect();
    let sum = |f: fn(&Spellings) -> usize| all.iter().map(f).sum::<usize>();
    let produced = sum(|s| s.produced);
    SpellingsMetrics {
        n: outcomes.len(),
        with_readings: all.iter().filter(|s| s.readings > 0).count(),
        readings: sum(|s| s.readings),
        shown: sum(|s| s.shown),
        produced,
        listed: (produced > 0).then(|| py::round(sum(|s| s.shown) as f64 / produced as f64, 4)),
        passed: rate(outcomes, |o| o.spellings.is_some_and(|s| s.passed)),
    }
}

#[derive(Clone, Debug, DeriveSerialize)]
pub struct SpellingsSummary {
    pub typo: SpellingsMetrics,
    pub clean: SpellingsMetrics,
    /// Of the decodes of the whole list, on this machine's command line, not in the keyboard.
    pub list_latency_ms: Latency,
}

#[derive(Clone, Debug, Default, DeriveSerialize)]
pub struct Latency {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub p50: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub p95: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mean: Option<f64>,
}

fn latency(outcomes: &[Outcome]) -> Latency {
    latency_of(outcomes.iter().map(|o| o.ms).collect())
}

/// Percentiles by Python's statistics.quantiles(method="inclusive").
pub fn latency_of(mut ms: Vec<f64>) -> Latency {
    if ms.is_empty() {
        return Latency::default();
    }
    ms.sort_by(f64::total_cmp);
    let cut = |i: usize| {
        if ms.len() == 1 {
            return ms[0];
        }
        let m = ms.len() - 1;
        let (j, delta) = ((i * m) / 100, (i * m) % 100);
        (ms[j] * (100 - delta) as f64 + ms[j + 1] * delta as f64) / 100.0
    };
    Latency {
        p50: Some(py::round(cut(50), 1)),
        p95: Some(py::round(cut(95), 1)),
        max: Some(py::round(ms[ms.len() - 1], 1)),
        mean: Some(py::round(ms.iter().sum::<f64>() / ms.len() as f64, 1)),
    }
}

#[derive(Clone, Debug, DeriveSerialize)]
pub struct Summary {
    pub typo: TypoMetrics,
    pub clean: CleanMetrics,
    pub by_errors: Ordered<TypoMetrics>,
    pub by_kind: Ordered<TypoMetrics>,
    pub by_kind_single: Ordered<TypoMetrics>,
    pub latency_ms: Latency,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spellings: Option<SpellingsSummary>,
}

pub fn summarize(outcomes: &[Outcome]) -> Summary {
    let typo: Vec<&Outcome> = outcomes
        .iter()
        .filter(|o| o.sample.kind == "typo")
        .collect();
    let clean: Vec<&Outcome> = outcomes
        .iter()
        .filter(|o| o.sample.kind == "clean")
        .collect();
    let counts: BTreeSet<usize> = typo.iter().map(|o| o.sample.error_kinds.len()).collect();
    let select = |pred: &dyn Fn(&Outcome) -> bool| -> Vec<&Outcome> {
        typo.iter().copied().filter(|o| pred(o)).collect()
    };
    Summary {
        typo: typo_metrics(&typo),
        clean: clean_metrics(&clean),
        by_errors: Ordered(
            counts
                .into_iter()
                .map(|n| {
                    (
                        n.to_string(),
                        typo_metrics(&select(&|o| o.sample.error_kinds.len() == n)),
                    )
                })
                .collect(),
        ),
        by_kind: Ordered(
            ERROR_KINDS
                .iter()
                .map(|k| {
                    let has = |o: &Outcome| o.sample.error_kinds.iter().any(|e| e == k);
                    (k.to_string(), typo_metrics(&select(&has)))
                })
                .collect(),
        ),
        by_kind_single: Ordered(
            ERROR_KINDS
                .iter()
                .map(|k| {
                    let only = |o: &Outcome| o.sample.error_kinds == [*k];
                    (k.to_string(), typo_metrics(&select(&only)))
                })
                .collect(),
        ),
        latency_ms: latency(outcomes),
        spellings: (!outcomes.is_empty() && outcomes.iter().all(|o| o.spellings.is_some())).then(
            || SpellingsSummary {
                typo: spellings_metrics(&typo),
                clean: spellings_metrics(&clean),
                list_latency_ms: latency_of(
                    outcomes
                        .iter()
                        .filter_map(|o| o.spellings)
                        .map(|s| s.ms)
                        .collect(),
                ),
            },
        ),
    }
}

/// How one hand-written case went. Each kind fills a few of the optional fields, in this order.
#[derive(Clone, Debug, DeriveSerialize)]
pub struct Check {
    pub pass: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top1: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_top1: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alternatives_listed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending: Option<String>,
}

pub fn check_case(kind: CaseKind, case: &Case, result: &DecodeResult) -> Check {
    let readings: Vec<&str> = result
        .candidates
        .iter()
        .map(|c| c.reading.as_str())
        .collect();
    let top1 = readings
        .first()
        .is_some_and(|r| Some(*r) == case.str("reading"));
    let check = |pass| Check {
        pass,
        top1: None,
        surface_top1: None,
        alternatives_listed: None,
        pending: None,
    };
    match kind {
        CaseKind::MustFix => {
            let top_n = case.int("top_n").map_or(TOP_K, |n| n.max(0) as usize);
            let reading = case.str("reading").unwrap_or_default();
            let surface = result.candidates.first().map(|c| c.surface.as_str());
            Check {
                top1: Some(top1),
                surface_top1: Some(surface == case.str("surface")),
                ..check(readings.iter().take(top_n).any(|r| *r == reading))
            }
        }
        CaseKind::Ambiguous => Check {
            alternatives_listed: Some(
                case.strings("alternatives")
                    .iter()
                    .all(|a| readings.contains(&a.as_str())),
            ),
            ..check(!result.auto_apply)
        },
        CaseKind::Incomplete => Check {
            top1: Some(top1),
            pending: Some(result.pending.clone()),
            ..check(Some(result.pending.as_str()) == case.str("pending") && !result.auto_apply)
        },
        CaseKind::MustNotChange => Check {
            top1: Some(top1),
            ..check(!result.auto_apply)
        },
        CaseKind::English | CaseKind::EnglishTypo => {
            let surface = case.str("surface");
            let first = result.candidates.first().map(|c| c.surface.as_str());
            Check {
                surface_top1: Some(first == surface),
                ..check(listed(result, case, surface) && !result.auto_apply)
            }
        }
        CaseKind::Both => Check {
            top1: Some(top1),
            ..check(top1 && listed(result, case, case.str("english")) && !result.auto_apply)
        },
        CaseKind::Deliberate => {
            let first = result.candidates.first().map(|c| c.surface.as_str());
            Check {
                surface_top1: Some(first == Some(case.keys.as_str())),
                ..check(first == Some(case.keys.as_str()) && !result.auto_apply)
            }
        }
    }
}

/// Whether `surface` is among the first `top_n` candidates.
fn listed(result: &DecodeResult, case: &Case, surface: Option<&str>) -> bool {
    let top_n = case.int("top_n").map_or(TOP_K, |n| n.max(0) as usize);
    result
        .candidates
        .iter()
        .take(top_n)
        .any(|c| Some(c.surface.as_str()) == surface)
}

#[derive(Clone, Debug, DeriveSerialize)]
pub struct CaseRow {
    pub id: String,
    pub kind: String,
    pub keys: String,
    #[serde(flatten)]
    pub check: Check,
    pub auto_apply: bool,
    /// Of the first `TOP_K` candidates only, not the whole strip.
    pub readings: Vec<String>,
    pub surfaces: Vec<String>,
}

#[derive(Clone, Debug, DeriveSerialize)]
pub struct CaseSummary {
    pub n: usize,
    pub pass: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top1: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_top1: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alternatives_listed: Option<usize>,
    pub failures: Vec<String>,
}

pub fn run_cases(decoder: &Decoder, cases: &Cases) -> Result<(Ordered<CaseSummary>, Vec<CaseRow>)> {
    let mut summary = Vec::new();
    let mut rows = Vec::new();
    for (kind, entries) in cases {
        let mut checks = Vec::new();
        for case in entries {
            let limit = LIMIT.max(case.int("top_n").map_or(TOP_K, |n| n.max(0) as usize));
            let result = decoder
                .decode(&case.keystrokes(), case.final_, limit)
                .map_err(|e| format!("{}: {e:?}", case.id))?;
            let check = check_case(*kind, case, &result);
            let top = |f: fn(&typo_ime::Candidate) -> &String| {
                result
                    .candidates
                    .iter()
                    .take(TOP_K)
                    .map(|c| f(c).clone())
                    .collect()
            };
            rows.push(CaseRow {
                id: case.id.clone(),
                kind: kind.name().to_owned(),
                keys: case.keys.clone(),
                check: check.clone(),
                auto_apply: result.auto_apply,
                readings: top(|c| &c.reading),
                surfaces: top(|c| &c.surface),
            });
            checks.push(check);
        }
        let count = |field: fn(&Check) -> Option<bool>| {
            checks
                .first()
                .and_then(field)
                .map(|_| checks.iter().filter(|c| field(c) == Some(true)).count())
        };
        summary.push((
            kind.name().to_owned(),
            CaseSummary {
                n: entries.len(),
                pass: checks.iter().filter(|c| c.pass).count(),
                top1: count(|c| c.top1),
                surface_top1: count(|c| c.surface_top1),
                alternatives_listed: count(|c| c.alternatives_listed),
                failures: entries
                    .iter()
                    .zip(&checks)
                    .filter(|(_, c)| !c.pass)
                    .map(|(e, _)| e.id.clone())
                    .collect(),
            },
        ));
    }
    Ok((Ordered(summary), rows))
}

/// A run's lines in reports/runs/NAME.jsonl: one per sample, then one per case.
pub fn run_lines(outcomes: &[Outcome], case_rows: &[CaseRow]) -> Result<String> {
    #[derive(DeriveSerialize)]
    struct Sourced<'a> {
        source: &'static str,
        #[serde(flatten)]
        row: &'a CaseRow,
    }
    let mut text = String::new();
    for o in outcomes {
        text += &py::dumps(&o.row())?;
        text.push('\n');
    }
    for row in case_rows {
        text += &py::dumps(&Sourced {
            source: "case",
            row,
        })?;
        text.push('\n');
    }
    Ok(text)
}

fn opt(v: Option<f64>) -> String {
    v.map_or("None".into(), py::float)
}

pub fn render(name: &str, split: &str, summary: &Summary, cases: &Ordered<CaseSummary>) -> String {
    let (t, c, lat) = (&summary.typo, &summary.clean, &summary.latency_ms);
    let mut lines = vec![
        format!("{name} split={split} typo={} clean={}", t.n, c.n),
        format!(
            "  typo   top1 {}  top3 {}  ranked_top1 {}  surface_top1 {}  baseline_top1 {}  listed {}",
            opt(t.top1),
            opt(t.top3),
            opt(t.ranked_top1),
            opt(t.surface_top1),
            opt(t.baseline_top1),
            opt(t.listed)
        ),
        format!(
            "  auto   fired {}  precision {}  recall {}",
            t.auto_fired,
            opt(t.auto_precision),
            opt(t.auto_recall)
        ),
        format!(
            "  clean  false_correction {}  top1 {}  surface_top1 {}  baseline_surface_top1 {}",
            opt(c.false_correction),
            opt(c.top1),
            opt(c.surface_top1),
            opt(c.baseline_surface_top1)
        ),
        format!(
            "  clean  surface_top3 {}  surface_listed {}  corrected_top3 {}  corrected_before_surface {}",
            opt(c.surface_top3),
            opt(c.surface_listed),
            opt(c.corrected_top3),
            opt(c.corrected_before_surface)
        ),
        format!(
            "  latency_ms p50 {}  p95 {}  max {}",
            opt(lat.p50),
            opt(lat.p95),
            opt(lat.max)
        ),
    ];
    if let Some(s) = &summary.spellings {
        lines.push(format!(
            "  spellings  typo listed {} ({}/{})  passed {}  clean listed {} ({}/{})  passed {}",
            opt(s.typo.listed),
            s.typo.shown,
            s.typo.produced,
            opt(s.typo.passed),
            opt(s.clean.listed),
            s.clean.shown,
            s.clean.produced,
            opt(s.clean.passed)
        ));
    }
    for (n, m) in &summary.by_errors.0 {
        lines.push(format!(
            "  errors={n}  n {}  top1 {}  top3 {}  listed {}",
            m.n,
            opt(m.top1),
            opt(m.top3),
            opt(m.listed)
        ));
    }
    for (k, m) in &summary.by_kind.0 {
        lines.push(format!(
            "  {k:<13} n {}  top1 {}  top3 {}  listed {}",
            m.n,
            opt(m.top1),
            opt(m.top3),
            opt(m.listed)
        ));
    }
    for (kind, s) in &cases.0 {
        lines.push(format!("  cases {kind:<15} {}/{}", s.pass, s.n));
    }
    lines.join("\n")
}

pub fn render_failures(outcomes: &[Outcome], case_rows: &[CaseRow], show: usize) -> String {
    let misses: Vec<&Outcome> = outcomes
        .iter()
        .filter(|o| o.sample.kind == "typo" && !o.top3())
        .collect();
    let false_fixes: Vec<&Outcome> = outcomes
        .iter()
        .filter(|o| o.sample.kind == "clean" && o.auto_apply)
        .collect();
    let top = |o: &Outcome| py::repr_strs(&o.readings[..o.readings.len().min(TOP_K)]);
    let mut text = format!(
        "typo misses outside top {TOP_K}: {} (first {show})",
        misses.len()
    );
    for o in misses.iter().take(show) {
        let s = o.sample;
        let _ = write!(
            text,
            "\n  {} {} want {} got {}",
            s.id,
            s.typed,
            s.reading,
            top(o)
        );
    }
    let _ = write!(text, "\nfalse corrections: {}", false_fixes.len());
    for o in false_fixes.iter().take(show) {
        let s = o.sample;
        let got = o.readings.first().map_or("", String::as_str);
        let _ = write!(
            text,
            "\n  {} {} want {} got {got}",
            s.id, s.typed, s.reading
        );
    }
    for r in case_rows.iter().filter(|r| !r.check.pass) {
        let _ = write!(
            text,
            "\ncase fail {} {} {} got {} auto={}",
            r.kind,
            r.id,
            r.keys,
            py::repr_strs(&r.readings),
            if r.auto_apply { "True" } else { "False" }
        );
    }
    text
}

/// The largest magnitudes `params` takes: whole numbers, which are costs and margins, and the
/// rest, which are scales, weights and probabilities. The defaults sit far inside both, and at
/// these ends every cost the decoder and the learning add or subtract stays inside i64.
const MAX_WHOLE: f64 = 1e12;
const MAX_REAL: f64 = 1e6;

/// The widest beam `params` takes. The search keeps a row of this many paths for every node, and
/// has no first path to read with none.
const MAX_BEAM: usize = 1000;

/// The first number in `value` past the magnitude its kind may have.
fn out_of_range(value: &Value) -> Option<&Value> {
    match value {
        Value::Number(n) => {
            let max = if n.is_f64() { MAX_REAL } else { MAX_WHOLE };
            (n.as_f64().is_none_or(|x| x.abs() > max)).then_some(value)
        }
        Value::Array(items) => items.iter().find_map(out_of_range),
        _ => None,
    }
}

/// DecoderParams from the defaults, a JSON object of overrides, then single-field overrides.
/// Numbers past `MAX_WHOLE` and `MAX_REAL` are refused here, where settings come in, so the
/// decoder's arithmetic need not hold for them.
pub fn params(json: &str, fields: &[(&str, Option<Value>)]) -> Result<DecoderParams> {
    let mut merged = match serde_json::to_value(DecoderParams::default())? {
        Value::Object(map) => map,
        _ => unreachable!("DecoderParams serializes as an object"),
    };
    let overrides: Value = serde_json::from_str(json)?;
    let Value::Object(overrides) = overrides else {
        return Err("--params must be a JSON object".into());
    };
    let unknown: Vec<&String> = overrides
        .keys()
        .filter(|k| !merged.contains_key(*k))
        .collect();
    if !unknown.is_empty() {
        return Err(format!("unknown DecoderParams fields {unknown:?}").into());
    }
    merged.extend(overrides);
    for (name, value) in fields {
        if let Some(value) = value {
            merged.insert((*name).to_owned(), value.clone());
        }
    }
    let params: DecoderParams = serde_json::from_value(Value::Object(merged))?;
    // Checked as typed, so a real field written as a whole number is held to the reals' range.
    let Value::Object(typed) = serde_json::to_value(&params)? else {
        unreachable!("DecoderParams serializes as an object")
    };
    if let Some((name, value)) = typed
        .iter()
        .find_map(|(name, value)| Some((name, out_of_range(value)?)))
    {
        return Err(format!(
            "{name} is {value}, past the range of DecoderParams: whole numbers within \
             {MAX_WHOLE:e}, others within {MAX_REAL:e}"
        )
        .into());
    }
    if !(1..=MAX_BEAM).contains(&params.beam) {
        return Err(format!("beam is {}, outside 1 to {MAX_BEAM}", params.beam).into());
    }
    Ok(params)
}

/// One sweep axis: a DecoderParams field and its values, typed like the field's default.
pub fn parse_grid(spec: &str) -> Result<(String, Vec<Value>)> {
    let defaults = serde_json::to_value(DecoderParams::default())?;
    let (name, values) = spec.split_once('=').unwrap_or((spec, ""));
    let bad = || format!("bad --grid {spec:?}; expected FIELD=v1,v2 with a DecoderParams field");
    let default = defaults
        .get(name)
        .filter(|_| !values.is_empty())
        .ok_or_else(bad)?;
    let values = values
        .split(',')
        .map(|v| {
            let parsed = if default.is_f64() {
                v.trim().parse::<f64>().ok().map(Value::from)
            } else {
                v.trim().parse::<i64>().ok().map(Value::from)
            };
            parsed.ok_or_else(bad)
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok((name.to_owned(), values))
}

pub const SWEEP_COLUMNS: [(&str, &[&str]); 16] = [
    ("typo_top1", &["typo", "top1"]),
    ("typo_top3", &["typo", "top3"]),
    ("ranked_top1", &["typo", "ranked_top1"]),
    ("surface_top1", &["typo", "surface_top1"]),
    ("false_correction", &["clean", "false_correction"]),
    ("auto_precision", &["typo", "auto_precision"]),
    ("auto_recall", &["typo", "auto_recall"]),
    ("p50_ms", &["latency_ms", "p50"]),
    ("p95_ms", &["latency_ms", "p95"]),
    ("must_fix_pass", &["cases", "must_fix", "pass"]),
    (
        "must_not_change_pass",
        &["cases", "must_not_change", "pass"],
    ),
    ("ambiguous_pass", &["cases", "ambiguous", "pass"]),
    ("incomplete_pass", &["cases", "incomplete", "pass"]),
    ("english_pass", &["cases", "english", "pass"]),
    ("english_typo_pass", &["cases", "english_typo", "pass"]),
    ("both_pass", &["cases", "both", "pass"]),
];

/// The sweep's columns for one run: each report field as Python's str(), empty when absent.
pub fn sweep_columns(summary: &Summary, cases: &Ordered<CaseSummary>) -> Result<Vec<String>> {
    let mut record = match serde_json::to_value(summary)? {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    record.insert("cases".into(), serde_json::to_value(cases)?);
    let record = Value::Object(record);
    Ok(SWEEP_COLUMNS
        .iter()
        .map(|(_, path)| {
            path.iter()
                .try_fold(&record, |v, key| v.get(key))
                .map_or(String::new(), py::value)
        })
        .collect())
}

/// What one decode says about the auto-apply gate, replayed for every pair of margins.
pub struct Scored {
    pub kind: String,
    pub intended: Option<String>,
    pub baseline: String,
    pub best: String,
    pub eligible: bool,
    pub lead: f64,
    pub rival_gap: f64,
}

impl Scored {
    pub fn new(kind: &str, intended: Option<&str>, result: &DecodeResult) -> Option<Scored> {
        let baseline = result.baseline.as_ref()?;
        let best = result
            .candidates
            .iter()
            .reduce(|a, b| if b.cost < a.cost { b } else { a })?;
        let rival = result
            .candidates
            .iter()
            .chain([baseline])
            .filter(|c| c.reading != best.reading)
            .map(|c| c.cost as f64)
            .fold(f64::INFINITY, f64::min);
        Some(Scored {
            kind: kind.to_owned(),
            intended: intended.map(str::to_owned),
            baseline: baseline.reading.clone(),
            best: best.reading.clone(),
            eligible: best.corrected && best.reading != baseline.reading,
            lead: (baseline.cost - best.cost) as f64,
            rival_gap: rival - best.cost as f64,
        })
    }

    pub fn fires(&self, auto_margin: i64, rival_margin: i64) -> bool {
        self.eligible && self.lead >= auto_margin as f64 && self.rival_gap >= rival_margin as f64
    }

    fn committed(&self, auto_margin: i64, rival_margin: i64) -> &str {
        if self.fires(auto_margin, rival_margin) {
            &self.best
        } else {
            &self.baseline
        }
    }
}

pub const GATE_COLUMNS: [&str; 6] = [
    "typo_top1",
    "auto_fired",
    "auto_precision",
    "false_correction",
    "must_not_change_fired",
    "ambiguous_fired",
];

/// The gate's columns at one pair of margins, as Python's str().
pub fn gate_row(scored: &[Scored], auto_margin: i64, rival_margin: i64) -> Vec<String> {
    let share = |items: &[&Scored], pred: &dyn Fn(&Scored) -> bool| {
        if items.is_empty() {
            return py::float(f64::NAN);
        }
        let hits = items.iter().filter(|s| pred(s)).count();
        py::float(py::round(hits as f64 / items.len() as f64, 4))
    };
    let of = |kind: &str| -> Vec<&Scored> { scored.iter().filter(|s| s.kind == kind).collect() };
    let fires = |s: &Scored| s.fires(auto_margin, rival_margin);
    let typo = of("typo");
    let fired: Vec<&Scored> = typo.iter().copied().filter(|s| fires(s)).collect();
    vec![
        share(&typo, &|s| {
            Some(s.committed(auto_margin, rival_margin)) == s.intended.as_deref()
        }),
        fired.len().to_string(),
        share(&fired, &|s| Some(s.best.as_str()) == s.intended.as_deref()),
        share(&of("clean"), &fires),
        of("must_not_change")
            .iter()
            .filter(|s| fires(s))
            .count()
            .to_string(),
        of("ambiguous")
            .iter()
            .filter(|s| fires(s))
            .count()
            .to_string(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(sample: &Sample, ms: f64) -> Outcome<'_> {
        Outcome {
            sample,
            readings: vec![],
            surfaces: vec![],
            costs: vec![],
            corrected: vec![],
            baseline_reading: None,
            baseline_surface: None,
            auto_apply: false,
            ms,
            spellings: None,
        }
    }

    fn sample() -> Sample {
        Sample {
            id: "s".into(),
            sentence: "s".into(),
            split: "dev".into(),
            kind: "clean".into(),
            reading: "あ".into(),
            surface: "あ".into(),
            intended: "a".into(),
            typed: "a".into(),
            error_kinds: vec![],
            edits: vec![],
            keys: vec![],
        }
    }

    #[test]
    fn latency_quantiles_match_pythons_inclusive_method() {
        let s = sample();
        let outcomes: Vec<Outcome> = [3.0, 1.0, 4.0, 1.0, 5.0, 9.0, 2.0, 6.0]
            .into_iter()
            .map(|ms| outcome(&s, ms))
            .collect();
        let lat = latency(&outcomes);
        // statistics.quantiles([3, 1, 4, 1, 5, 9, 2, 6], n=100, method="inclusive")[49], [94]
        assert_eq!(lat.p50, Some(3.5));
        assert_eq!(lat.p95, Some(8.0));
        assert_eq!(lat.max, Some(9.0));
        assert_eq!(lat.mean, Some(3.9));
        let one = latency(&[outcome(&s, 2.25)]);
        assert_eq!((one.p50, one.p95), (Some(2.2), Some(2.2)));
        assert_eq!(serde_json::to_string(&latency(&[])).unwrap(), "{}");
    }

    fn candidate(surface: &str, reading: &str, cost: i64, corrected: bool) -> Candidate {
        Candidate {
            surface: surface.into(),
            reading: reading.into(),
            romaji: String::new(),
            cost,
            channel: if corrected { 3.5 } else { 0.0 },
            segments: Vec::new(),
            corrected,
            english: false,
            tail_completion: false,
        }
    }

    fn result(candidates: Vec<Candidate>) -> DecodeResult {
        DecodeResult {
            preedit: String::new(),
            pending: String::new(),
            baseline: candidates.first().cloned(),
            candidates,
            auto_apply: false,
            tail_rival_gap: None,
        }
    }

    #[test]
    fn a_spelling_left_out_behind_a_costlier_conversion_as_typed_is_passed() {
        let s = sample();
        let list = vec![
            candidate("円弧がいる", "えんこがいる", 11352, false),
            candidate("猫がいる", "ねこがいる", 11351, true),
            candidate("塩湖がいる", "えんこがいる", 11523, false),
            candidate("円弧が居る", "えんこがいる", 12870, false),
            candidate("猫が見る", "ねこがみる", 14172, true),
            candidate("ねこがいる", "ねこがいる", 12270, true),
            candidate("ネコがいる", "ねこがいる", 12298, true),
        ];
        let strip = Outcome::new(&s, &result(list[..5].to_vec()), 0.0);
        let got = Spellings::of(&strip, &result(list.clone()), 0.0);
        assert_eq!(
            (got.readings, got.shown, got.produced, got.passed),
            (1, 0, 2, true)
        );

        let reordered = vec![
            list[0].clone(),
            list[1].clone(),
            list[2].clone(),
            list[5].clone(),
            list[3].clone(),
        ];
        let strip = Outcome::new(&s, &result(reordered), 0.0);
        let got = Spellings::of(&strip, &result(list.clone()), 0.0);
        assert_eq!(
            (got.readings, got.shown, got.produced, got.passed),
            (1, 1, 2, true)
        );

        let cheaper = vec![
            list[0].clone(),
            list[1].clone(),
            list[2].clone(),
            list[5].clone(),
        ];
        let strip = Outcome::new(&s, &result(cheaper), 0.0);
        let got = Spellings::of(&strip, &result(list), 0.0);
        assert_eq!(
            (got.readings, got.shown, got.produced, got.passed),
            (1, 1, 2, false)
        );
    }

    #[test]
    fn params_take_json_then_fields() {
        let p = params(
            r#"{"scale": 900, "beam": 8}"#,
            &[("beam", Some(Value::from(5)))],
        )
        .unwrap();
        assert_eq!((p.scale, p.beam, p.sigma_x), (900.0, 5, 0.35));
        assert!(params(r#"{"nope": 1}"#, &[]).is_err());
        assert!(params("[1]", &[]).is_err());
    }

    #[test]
    fn grid_values_take_the_fields_type() {
        let (name, values) = parse_grid("scale=600,700").unwrap();
        assert_eq!(name, "scale");
        assert_eq!(
            values.iter().map(py::value).collect::<Vec<_>>(),
            ["600.0", "700.0"]
        );
        let (_, values) = parse_grid("beam=4,6").unwrap();
        assert_eq!(values.iter().map(py::value).collect::<Vec<_>>(), ["4", "6"]);
        assert!(parse_grid("beam=4.5").is_err());
        assert!(parse_grid("nope=1").is_err());
        assert!(parse_grid("scale=").is_err());
    }
}
