//! Generator parameters from labeled real taps (docs/experiments.md, Synthetic taps from real
//! ones): the trials of one half of the split by prompt id, each aligned to its prompt's reading
//! in the typist's own spelling.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use typo_ime::romaji::{N_CONTINUATIONS, default_table};

use crate::data::{ERROR_KINDS, Result};
use crate::py;
use crate::synth::{
    FAMILY_NAMES, GenParams, Generator, KindWeights, ROWS, Rng, Spread, family_of, row_of,
};
use crate::trials::{self, Aim, Half, Record};

// The priors, in pseudo-observations. The tail weight's comes from the web page's check (one
// miss of two keys in 131 taps); the rest say how much the old hand-picked values are worth.
const TAIL_PRIOR: (f64, f64) = (2.0, 100.0);
const TAIL_SIGMA_PRIOR: (f64, f64) = (2.0, 1.0);
const ROW_SHRINK: f64 = 10.0;
const KIND_PRIOR_STRENGTH: f64 = 10.0;
const VOWEL_PRIOR_STRENGTH: f64 = 4.0;
const NEIGHBOUR: f64 = 1.6;
const SIMULATED_PER_TAP: usize = 400;

/// One tap whose aimed key the alignment knows, measured from that key's cap center.
#[derive(Clone, Debug)]
pub struct Aimed {
    pub prompt: String,
    pub aimed: char,
    pub landed: char,
    pub dx: f64,
    pub dy: f64,
    pub row: usize,
}

#[derive(Debug, Default)]
pub struct Taps {
    pub trials: usize,
    pub skipped: BTreeMap<String, usize>,
    pub aimed: Vec<Aimed>,
    pub extra: usize,
    pub intended_keys: usize,
    pub vowel_keys: usize,
    pub edits: [usize; 4],
    pub vowel_omissions: usize,
    /// Letters typed and then erased by backspace, or left in no composition, so neither in the
    /// taps nor in the edits.
    pub erased: usize,
    pub backspaces: usize,
    /// Per family of `FAMILY_NAMES`, (Kunrei, Hepburn) spellings.
    pub kunrei: [(usize, usize); 5],
    /// ん before a consonant, then at the end: (single n, nn).
    pub single_n: (usize, usize),
    pub final_single_n: (usize, usize),
}

/// The replayable trials of one half, without those named in `exclude` (by trial or prompt id).
pub fn collect(
    generator: &Generator,
    records: &[Record],
    half: Half,
    exclude: &[String],
) -> Result<Taps> {
    let mut taps = Taps::default();
    for record in records {
        let skip = match trials::half(&record.prompt_id) {
            None => Some("not in the split"),
            Some(h) if h != half => Some("other half"),
            _ if exclude.contains(&record.id) || exclude.contains(&record.prompt_id) => {
                Some("excluded")
            }
            _ => record
                .unreplayable()
                .or_else(|| record.has_shifted_taps().then_some("explicit Latin input")),
        };
        if let Some(reason) = skip {
            *taps.skipped.entry(reason.into()).or_insert(0) += 1;
            continue;
        }
        let sample = trials::sample(record)?;
        let Some(alignment) = trials::align(&sample.typed, &record.reading) else {
            *taps.skipped.entry("no spelling".into()).or_insert(0) += 1;
            continue;
        };
        taps.trials += 1;
        for (key, aim) in sample.keys.iter().zip(&alignment.aims) {
            let aimed = match aim {
                Aim::On(c) | Aim::Off(c) => *c,
                Aim::Extra => {
                    taps.extra += 1;
                    continue;
                }
            };
            let (cx, cy) = generator
                .center(aimed)
                .ok_or_else(|| format!("{}: no key {aimed:?}", record.id))?;
            taps.aimed.push(Aimed {
                prompt: record.prompt_id.clone(),
                aimed,
                landed: key.key,
                dx: key.x.unwrap_or(cx) - cx,
                dy: key.y.unwrap_or(cy) - cy,
                row: row_of(aimed).unwrap_or(1),
            });
        }
        let spelling: Vec<char> = alignment.spelling.chars().collect();
        taps.intended_keys += spelling.len();
        taps.vowel_keys += spelling.iter().filter(|c| "aiueo".contains(**c)).count();
        for edit in &alignment.edits {
            taps.edits[ERROR_KINDS
                .iter()
                .position(|k| *k == edit.kind)
                .unwrap_or(0)] += 1;
            if edit.kind == "omission" && "aiueo".contains(edit.intended.as_str()) {
                taps.vowel_omissions += 1;
            }
        }
        for c in record.compositions.iter().flatten() {
            taps.erased += c.typed.saturating_sub(c.keys);
        }
        taps.erased += record.uncommitted.unwrap_or(0) as usize;
        taps.backspaces += record.backspaces.unwrap_or(0) as usize;
        count_habits(&mut taps, &alignment.spelling);
    }
    Ok(taps)
}

fn count_habits(taps: &mut Taps, spelling: &str) {
    let chunks = default_table().compose(spelling, true).chunks;
    for (i, chunk) in chunks.iter().enumerate() {
        if let Some((family, _, kunrei)) = family_of(&chunk.text) {
            let counts = &mut taps.kunrei[family];
            if chunk.romaji == kunrei {
                counts.0 += 1;
            } else {
                counts.1 += 1;
            }
        }
        if chunk.text != "ん" {
            continue;
        }
        let single = chunk.romaji == "n";
        let count = |c: &mut (usize, usize)| {
            if single {
                c.0 += 1;
            } else {
                c.1 += 1;
            }
        };
        match chunks
            .get(i + 1)
            .and_then(|next| next.romaji.chars().next())
        {
            None => count(&mut taps.final_single_n),
            Some(c) if c.is_ascii_lowercase() && !N_CONTINUATIONS.contains(c) => {
                count(&mut taps.single_n)
            }
            Some(_) => {}
        }
    }
}

/// A two-dimensional Gaussian with independent axes.
fn log_density(dx: f64, dy: f64, sx: f64, sy: f64) -> f64 {
    -0.5 * ((dx / sx).powi(2) + (dy / sy).powi(2)) - (std::f64::consts::TAU * sx * sy).ln()
}

/// Log density of where a tap aimed at the key lands under the generator's tap model, before
/// any hit test.
pub fn log_likelihood(params: &GenParams, tap: &Aimed) -> f64 {
    let s = params.spread(tap.aimed);
    let (dx, dy) = (tap.dx - s.bias_x, tap.dy - s.bias_y);
    let core = (1.0 - params.tail_weight).ln() + log_density(dx, dy, s.sigma_x, s.sigma_y);
    if params.tail_weight <= 0.0 {
        return core;
    }
    let tail =
        params.tail_weight.ln() + log_density(dx, dy, params.tail_sigma_x, params.tail_sigma_y);
    let top = core.max(tail);
    top + ((core - top).exp() + (tail - top).exp()).ln()
}

#[derive(Clone, Debug)]
pub struct TapFit {
    pub pooled: Spread,
    pub rows: [Spread; 3],
    /// Per row, the core taps' weight and their raw (unshrunk) spread.
    pub raw_rows: [(f64, Spread); 3],
    pub tail_weight: f64,
    pub tail_sigma: (f64, f64),
    /// Per tap, the posterior share of the tail.
    pub tail_share: Vec<f64>,
    pub iterations: usize,
}

fn weighted(values: impl Iterator<Item = (f64, f64)>) -> (f64, f64) {
    values.fold((0.0, 0.0), |(w, s), (wi, v)| (w + wi, s + wi * v))
}

fn median(mut v: Vec<f64>) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    let m = v.len() / 2;
    if v.len() % 2 == 1 {
        v[m]
    } else {
        (v[m - 1] + v[m]) / 2.0
    }
}

/// Maximum a posteriori EM for a core Gaussian per row, shrunk toward the pooled core, and one
/// broad Gaussian around the same point that every row shares.
pub fn fit_taps(taps: &[Aimed]) -> TapFit {
    let n = taps.len() as f64;
    let robust = |values: Vec<f64>| {
        let m = median(values.clone());
        let mad = median(values.iter().map(|v| (v - m).abs()).collect());
        (m, (1.4826 * mad).max(0.05))
    };
    let init = |row: Option<usize>| {
        let pick = |f: fn(&Aimed) -> f64| {
            taps.iter()
                .filter(|t| row.is_none_or(|r| t.row == r))
                .map(f)
                .collect::<Vec<_>>()
        };
        let (bias_x, sigma_x) = robust(pick(|t| t.dx));
        let (bias_y, sigma_y) = robust(pick(|t| t.dy));
        Spread {
            bias_x,
            bias_y,
            sigma_x,
            sigma_y,
        }
    };
    let mut pooled = init(None);
    let mut rows = [0, 1, 2].map(|r| {
        if taps.iter().any(|t| t.row == r) {
            init(Some(r))
        } else {
            pooled
        }
    });
    let mut raw_rows = [(0.0, pooled); 3];
    let (mut w, mut tail): (f64, (f64, f64)) = (0.01, (1.0, 1.0));
    let mut share = vec![0.0; taps.len()];
    let mut iterations = 0;
    while iterations < 5000 {
        iterations += 1;
        for (t, r) in taps.iter().zip(share.iter_mut()) {
            let s = rows[t.row];
            let (dx, dy) = (t.dx - s.bias_x, t.dy - s.bias_y);
            let core = (1.0 - w).ln() + log_density(dx, dy, s.sigma_x, s.sigma_y);
            let broad = w.ln() + log_density(dx, dy, tail.0, tail.1);
            *r = 1.0 / (1.0 + (core - broad).exp());
        }
        let core_taps = || {
            taps.iter()
                .zip(&share)
                .map(|(t, r)| (t, 1.0 - r, rows[t.row]))
        };
        let (cw, sx) = weighted(core_taps().map(|(t, c, _)| (c, t.dx)));
        let (_, sy) = weighted(core_taps().map(|(t, c, _)| (c, t.dy)));
        let (_, vx) = weighted(core_taps().map(|(t, c, s)| (c, (t.dx - s.bias_x).powi(2))));
        let (_, vy) = weighted(core_taps().map(|(t, c, s)| (c, (t.dy - s.bias_y).powi(2))));
        let next_pooled = Spread {
            bias_x: sx / cw,
            bias_y: sy / cw,
            sigma_x: (vx / cw).sqrt(),
            sigma_y: (vy / cw).sqrt(),
        };
        let mut next_rows = rows;
        for (r, next) in next_rows.iter_mut().enumerate() {
            let in_row = || core_taps().filter(move |(t, _, _)| t.row == r);
            let (nw, mx) = weighted(in_row().map(|(t, c, _)| (c, t.dx)));
            let (_, my) = weighted(in_row().map(|(t, c, _)| (c, t.dy)));
            let bias_x = (mx + ROW_SHRINK * next_pooled.bias_x) / (nw + ROW_SHRINK);
            let bias_y = (my + ROW_SHRINK * next_pooled.bias_y) / (nw + ROW_SHRINK);
            let (_, qx) = weighted(in_row().map(|(t, c, _)| (c, (t.dx - bias_x).powi(2))));
            let (_, qy) = weighted(in_row().map(|(t, c, _)| (c, (t.dy - bias_y).powi(2))));
            let shrink = |q: f64, pooled: f64| {
                ((q + ROW_SHRINK * pooled * pooled) / (nw + ROW_SHRINK)).sqrt()
            };
            *next = Spread {
                bias_x,
                bias_y,
                sigma_x: shrink(qx, next_pooled.sigma_x),
                sigma_y: shrink(qy, next_pooled.sigma_y),
            };
            if nw > 0.0 {
                let (rx, ry) = (mx / nw, my / nw);
                let (_, ux) = weighted(in_row().map(|(t, c, _)| (c, (t.dx - rx).powi(2))));
                let (_, uy) = weighted(in_row().map(|(t, c, _)| (c, (t.dy - ry).powi(2))));
                raw_rows[r] = (
                    nw,
                    Spread {
                        bias_x: rx,
                        bias_y: ry,
                        sigma_x: (ux / nw).sqrt(),
                        sigma_y: (uy / nw).sqrt(),
                    },
                );
            }
        }
        let tail_taps: f64 = share.iter().sum();
        let next_w = (tail_taps + TAIL_PRIOR.0 - 1.0) / (n + TAIL_PRIOR.0 + TAIL_PRIOR.1 - 2.0);
        let spread_of = |f: fn(&Aimed, &Spread) -> f64| {
            let (_, q) = weighted(
                taps.iter()
                    .zip(&share)
                    .map(|(t, r)| (*r, f(t, &rows[t.row]))),
            );
            ((q + TAIL_SIGMA_PRIOR.0 * TAIL_SIGMA_PRIOR.1.powi(2))
                / (tail_taps + TAIL_SIGMA_PRIOR.0))
                .sqrt()
        };
        let next_tail = (
            spread_of(|t, s| (t.dx - s.bias_x).powi(2)),
            spread_of(|t, s| (t.dy - s.bias_y).powi(2)),
        );
        let mut deltas = vec![next_w - w, next_tail.0 - tail.0, next_tail.1 - tail.1];
        for (a, b) in next_rows
            .iter()
            .chain([&next_pooled])
            .zip(rows.iter().chain([&pooled]))
        {
            deltas.extend([
                a.bias_x - b.bias_x,
                a.bias_y - b.bias_y,
                a.sigma_x - b.sigma_x,
                a.sigma_y - b.sigma_y,
            ]);
        }
        let change = deltas.iter().fold(0.0f64, |m, d| m.max(d.abs()));
        (w, tail, pooled, rows) = (next_w, next_tail, next_pooled, next_rows);
        if change < 1e-12 {
            break;
        }
    }
    TapFit {
        pooled,
        rows,
        raw_rows,
        tail_weight: w,
        tail_sigma: tail,
        tail_share: share,
        iterations,
    }
}

/// Taps that landed on another key than the one aimed at, as "aimed>landed" with their offsets
/// from the aimed key.
fn landed_elsewhere(taps: &[Aimed]) -> BTreeMap<String, Vec<[f64; 2]>> {
    let mut pairs: BTreeMap<String, Vec<[f64; 2]>> = BTreeMap::new();
    for t in taps.iter().filter(|t| t.aimed != t.landed) {
        pairs
            .entry(format!("{}>{}", t.aimed, t.landed))
            .or_default()
            .push([py::round(t.dx, 2), py::round(t.dy, 2)]);
    }
    pairs
}

/// Posterior mean and sd of each share under a Dirichlet prior of `strength` pseudo-counts
/// spread as `prior`.
fn dirichlet(counts: &[usize], prior: &[f64], strength: f64) -> Vec<(f64, f64)> {
    let total = counts.iter().sum::<usize>() as f64 + strength;
    let prior_total: f64 = prior.iter().sum();
    counts
        .iter()
        .zip(prior)
        .map(|(&c, &p)| {
            let mean = (c as f64 + strength * p / prior_total) / total;
            (mean, (mean * (1.0 - mean) / (total + 1.0)).sqrt())
        })
        .collect()
}

/// Mean and sd of a Beta(a, b).
fn beta(a: f64, b: f64) -> (f64, f64) {
    let mean = a / (a + b);
    (mean, (mean * (1.0 - mean) / (a + b + 1.0)).sqrt())
}

/// How taps drawn from a generator's tap model at the same aimed keys compare with real ones: the
/// share that lands on another letter, the share of those on a neighbour of the aimed key, the
/// share lost to a key that is not a letter, and the sd of the taps that stay on their key.
#[derive(Clone, Copy, Debug)]
pub struct Landing {
    pub taps: usize,
    pub off: f64,
    pub off_neighbour: f64,
    pub lost: f64,
    pub on_mean: (f64, f64),
    pub on_sd: (f64, f64),
}

impl Landing {
    fn json(&self) -> Value {
        json!({
            "taps": self.taps,
            "off": round(self.off),
            "off_neighbour": round(self.off_neighbour),
            "lost": round(self.lost),
            "on_mean": [round(self.on_mean.0), round(self.on_mean.1)],
            "on_sd": [round(self.on_sd.0), round(self.on_sd.1)],
        })
    }
}

fn landing(generator: &Generator, points: &[(char, char, f64, f64)], lost: usize) -> Landing {
    let near = |a: char, b: char| {
        let (p, q) = (generator.center(a).unwrap(), generator.center(b).unwrap());
        (p.0 - q.0).hypot(p.1 - q.1) <= NEIGHBOUR
    };
    let on: Vec<(f64, f64)> = points
        .iter()
        .filter(|(a, l, _, _)| a == l)
        .map(|&(_, _, dx, dy)| (dx, dy))
        .collect();
    let off: Vec<_> = points.iter().filter(|(a, l, _, _)| a != l).collect();
    let n = on.len() as f64;
    let mean = (
        on.iter().map(|p| p.0).sum::<f64>() / n,
        on.iter().map(|p| p.1).sum::<f64>() / n,
    );
    let sd = (
        (on.iter().map(|p| (p.0 - mean.0).powi(2)).sum::<f64>() / n).sqrt(),
        (on.iter().map(|p| (p.1 - mean.1).powi(2)).sum::<f64>() / n).sqrt(),
    );
    Landing {
        taps: points.len(),
        off: off.len() as f64 / points.len() as f64,
        off_neighbour: if off.is_empty() {
            f64::NAN
        } else {
            off.iter().filter(|(a, l, _, _)| near(*a, *l)).count() as f64 / off.len() as f64
        },
        lost: lost as f64 / (points.len() + lost) as f64,
        on_mean: mean,
        on_sd: sd,
    }
}

pub fn observed(generator: &Generator, taps: &[Aimed]) -> Landing {
    let points: Vec<_> = taps
        .iter()
        .map(|t| (t.aimed, t.landed, t.dx, t.dy))
        .collect();
    landing(generator, &points, 0)
}

pub fn simulated(generator: &Generator, taps: &[Aimed], seed: u64) -> Landing {
    let mut rng = Rng::new(seed);
    let mut points = Vec::new();
    let mut lost = 0;
    for t in taps {
        let (cx, cy) = generator.center(t.aimed).unwrap();
        for _ in 0..SIMULATED_PER_TAP {
            let (x, y) = generator.aim(&mut rng, t.aimed);
            match generator.hit(x, y) {
                Some(l) if l.is_ascii_lowercase() || l == t.aimed => {
                    points.push((t.aimed, l, x - cx, y - cy))
                }
                _ => lost += 1,
            }
        }
    }
    landing(generator, &points, lost)
}

fn round(x: f64) -> f64 {
    if x.is_finite() { py::round(x, 4) } else { x }
}

fn spread_json(s: &Spread) -> Value {
    json!({
        "bias_x": round(s.bias_x),
        "bias_y": round(s.bias_y),
        "sigma_x": round(s.sigma_x),
        "sigma_y": round(s.sigma_y),
    })
}

fn rounded(s: &Spread) -> Spread {
    Spread {
        bias_x: round(s.bias_x),
        bias_y: round(s.bias_y),
        sigma_x: round(s.sigma_x),
        sigma_y: round(s.sigma_y),
    }
}

/// The fitted parameters and what they rest on. Spelling habits stay at the old values, so a
/// set built from them differs from the old one in taps and error mix only.
pub fn fit(taps: &Taps) -> Result<(GenParams, Value)> {
    if taps.aimed.is_empty() {
        return Err("no aimed taps to fit".into());
    }
    let old = GenParams::default();
    let tf = fit_taps(&taps.aimed);
    let kinds = dirichlet(&taps.edits, &old.kinds.as_array(), KIND_PRIOR_STRENGTH);
    let errors: usize = taps.edits.iter().sum();
    let consonants = (taps.intended_keys - taps.vowel_keys) as f64;
    let vowels = taps.vowel_keys as f64;
    let omissions = taps.edits[1] as f64;
    let prior_share =
        old.vowel_omission_weight * vowels / (old.vowel_omission_weight * vowels + consonants);
    let share = (taps.vowel_omissions as f64 + VOWEL_PRIOR_STRENGTH * prior_share)
        / (omissions + VOWEL_PRIOR_STRENGTH);
    let vowel_omission_weight = share * consonants / ((1.0 - share) * vowels);
    let params = GenParams {
        core: rounded(&tf.pooled),
        rows: tf.rows.iter().map(rounded).collect(),
        tail_weight: round(tf.tail_weight),
        tail_sigma_x: round(tf.tail_sigma.0),
        tail_sigma_y: round(tf.tail_sigma.1),
        kinds: KindWeights {
            substitution: round(kinds[0].0),
            omission: round(kinds[1].0),
            insertion: round(kinds[2].0),
            transposition: round(kinds[3].0),
        },
        vowel_omission_weight: round(vowel_omission_weight),
        ..old.clone()
    };
    let tail_taps: f64 = tf.tail_share.iter().sum();
    let n = taps.aimed.len() as f64;
    let core_n = n - tail_taps;
    let far: Vec<Value> = taps
        .aimed
        .iter()
        .zip(&tf.tail_share)
        .filter(|(_, r)| **r > 0.5)
        .map(|(t, r)| {
            json!({
                "prompt": t.prompt,
                "aimed": t.aimed.to_string(),
                "landed": t.landed.to_string(),
                "dx": round(t.dx),
                "dy": round(t.dy),
                "tail_share": round(*r),
            })
        })
        .collect();
    let rows: Vec<Value> = (0..3)
        .map(|r| {
            let (weight, raw) = tf.raw_rows[r];
            json!({
                "row": ROWS[r],
                "core_taps": round(weight),
                "raw": spread_json(&raw),
                "se_bias_xy": [round(raw.sigma_x / weight.sqrt()), round(raw.sigma_y / weight.sqrt())],
                "shrunk": spread_json(&tf.rows[r]),
            })
        })
        .collect();
    let rate = beta(
        0.5 + errors as f64,
        0.5 + (taps.intended_keys - errors) as f64,
    );
    let habit = |(yes, no): (usize, usize)| json!({"count": [yes, no], "share": if yes + no == 0 { Value::Null } else { json!(round(yes as f64 / (yes + no) as f64)) }});
    let generator = Generator::new(params.clone());
    let diagnostics = json!({
        "trials": taps.trials,
        "skipped": taps.skipped,
        "aimed_taps": taps.aimed.len(),
        "extra_taps": taps.extra,
        "intended_keys": taps.intended_keys,
        "em_iterations": tf.iterations,
        "core": {
            "pooled": spread_json(&tf.pooled),
            "core_taps": round(core_n),
            "se_bias_xy": [round(tf.pooled.sigma_x / core_n.sqrt()), round(tf.pooled.sigma_y / core_n.sqrt())],
            "se_sigma_xy": [round(tf.pooled.sigma_x / (2.0 * core_n).sqrt()), round(tf.pooled.sigma_y / (2.0 * core_n).sqrt())],
        },
        "rows": rows,
        "row_shrink_taps": ROW_SHRINK,
        "tail": {
            "weight": round(tf.tail_weight),
            "weight_sd": round(beta(tail_taps + TAIL_PRIOR.0, n - tail_taps + TAIL_PRIOR.1).1),
            "sigma_xy": [round(tf.tail_sigma.0), round(tf.tail_sigma.1)],
            "expected_taps": round(tail_taps),
            "prior_beta": [TAIL_PRIOR.0, TAIL_PRIOR.1],
            "prior_sigma": {"taps": TAIL_SIGMA_PRIOR.0, "sigma": TAIL_SIGMA_PRIOR.1},
            "taps_mostly_tail": far,
        },
        "errors": {
            "counts": ERROR_KINDS.iter().zip(taps.edits).map(|(k, c)| (k.to_string(), json!(c))).collect::<serde_json::Map<_, _>>(),
            "per_key": {"mean": round(rate.0), "sd": round(rate.1), "prior": "Jeffreys"},
            "kinds": ERROR_KINDS.iter().zip(&kinds).map(|(k, (m, s))| (k.to_string(), json!({"mean": round(*m), "sd": round(*s)}))).collect::<serde_json::Map<_, _>>(),
            "kind_prior": "the old weights",
            "kind_prior_strength": KIND_PRIOR_STRENGTH,
            "landed_elsewhere": landed_elsewhere(&taps.aimed),
            "vowel_omissions": taps.vowel_omissions,
            "vowel_prior_strength": VOWEL_PRIOR_STRENGTH,
            "erased_letters": taps.erased,
            "backspaces": taps.backspaces,
        },
        "spelling_observed_not_used": {
            "kunrei": FAMILY_NAMES.iter().zip(taps.kunrei).map(|(f, c)| (f.to_string(), habit(c))).collect::<serde_json::Map<_, _>>(),
            "single_n_before_consonant": habit(taps.single_n),
            "final_single_n": habit(taps.final_single_n),
        },
        "landing": {
            "observed": observed(&generator, &taps.aimed).json(),
            "fitted": simulated(&generator, &taps.aimed, 1).json(),
            "old": simulated(&Generator::new(old), &taps.aimed, 1).json(),
        },
    });
    Ok((params, diagnostics))
}

/// Held-half taps scored under each generator: mean log likelihood per aimed tap, and where
/// simulated taps at the same keys land against where the real ones did.
pub fn check(taps: &Taps, models: &[(String, GenParams)]) -> Value {
    let base = Generator::new(GenParams::default());
    let n = taps.aimed.len() as f64;
    let rows: Vec<Value> = models
        .iter()
        .map(|(name, params)| {
            let generator = Generator::new(params.clone());
            let ll: f64 = taps
                .aimed
                .iter()
                .map(|t| log_likelihood(params, t))
                .sum::<f64>()
                / n;
            json!({
                "model": name,
                "log_likelihood_per_tap": round(ll),
                "landing": simulated(&generator, &taps.aimed, 2).json(),
            })
        })
        .collect();
    json!({
        "trials": taps.trials,
        "skipped": taps.skipped,
        "aimed_taps": taps.aimed.len(),
        "extra_taps": taps.extra,
        "intended_keys": taps.intended_keys,
        "errors": ERROR_KINDS.iter().zip(taps.edits).map(|(k, c)| (k.to_string(), json!(c))).collect::<serde_json::Map<_, _>>(),
        "erased_letters": taps.erased,
        "observed": observed(&base, &taps.aimed).json(),
        "models": rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `uncommitted` adds exactly its letters to the erased count, and a record without it
    /// counts as before.
    #[test]
    fn letters_in_no_composition_count_as_erased() {
        let generator = Generator::new(GenParams::default());
        let erased = |extra: &str| {
            let line = format!(
                r#"{{"id":"t","prompt_id":"p001","prompt":"か","reading":"か","keyboard":"typo","mode":"fix","backspaces":3{extra},"taps":[{{"key":"k","x":4.0,"y":2.0}},{{"key":"a","x":4.9,"y":2.55}}],"layout":{{"name":"iphone-390-ios27","version":3}},"compositions":[{{"text":"か","end":"enter","candidate":null,"keys":2,"typed":3,"whole":true}}]}}"#
            );
            let record: Record = serde_json::from_str(&line).unwrap();
            let taps = collect(&generator, &[record], Half::Fit, &[]).unwrap();
            assert_eq!(taps.trials, 1);
            taps.erased
        };
        assert_eq!(erased(""), 1);
        assert_eq!(erased(r#","uncommitted":2"#), 3);
    }

    #[test]
    fn em_finds_a_planted_tail() {
        let g = Generator::new(GenParams {
            core: Spread {
                bias_x: 0.05,
                bias_y: -0.1,
                sigma_x: 0.2,
                sigma_y: 0.22,
            },
            tail_weight: 0.05,
            tail_sigma_x: 1.0,
            tail_sigma_y: 1.0,
            ..GenParams::default()
        });
        let mut rng = Rng::new(3);
        let taps: Vec<Aimed> = (0..4000)
            .map(|i| {
                let key = ['e', 'g', 'n'][i % 3];
                let (x, y) = g.aim(&mut rng, key);
                let (cx, cy) = g.center(key).unwrap();
                Aimed {
                    prompt: String::new(),
                    aimed: key,
                    landed: key,
                    dx: x - cx,
                    dy: y - cy,
                    row: row_of(key).unwrap(),
                }
            })
            .collect();
        let fit = fit_taps(&taps);
        assert!((fit.pooled.sigma_x - 0.2).abs() < 0.015, "{fit:?}");
        assert!((fit.pooled.sigma_y - 0.22).abs() < 0.015, "{fit:?}");
        assert!((fit.pooled.bias_y + 0.1).abs() < 0.015, "{fit:?}");
        assert!((fit.tail_weight - 0.05).abs() < 0.015, "{fit:?}");
        assert!((fit.tail_sigma.0 - 1.0).abs() < 0.2, "{fit:?}");
    }

    /// A digit typed inside a composition is never taken for a letter tap, and the trial it is in
    /// is skipped rather than stopping the fit.
    #[test]
    fn a_trial_with_a_digit_typed_or_erased_is_skipped() {
        let tap = |key: &str, x: f64| {
            format!(r#"{{"key":"{key}","x":{x},"y":3.2,"t":0,"down_t":null,"up_t":0}}"#)
        };
        let line = format!(
            r#"{{"id":"t","prompt_id":"p001","prompt":"か2","reading":"か2","keyboard":"typo","mode":"fix","taps":[{},{},{}],"layout":{{"name":"iphone-390-ios27","version":3}},"compositions":[{{"text":"か2","end":"enter","candidate":null,"keys":3,"typed":3,"backspaces":0,"whole":true}}]}}"#,
            tap("k", 7.9),
            tap("a", 0.6),
            tap("2", 1.6)
        );
        let record: Record = serde_json::from_str(&line).unwrap();
        // 2, backspace, k, a: the digit is gone from the taps, and its press is not an erased
        // letter.
        let erased = format!(
            r#"{{"id":"e","prompt_id":"p001","prompt":"か","reading":"か","keyboard":"typo","mode":"fix","backspaces":1,"off_page_keys":1,"taps":[{},{}],"layout":{{"name":"iphone-390-ios27","version":3}},"compositions":[{{"text":"か","end":"enter","candidate":null,"keys":2,"typed":3,"backspaces":1,"whole":true}}]}}"#,
            tap("k", 7.9),
            tap("a", 0.6)
        );
        let erased: Record = serde_json::from_str(&erased).unwrap();
        let g = Generator::new(GenParams::default());
        let taps = collect(&g, &[record, erased], Half::Fit, &[]).unwrap();
        assert_eq!(taps.trials, 0);
        assert!(taps.aimed.is_empty());
        assert_eq!((taps.erased, taps.backspaces), (0, 0));
        assert_eq!(taps.skipped.get("keys off the letter page"), Some(&2));
    }

    #[test]
    fn a_dirichlet_with_no_counts_is_its_prior() {
        let shares = dirichlet(&[0, 0], &[0.75, 0.25], 4.0);
        assert!((shares[0].0 - 0.75).abs() < 1e-12);
        let shares = dirichlet(&[6, 0], &[0.5, 0.5], 4.0);
        assert!((shares[0].0 - 0.8).abs() < 1e-12);
    }
}
