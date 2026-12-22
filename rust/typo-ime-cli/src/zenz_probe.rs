//! What zenz costs on the phone ("Zenz on the phone" in docs/experiments.md). The ZenzProbe app
//! links this crate's library as a static library for `zenz_probe_run`; the keyboard never does.
//! The candidate pools come from the Mac (`typo-ime rescore --bench --pools-out`), so the phone
//! needs neither the decoder's dictionary nor the evaluation set, and each pool carries the Mac's
//! scores and token ids, which another runtime can be checked against.

use std::ffi::{CStr, CString, c_char};
use std::path::Path;
use std::time::Instant;

use llama_cpp_2::list_llama_ggml_backend_devices;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::data::Result;
use crate::rescore::{Entry, Input, Scorer as _};
use crate::zenz::{self, Zenz};

#[derive(Serialize, Deserialize)]
pub struct Fixture {
    pub model: String,
    pub pools: Vec<Pool>,
}

#[derive(Serialize, Deserialize)]
pub struct Pool {
    pub reading: String,
    pub prompt: Vec<i32>,
    pub candidates: Vec<Candidate>,
}

#[derive(Serialize, Deserialize)]
pub struct Candidate {
    pub surface: String,
    /// The surface's tokens and the end-of-sequence token.
    pub tokens: Vec<i32>,
    /// Among the decoder's first eight candidates.
    pub top8: bool,
    /// log P(tokens | prompt) on the Mac's CPU.
    pub score: f64,
}

/// The pools of `inputs` with zenz's tokens and scores, for the probe.
pub fn fixture(zenz: &mut Zenz, model: &str, inputs: &[Input]) -> Result<Fixture> {
    let mut pools = Vec::new();
    for input in inputs {
        let scores = zenz.score(&input.reading, &input.pool)?;
        pools.push(Pool {
            reading: input.reading.clone(),
            prompt: zenz
                .prompt_tokens(&input.reading)
                .iter()
                .map(|t| t.0)
                .collect(),
            candidates: input
                .pool
                .iter()
                .zip(scores)
                .map(|(e, score)| Candidate {
                    surface: e.surface.clone(),
                    tokens: zenz
                        .surface_tokens(&e.surface)
                        .iter()
                        .map(|t| t.0)
                        .collect(),
                    top8: e.rank.is_some_and(|r| r < 8),
                    score,
                })
                .collect(),
        });
    }
    Ok(Fixture {
        model: model.into(),
        pools,
    })
}

#[derive(Deserialize)]
#[serde(default)]
struct Options {
    threads: i32,
    gpu: bool,
    batched: bool,
    n_ctx: u32,
    n_ubatch: Option<u32>,
    max_pools: Option<usize>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            threads: 1,
            gpu: false,
            batched: false,
            n_ctx: 256,
            n_ubatch: None,
            max_pools: None,
        }
    }
}

fn memory() -> Value {
    let mib = |b: u64| (b as f64 / 1048576.0 * 10.0).round() / 10.0;
    typo_ime::memory::footprint().map_or(Value::Null, |f| {
        json!({
            "phys_footprint": mib(f.phys_footprint),
            "peak": mib(f.peak),
            "limit_remaining": mib(f.limit_remaining),
            "internal": mib(f.internal),
            "external": mib(f.external),
            "resident": mib(f.resident),
            "graphics": mib(f.graphics),
            "graphics_nofootprint": mib(f.graphics_nofootprint),
            "neural": mib(f.neural),
            "neural_nofootprint": mib(f.neural_nofootprint),
        })
    })
}

fn summary(ms: &mut [f64], entries: usize) -> Value {
    ms.sort_by(f64::total_cmp);
    let at = |q: f64| ms[((ms.len() - 1) as f64 * q).round() as usize];
    json!({
        "pools": ms.len(),
        "entries_per_pool": entries as f64 / ms.len() as f64,
        "p50_ms": at(0.5),
        "p95_ms": at(0.95),
        "max_ms": ms[ms.len() - 1],
    })
}

/// The index of the top8 candidate that scores highest.
fn best_top8(candidates: &[Candidate], score: impl Fn(usize) -> f64) -> Option<usize> {
    (0..candidates.len())
        .filter(|&i| candidates[i].top8)
        .max_by(|&a, &b| score(a).total_cmp(&score(b)))
}

/// How far scores are from the Mac's, against the rule's check 2.
fn agreement(diffs: &mut [f64], same_best: usize, pools: usize) -> Value {
    diffs.sort_by(f64::total_cmp);
    json!({
        "median_abs_diff": diffs[diffs.len() / 2],
        "max_abs_diff": diffs[diffs.len() - 1],
        "same_best_top8": same_best,
        "pools": pools,
    })
}

fn run(model: &Path, pools: &Path, options: &Options) -> Result<Value> {
    let fixture: Fixture = serde_json::from_slice(&std::fs::read(pools)?)?;
    let take = options.max_pools.unwrap_or(usize::MAX);
    let inputs: Vec<(&str, Vec<Entry>)> = fixture
        .pools
        .iter()
        .take(take)
        .map(|p| {
            let entries = p
                .candidates
                .iter()
                .map(|c| Entry {
                    surface: c.surface.clone(),
                    words: Vec::new(),
                    delta: 0,
                    rank: c.top8.then_some(0),
                })
                .collect();
            (p.reading.as_str(), entries)
        })
        .collect();
    if !options.gpu {
        // ggml otherwise initializes Metal even when no layer goes to it, and its buffers land
        // in the CPU run's footprint (about 42 MB on the Mac).
        // SAFETY: one configuration per process, before llama.cpp starts any thread.
        unsafe { std::env::set_var("GGML_METAL_DEVICES", "0") };
    }
    let before = memory();
    let t = Instant::now();
    let mut zenz = Zenz::open(
        model,
        &zenz::Options {
            threads: options.threads,
            n_ctx: options.n_ctx,
            n_ubatch: options.n_ubatch,
            batched: options.batched,
            gpu: options.gpu,
        },
    )?;
    let open_ms = t.elapsed().as_secs_f64() * 1000.0;
    let opened = memory();
    let top8 = |pool: &[Entry]| -> Vec<Entry> {
        pool.iter().filter(|e| e.rank.is_some()).cloned().collect()
    };
    let t = Instant::now();
    zenz.score(inputs[0].0, &top8(&inputs[0].1))?;
    let first_ms = t.elapsed().as_secs_f64() * 1000.0;
    let first = memory();
    let mut runs = serde_json::Map::new();
    let mut diffs = Vec::new();
    let mut same_best = 0;
    for (label, whole) in [("top8", false), ("pool", true)] {
        let mut ms = Vec::new();
        let mut entries = 0;
        for ((reading, pool), expected) in inputs.iter().zip(&fixture.pools) {
            let pool = if whole { pool.clone() } else { top8(pool) };
            entries += pool.len();
            let t = Instant::now();
            let scores = zenz.score(reading, &pool)?;
            ms.push(t.elapsed().as_secs_f64() * 1000.0);
            if whole {
                for (s, c) in scores.iter().zip(&expected.candidates) {
                    diffs.push((s - c.score).abs());
                }
                same_best += usize::from(
                    best_top8(&expected.candidates, |i| scores[i])
                        == best_top8(&expected.candidates, |i| expected.candidates[i].score),
                );
            }
        }
        runs.insert(label.into(), summary(&mut ms, entries));
    }
    let devices: Vec<String> = list_llama_ggml_backend_devices()
        .into_iter()
        .map(|d| format!("{} ({})", d.name, d.description))
        .collect();
    Ok(json!({
        "runtime": if options.gpu { "llama.cpp metal" } else { "llama.cpp cpu" },
        "model": fixture.model,
        "threads": options.threads,
        // llama-cpp-sys-2 passes it to cmake; OFF keeps the CPU's weights in the mapped file.
        "repack": option_env!("GGML_CPU_REPACK") != Some("OFF"),
        "batched": options.batched,
        "n_ctx": options.n_ctx,
        "devices": devices,
        "open_ms": open_ms,
        "first_pool_ms": first_ms,
        "memory": {"before": before, "opened": opened, "first_pool": first, "end": memory()},
        "top8": runs["top8"],
        "pool": runs["pool"],
        "agreement": agreement(&mut diffs, same_best, inputs.len()),
    }))
}

/// Opens the GGUF file at `model`, scores the pools of the fixture at `pools` and returns a JSON
/// report, or `{"error": …}`; free it with `zenz_probe_free`. `options` is JSON: threads, gpu,
/// batched, n_ctx, n_ubatch and max_pools, each optional. Once per process: llama.cpp's backend
/// initializes only once, and the model stays loaded.
///
/// # Safety
/// The three arguments must be NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zenz_probe_run(
    model: *const c_char,
    pools: *const c_char,
    options: *const c_char,
) -> *mut c_char {
    let arg = |p: *const c_char| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    let (model, pools, options) = (arg(model), arg(pools), arg(options));
    let report = std::panic::catch_unwind(|| -> Result<Value> {
        let options: Options = serde_json::from_str(&options)?;
        run(Path::new(&model), Path::new(&pools), &options)
    })
    .unwrap_or_else(|_| Err("panicked".into()))
    .unwrap_or_else(|e| json!({ "error": e.to_string() }));
    CString::new(report.to_string()).map_or(std::ptr::null_mut(), CString::into_raw)
}

/// The process's memory now, in MiB, as the reports give it; free it with `zenz_probe_free`.
#[unsafe(no_mangle)]
pub extern "C" fn zenz_probe_memory() -> *mut c_char {
    CString::new(memory().to_string()).map_or(std::ptr::null_mut(), CString::into_raw)
}

/// # Safety
/// `report` must come from `zenz_probe_run` or `zenz_probe_memory` and not be used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zenz_probe_free(report: *mut c_char) {
    if !report.is_null() {
        drop(unsafe { CString::from_raw(report) });
    }
}
