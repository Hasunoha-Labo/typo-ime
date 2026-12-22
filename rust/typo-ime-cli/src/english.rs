//! Choosing and checking the English hypothesis (docs/experiments.md, English words typed in Latin
//! letters). The samples and cases are decoded with `english` off once and again at each setting,
//! and the rule's checks compare the two.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::data::CaseKind;
use crate::eval::{CaseRow, CaseSummary, Ordered, Outcome, TOP_K};
use crate::replay::{Kind, Replayed};

pub const COSTS: [i64; 7] = [3000, 4000, 5000, 6000, 7000, 8000, 10000];
pub const SCALES: [f64; 5] = [200.0, 300.0, 400.0, 500.0, 600.0];
/// The ambiguous cases added with the English ones, which check 6 holds to passing instead.
pub const NEW_AMBIGUOUS: [&str; 2] = ["amb-instagram", "amb-android"];
pub const MAX_TYPO_FALL: usize = 2;
pub const MIN_ENGLISH_TYPO: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Setting {
    pub english_cost: i64,
    pub english_scale: f64,
}

pub fn grid() -> Vec<Setting> {
    COSTS
        .iter()
        .flat_map(|&english_cost| {
            SCALES.iter().map(move |&english_scale| Setting {
                english_cost,
                english_scale,
            })
        })
        .collect()
}

/// A sample or case whose first candidate or `auto_apply` differs between the two decodes.
#[derive(Clone, Debug, Serialize)]
pub struct Change {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gold: Option<String>,
    pub off: (Option<String>, bool),
    pub on: (Option<String>, bool),
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Typo {
    pub n: usize,
    pub top1: (usize, usize),
    pub top3: (usize, usize),
    pub top1_lost: Vec<String>,
    pub top1_gained: Vec<String>,
    pub top3_lost: Vec<String>,
    pub top3_gained: Vec<String>,
    /// Every typo sample whose first reading changes, with its readings and `auto_apply`.
    pub first_changed: Vec<Change>,
}

impl Typo {
    pub fn top1_fall(&self) -> usize {
        self.top1.0.saturating_sub(self.top1.1)
    }

    pub fn top3_fall(&self) -> usize {
        self.top3.0.saturating_sub(self.top3.1)
    }
}

/// Where the samples' gold sits in the whole strip, for check 11.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Strip {
    /// Clean samples whose surface was in the first three, or in the strip, with `english` off and
    /// is not with it on.
    pub clean_lost: Vec<String>,
    /// Typo samples whose reading is in the strip, off and on.
    pub typo: (usize, usize),
    pub typo_lost: Vec<String>,
    pub typo_gained: Vec<String>,
    /// Surfaces the strip showed with `english` off that it lacks with it on, other than the
    /// baseline and conversions that keep letters typed as letters, which an English baseline
    /// stands in for.
    pub displaced: Vec<String>,
}

impl Strip {
    pub fn typo_fall(&self) -> usize {
        self.typo.0.saturating_sub(self.typo.1)
    }
}

/// Checks 1, 3, 11 and 12 on one set, decoded with one `final`.
#[derive(Clone, Debug, Serialize)]
pub struct Samples {
    /// Every clean sample whose first surface or `auto_apply` changes.
    pub clean_changed: Vec<Change>,
    pub typo: Typo,
    pub strip: Strip,
    /// Samples whose keys hold a key other than a to z, which the hypothesis never spells, and
    /// whose strip or `auto_apply` changes.
    pub unreached_changed: Vec<String>,
}

impl Samples {
    pub fn check1(&self) -> bool {
        self.clean_changed.is_empty()
    }

    pub fn check3(&self) -> bool {
        self.typo.top1_fall() <= MAX_TYPO_FALL && self.typo.top3_fall() <= MAX_TYPO_FALL
    }

    pub fn check11(&self) -> bool {
        self.strip.clean_lost.is_empty() && self.strip.typo_fall() <= MAX_TYPO_FALL
    }

    pub fn check12(&self) -> bool {
        self.unreached_changed.is_empty()
    }
}

/// Both decodes of one set: committed (final=true), as `eval` scores them, and as typed so far
/// (final=false), as the strip shows them while typing.
#[derive(Clone, Debug, Serialize)]
pub struct Decodes {
    pub committed: Samples,
    pub typing: Samples,
}

impl Decodes {
    /// Checks 1 and 3 on the committed decodes.
    pub fn check1(&self) -> bool {
        self.committed.check1()
    }

    pub fn check3(&self) -> bool {
        self.committed.check3()
    }

    /// Checks 1 and 3 on the decodes as typed so far, and the strip of both.
    pub fn check11(&self) -> bool {
        self.typing.check1()
            && self.typing.check3()
            && self.committed.check11()
            && self.typing.check11()
    }

    pub fn check12(&self) -> bool {
        self.committed.check12() && self.typing.check12()
    }

    pub fn passes(&self) -> bool {
        self.check1() && self.check3() && self.check11() && self.check12()
    }
}

pub fn decodes(off: (&[Outcome], &[Outcome]), on: (&[Outcome], &[Outcome])) -> Decodes {
    Decodes {
        committed: samples(off.0, on.0),
        typing: samples(off.1, on.1),
    }
}

fn has_letters(text: &str) -> bool {
    text.bytes().any(|b| b.is_ascii_lowercase())
}

pub fn samples(off: &[Outcome], on: &[Outcome]) -> Samples {
    let mut clean_changed = Vec::new();
    let mut typo = Typo::default();
    let mut strip = Strip::default();
    let mut unreached_changed = Vec::new();
    for (a, b) in off.iter().zip(on) {
        let s = a.sample;
        assert_eq!(s.id, b.sample.id);
        let reached = s.keys.iter().all(|k| k.key.is_ascii_lowercase());
        if !reached && (a.surfaces != b.surfaces || a.auto_apply != b.auto_apply) {
            unreached_changed.push(s.id.clone());
        }
        for surface in &a.surfaces {
            if !b.surfaces.contains(surface)
                && a.baseline_surface.as_ref() != Some(surface)
                && !has_letters(surface)
            {
                strip.displaced.push(format!("{}: {surface}", s.id));
            }
        }
        if s.kind == "clean" {
            let at = |o: &Outcome| o.surfaces.iter().position(|x| *x == s.surface);
            let (was, is) = (at(a), at(b));
            let first_three = |p: Option<usize>| p.is_some_and(|p| p < TOP_K);
            if (was.is_some() && is.is_none()) || (first_three(was) && !first_three(is)) {
                strip.clean_lost.push(s.id.clone());
            }
            if a.surfaces.first() != b.surfaces.first() || a.auto_apply != b.auto_apply {
                clean_changed.push(Change {
                    id: s.id.clone(),
                    gold: Some(s.surface.clone()),
                    off: (a.surfaces.first().cloned(), a.auto_apply),
                    on: (b.surfaces.first().cloned(), b.auto_apply),
                });
            }
            continue;
        }
        typo.n += 1;
        let listed = |o: &Outcome| o.readings.contains(&s.reading);
        let hit = (listed(a), listed(b));
        strip.typo.0 += usize::from(hit.0);
        strip.typo.1 += usize::from(hit.1);
        match hit {
            (true, false) => strip.typo_lost.push(s.id.clone()),
            (false, true) => strip.typo_gained.push(s.id.clone()),
            _ => {}
        }
        for (hit, count, lost, gained) in [
            (
                (a.top1(), b.top1()),
                &mut typo.top1,
                &mut typo.top1_lost,
                &mut typo.top1_gained,
            ),
            (
                (a.top3(), b.top3()),
                &mut typo.top3,
                &mut typo.top3_lost,
                &mut typo.top3_gained,
            ),
        ] {
            count.0 += usize::from(hit.0);
            count.1 += usize::from(hit.1);
            match hit {
                (true, false) => lost.push(s.id.clone()),
                (false, true) => gained.push(s.id.clone()),
                _ => {}
            }
        }
        if a.readings.first() != b.readings.first() {
            typo.first_changed.push(Change {
                id: s.id.clone(),
                gold: Some(s.reading.clone()),
                off: (a.readings.first().cloned(), a.auto_apply),
                on: (b.readings.first().cloned(), b.auto_apply),
            });
        }
    }
    Samples {
        clean_changed,
        typo,
        strip,
        unreached_changed,
    }
}

/// Checks 2, 4, 5 and 6 on the cases.
#[derive(Clone, Debug, Serialize)]
pub struct Cases {
    /// Passes of each kind with `english` on.
    pub pass: BTreeMap<String, (usize, usize)>,
    /// Cases that pass with `english` off and fail with it on.
    pub lost: Vec<String>,
    /// must_not_change, incomplete and ambiguous cases from before whose first surface or
    /// `auto_apply` changes.
    pub changed: Vec<Change>,
    /// The cases of the new kinds, and the new ambiguous ones, that fail with `english` on.
    pub failures: Vec<String>,
    /// Surfaces the strip showed with `english` off that it lacks with it on, other than
    /// conversions that keep letters typed as letters.
    pub displaced: Vec<String>,
}

impl Cases {
    fn passed(&self, kind: CaseKind) -> (usize, usize) {
        self.pass.get(kind.name()).copied().unwrap_or_default()
    }

    pub fn check2(&self) -> bool {
        self.lost.is_empty() && self.changed.is_empty()
    }

    pub fn check4(&self) -> bool {
        let (pass, n) = self.passed(CaseKind::English);
        pass == n
    }

    pub fn check5(&self) -> bool {
        self.passed(CaseKind::EnglishTypo).0 >= MIN_ENGLISH_TYPO
    }

    pub fn check6(&self) -> bool {
        let (pass, n) = self.passed(CaseKind::Both);
        pass == n
            && !self
                .failures
                .iter()
                .any(|f| NEW_AMBIGUOUS.contains(&f.as_str()))
    }

    /// What the rule chooses by: english and english_typo passes.
    pub fn english_passes(&self) -> usize {
        self.passed(CaseKind::English).0 + self.passed(CaseKind::EnglishTypo).0
    }
}

pub fn cases(off: &[CaseRow], on: &[CaseRow], on_summary: &Ordered<CaseSummary>) -> Cases {
    let pass = on_summary
        .0
        .iter()
        .map(|(kind, s)| (kind.clone(), (s.pass, s.n)))
        .collect();
    let mut lost = Vec::new();
    let mut changed = Vec::new();
    let mut failures = Vec::new();
    let mut displaced = Vec::new();
    for (a, b) in off.iter().zip(on) {
        assert_eq!(a.id, b.id);
        for surface in &a.surfaces {
            if !b.surfaces.contains(surface) && !has_letters(surface) {
                displaced.push(format!("{}: {surface}", a.id));
            }
        }
        if a.check.pass && !b.check.pass {
            lost.push(a.id.clone());
        }
        let new = NEW_AMBIGUOUS.contains(&a.id.as_str());
        let held = matches!(
            CaseKind::parse(&a.kind),
            Some(CaseKind::MustNotChange | CaseKind::Incomplete | CaseKind::Ambiguous)
        ) && !new;
        if held && (a.surfaces.first() != b.surfaces.first() || a.auto_apply != b.auto_apply) {
            changed.push(Change {
                id: a.id.clone(),
                gold: None,
                off: (a.surfaces.first().cloned(), a.auto_apply),
                on: (b.surfaces.first().cloned(), b.auto_apply),
            });
        }
        let english = matches!(
            CaseKind::parse(&a.kind),
            Some(CaseKind::English | CaseKind::EnglishTypo | CaseKind::Both)
        );
        if (english || new) && !b.check.pass {
            failures.push(b.id.clone());
        }
    }
    Cases {
        pass,
        lost,
        changed,
        failures,
        displaced,
    }
}

/// Checks 1 to 6, 11 and 12 for one setting on the set the rule chooses on.
#[derive(Clone, Debug, Serialize)]
pub struct Scored {
    pub setting: Setting,
    pub samples: Decodes,
    pub cases: Cases,
    pub checks: BTreeMap<&'static str, bool>,
}

impl Scored {
    pub fn new(setting: Setting, samples: Decodes, cases: Cases) -> Scored {
        let checks = BTreeMap::from([
            ("1", samples.check1()),
            ("2", cases.check2()),
            ("3", samples.check3()),
            ("4", cases.check4()),
            ("5", cases.check5()),
            ("6", cases.check6()),
            ("11", samples.check11()),
            ("12", samples.check12()),
        ]);
        Scored {
            setting,
            samples,
            cases,
            checks,
        }
    }

    pub fn passes(&self) -> bool {
        self.checks.values().all(|&ok| ok)
    }
}

/// Check 9: the learning replay (`replay::replay`) with `english` off and on, its picks paired by
/// input and surface.
#[derive(Clone, Debug, Serialize)]
pub struct Replay {
    /// Picks of each kind, and how many of them did not come first, off and on.
    pub off: BTreeMap<&'static str, (usize, usize)>,
    pub on: BTreeMap<&'static str, (usize, usize)>,
    /// Exact picks that both strips show which came first with `english` off and not with it on.
    pub exact_lost: Vec<String>,
    /// Exact picks that only the strip with `english` on shows and that did not come first.
    pub exact_new_missed: Vec<String>,
    /// Exact picks the strip showed with `english` off that it lacks with it on.
    pub exact_gone: Vec<String>,
    pub corrected_missed: Vec<String>,
    /// Corrected picks that both strips show which came first with `english` off and not with it
    /// on; reported only.
    pub corrected_lost: Vec<String>,
    /// English forms of keys the list lacks that did not come first; reported only.
    pub unlisted_missed: Vec<String>,
    /// Whether GitHub for github and Python for python come first the next time.
    pub english_forms: bool,
}

impl Replay {
    pub fn check9(&self) -> bool {
        let (corrected, _) = self.on.get("corrected").copied().unwrap_or_default();
        self.exact_lost.is_empty()
            && self.exact_new_missed.is_empty()
            && self.corrected_missed.len() * 20 <= corrected
            && self.english_forms
    }
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Exact => "exact",
        Kind::Corrected => "corrected",
        Kind::Unlisted => "unlisted",
    }
}

fn tally(picks: &[Replayed]) -> BTreeMap<&'static str, (usize, usize)> {
    let mut tally = BTreeMap::new();
    for pick in picks {
        let entry = tally.entry(kind_name(pick.kind)).or_insert((0, 0));
        entry.0 += 1;
        entry.1 += usize::from(!pick.came_first());
    }
    tally
}

pub fn replay(off: &[Replayed], on: &[Replayed], english_forms: bool) -> Replay {
    let key = |p: &Replayed| (p.id.clone(), p.surface.clone());
    let exact = |picks: &[Replayed]| -> BTreeMap<(String, String), Replayed> {
        picks
            .iter()
            .filter(|p| p.kind == Kind::Exact)
            .map(|p| (key(p), p.clone()))
            .collect()
    };
    let (exact_off, exact_on) = (exact(off), exact(on));
    let came_first_off: std::collections::BTreeSet<(String, String)> = off
        .iter()
        .filter(|p| p.kind == Kind::Corrected && p.came_first())
        .map(key)
        .collect();
    let mut replay = Replay {
        off: tally(off),
        on: tally(on),
        exact_lost: Vec::new(),
        exact_new_missed: Vec::new(),
        exact_gone: Vec::new(),
        corrected_missed: Vec::new(),
        corrected_lost: Vec::new(),
        unlisted_missed: Vec::new(),
        english_forms,
    };
    for (k, pick) in &exact_on {
        match exact_off.get(k) {
            Some(before) if before.came_first() && !pick.came_first() => {
                replay.exact_lost.push(pick.describe());
            }
            None if !pick.came_first() => replay.exact_new_missed.push(pick.describe()),
            _ => {}
        }
    }
    for (k, pick) in &exact_off {
        if !exact_on.contains_key(k) {
            replay
                .exact_gone
                .push(format!("{} #{}: {}", pick.id, pick.index, pick.surface));
        }
    }
    for pick in on.iter().filter(|p| !p.came_first()) {
        match pick.kind {
            Kind::Corrected => {
                if came_first_off.contains(&key(pick)) {
                    replay.corrected_lost.push(pick.describe());
                }
                replay.corrected_missed.push(pick.describe());
            }
            Kind::Unlisted => replay.unlisted_missed.push(pick.describe()),
            Kind::Exact => {}
        }
    }
    replay
}

/// The settings that pass checks 1 to 6, 11 and 12, in the order the rule tries them: the most english and
/// english_typo passes first, ties to the higher `english_cost`, then the higher `english_scale`.
pub fn order(scored: &[Scored]) -> Vec<Setting> {
    let mut passing: Vec<&Scored> = scored.iter().filter(|s| s.passes()).collect();
    passing.sort_by(|a, b| {
        b.cases
            .english_passes()
            .cmp(&a.cases.english_passes())
            .then(b.setting.english_cost.cmp(&a.setting.english_cost))
            .then(b.setting.english_scale.total_cmp(&a.setting.english_scale))
    });
    passing.into_iter().map(|s| s.setting).collect()
}

/// Mean and sample standard deviation.
pub fn mean_sd(values: &[f64]) -> (f64, f64) {
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let var = if values.len() < 2 {
        0.0
    } else {
        values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1.0)
    };
    (mean, var.sqrt())
}

pub fn render(scored: &Scored) -> String {
    let (s, t) = (&scored.samples.committed, &scored.samples.typing);
    let pass = |kind: CaseKind| {
        let (p, n) = scored.cases.passed(kind);
        format!("{p}/{n}")
    };
    let failed: Vec<&str> = scored
        .checks
        .iter()
        .filter(|(_, ok)| !**ok)
        .map(|(k, _)| *k)
        .collect();
    format!(
        "cost {:>5} scale {:>3}: clean changed {:>2}, typo top1 {}→{} top3 {}→{} strip {}→{} first changed {:>2}; typing: clean changed {}, top1 {}→{} top3 {}→{} strip {}→{}; clean out of the strip or first three {}+{}, displaced {}+{}, unreached changed {}+{}; cases lost {} changed {}, english {} english_typo {} both {} must_fix {}{}",
        scored.setting.english_cost,
        scored.setting.english_scale,
        s.clean_changed.len(),
        s.typo.top1.0,
        s.typo.top1.1,
        s.typo.top3.0,
        s.typo.top3.1,
        s.strip.typo.0,
        s.strip.typo.1,
        s.typo.first_changed.len(),
        t.clean_changed.len(),
        t.typo.top1.0,
        t.typo.top1.1,
        t.typo.top3.0,
        t.typo.top3.1,
        t.strip.typo.0,
        t.strip.typo.1,
        s.strip.clean_lost.len(),
        t.strip.clean_lost.len(),
        s.strip.displaced.len(),
        t.strip.displaced.len(),
        s.unreached_changed.len(),
        t.unreached_changed.len(),
        scored.cases.lost.len(),
        scored.cases.changed.len(),
        pass(CaseKind::English),
        pass(CaseKind::EnglishTypo),
        pass(CaseKind::Both),
        pass(CaseKind::MustFix),
        if failed.is_empty() {
            ", passes".to_owned()
        } else {
            format!(", fails {}", failed.join(" "))
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Sample;

    fn passing() -> Samples {
        Samples {
            clean_changed: Vec::new(),
            typo: Typo::default(),
            strip: Strip::default(),
            unreached_changed: Vec::new(),
        }
    }

    fn scored(cost: i64, scale: f64, english: usize, check1: bool) -> Scored {
        let mut committed = passing();
        if !check1 {
            committed.clean_changed.push(Change {
                id: "c".into(),
                gold: None,
                off: (None, false),
                on: (None, true),
            });
        }
        let samples = Decodes {
            committed,
            typing: passing(),
        };
        let cases = Cases {
            pass: BTreeMap::from([
                ("english".to_owned(), (24, 24)),
                ("english_typo".to_owned(), (english, 30)),
                ("both".to_owned(), (18, 18)),
            ]),
            lost: Vec::new(),
            changed: Vec::new(),
            failures: Vec::new(),
            displaced: Vec::new(),
        };
        Scored::new(
            Setting {
                english_cost: cost,
                english_scale: scale,
            },
            samples,
            cases,
        )
    }

    fn sample(id: &str, kind: &str, reading: &str, surface: &str, keys: &str) -> Sample {
        Sample {
            id: id.into(),
            sentence: id.into(),
            split: "dev".into(),
            kind: kind.into(),
            reading: reading.into(),
            surface: surface.into(),
            intended: keys.into(),
            typed: keys.into(),
            error_kinds: Vec::new(),
            edits: Vec::new(),
            keys: typo_ime::keystrokes(keys),
        }
    }

    fn outcome<'a>(sample: &'a Sample, strip: &[(&str, &str)]) -> Outcome<'a> {
        Outcome {
            sample,
            readings: strip.iter().map(|(r, _)| (*r).into()).collect(),
            surfaces: strip.iter().map(|(_, s)| (*s).into()).collect(),
            costs: vec![0; strip.len()],
            corrected: vec![false; strip.len()],
            baseline_reading: strip.first().map(|(r, _)| (*r).into()),
            baseline_surface: strip.first().map(|(_, s)| (*s).into()),
            auto_apply: false,
            ms: 0.0,
            spellings: None,
        }
    }

    #[test]
    fn a_clean_surface_leaving_the_first_three_fails_check_11() {
        let s = sample("c", "clean", "かんじ", "漢字", "kanji");
        let off = [outcome(
            &s,
            &[("かんじ", "幹事"), ("かんし", "監視"), ("かんじ", "漢字")],
        )];
        let on = [outcome(
            &s,
            &[
                ("かんじ", "幹事"),
                ("かんし", "監視"),
                ("kanji", "kanji"),
                ("かんじ", "漢字"),
            ],
        )];
        let compared = samples(&off, &on);
        assert!(compared.check1());
        assert_eq!(compared.strip.clean_lost, ["c"]);
        assert!(!compared.check11());
    }

    #[test]
    fn keys_the_hypothesis_never_spells_must_decode_as_without_it() {
        let s = sample("t", "typo", "らーめん", "ラーメン", "ra-mwn");
        let off = [outcome(&s, &[("らーめん", "ラーメン")])];
        let on = [outcome(
            &s,
            &[("らーめん", "ラーメン"), ("らーむん", "ラームン")],
        )];
        assert_eq!(samples(&off, &on).unreached_changed, ["t"]);
        assert!(samples(&off, &off).check12());
    }

    #[test]
    fn an_exact_pick_lost_against_english_off_fails_check_9() {
        let pick = |id: &str, surface: &str, first: &str| Replayed {
            id: id.into(),
            index: 1,
            surface: surface.into(),
            kind: Kind::Exact,
            first: first.into(),
            before: first.into(),
            fired: None,
        };
        let off = [pick("a", "漢字", "漢字"), pick("b", "幹事", "感じ")];
        let same = replay(&off, &off, true);
        assert!(same.check9());
        let worse = replay(
            &off,
            &[pick("a", "漢字", "kanji"), pick("b", "幹事", "感じ")],
            true,
        );
        assert_eq!(worse.exact_lost.len(), 1);
        assert!(!worse.check9());
        let new = replay(&off, &[pick("c", "GitHub", "github")], true);
        assert_eq!(new.exact_new_missed.len(), 1);
        assert_eq!(new.exact_gone.len(), 2);
        assert!(!new.check9());
    }

    #[test]
    fn orders_passing_settings_by_passes_then_cost_then_scale() {
        let all = [
            scored(3000, 200.0, 25, true),
            scored(6000, 200.0, 22, true),
            scored(6000, 400.0, 22, true),
            scored(8000, 300.0, 22, true),
            scored(10000, 600.0, 29, false),
            scored(4000, 300.0, 19, true),
        ];
        let order: Vec<(i64, f64)> = order(&all)
            .into_iter()
            .map(|s| (s.english_cost, s.english_scale))
            .collect();
        assert_eq!(
            order,
            [(3000, 200.0), (8000, 300.0), (6000, 400.0), (6000, 200.0)]
        );
    }
}
