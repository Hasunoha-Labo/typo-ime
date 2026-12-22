use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{self, ExitCode};
use std::time::{SystemTime, UNIX_EPOCH};

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use typo_ime::lexicon::{CORE_COST, MAX_ENTRIES_PER_READING};
use typo_ime::{Decoder, DecoderParams, keystrokes};
use typo_ime_cli::data::{self, CaseKind, Result};
use typo_ime_cli::eval::{self, CaseSummary, Ordered, Scored, Summary};
use typo_ime_cli::synth::{self, GenParams, Generator};
use typo_ime_cli::trials::Half;
use typo_ime_cli::{
    context, corpus, english, fit, ios, notices, parity, prose, py, replay, rerank, rescore, trials,
};

#[derive(Parser)]
#[command(
    name = "typo-ime",
    about = "Typo-tolerant romaji decoder: tools around it"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Decode romaji typed with no tap points and print what a normal IME and the decoder make of it.
    Decode {
        keys: Vec<String>,
        /// Treat the keys as still being typed.
        #[arg(long)]
        partial: bool,
        #[arg(long, default_value_t = 8)]
        limit: usize,
        /// Also print the candidates the keyboard's open list adds after them, with at most this
        /// many beyond every spelling of a reading typed as it is or of the first candidate's. When
        /// the keys as still typed leave an n waiting, those of the keys read in full come first.
        #[arg(long, default_value_t = 0)]
        more: usize,
        /// Decode the keys after committing what this romaji converts to, with left_context on.
        #[arg(long, value_name = "ROMAJI")]
        after: Option<String>,
        /// JSON object of DecoderParams fields.
        #[arg(long, default_value = "{}")]
        params: String,
    },
    /// Build data/lexicon/mozc.tlex from the Mozc dictionary in data/mozc.
    BuildLexicon {
        #[arg(long)]
        mozc: Option<PathBuf>,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Build the character n-gram the decoder reranks conversions with (data/ngram/), from the
    /// pinned Tatoeba export, without the sentences equal to an evaluation or prompt sentence.
    BuildNgram {
        /// Tatoeba's jpn_sentences.tsv, decompressed; its SHA-256 must be the pinned one.
        #[arg(long)]
        corpus: Option<PathBuf>,
        #[arg(long)]
        out: Option<PathBuf>,
        /// Also leave out every sentence that holds an evaluation or prompt sentence.
        #[arg(long)]
        exclude_within: bool,
        #[arg(long, default_value_t = 5)]
        order: usize,
        /// Drop n-grams of two characters or more counted fewer times than this.
        #[arg(long, default_value_t = 1)]
        min: u32,
        /// Compare the built table with the rescoring prototype's model counted in memory from
        /// this file of one sentence per line (`cut -f3` of the corpus) on the evaluation
        /// sentences and every corpus sentence.
        #[arg(long)]
        check: Option<PathBuf>,
    },
    /// Build the English word list and letter n-grams (data/english/) from SCOWL's en_US speller
    /// dictionary in data/scowl, which `just fetch-scowl` fetches.
    BuildEnglish {
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long, default_value_t = 5)]
        order: usize,
    },
    /// Write every parity decode with its full result as JSON lines.
    Dump {
        out: PathBuf,
        /// Write the rows as eval/parity/python-dev.jsonl stores them.
        #[arg(long)]
        compact: bool,
    },
    /// Evaluate on the synthetic set and the hand-written cases. Writes reports/NAME.json and, for
    /// dev, per-sample rows to reports/runs/NAME.jsonl. The test split prints aggregates only,
    /// runs once per milestone and skips sentences in eval/corpus/burned_test_ids.txt.
    Eval(Box<EvalArgs>),
    /// The split-sentence evaluation of left context on the dev split: each sentence is cut at the
    /// word boundaries of its gold conversion and the keys after a cut are decoded from the start
    /// of a sentence and after the committed word. Writes reports/context-NAME.json and
    /// reports/runs/context-NAME.jsonl.
    ContextEval {
        #[arg(long, value_parser = report_name)]
        name: String,
        /// JSON object of DecoderParams overrides; left_context is set off and on.
        #[arg(long, default_value = "{}")]
        params: String,
        #[arg(long)]
        max_sentences: Option<usize>,
        /// The character n-gram table to rerank with, instead of the default within build.
        #[arg(long)]
        ngram: Option<PathBuf>,
    },
    /// Rerank the conversions of the committed reading with language models at commit time, on
    /// the dev split and the hand-written cases. The reading stays the decoder's. Writes
    /// reports/rescore-NAME.json and reports/runs/rescore-NAME.jsonl.
    Rescore(Box<RescoreArgs>),
    /// Choose and check the rerank in every decode (docs/experiments.md, Rerank in every decode):
    /// the dev samples of each set are decoded once with it off, and every (λ, τ) is applied with
    /// each table, cross-validated by sentence on the first set. Writes reports/rerank-NAME.json
    /// and every change to reports/runs/rerank-NAME.jsonl.
    Rerank(Box<RerankArgs>),
    /// Choose the English hypothesis' setting by the rule in docs/experiments.md (English words
    /// typed in Latin letters): the dev samples and the cases are decoded with `english` off and at
    /// every setting of the grid, with each letter n-gram, and the settings that pass are tried in
    /// order on the fitted sets. Writes reports/english-NAME.json.
    English(Box<EnglishArgs>),
    /// Grid search over DecoderParams on the dev split, one row per combination in
    /// reports/sweeps/NAME.tsv, written as it goes.
    Sweep {
        #[arg(long, value_parser = report_name)]
        name: String,
        #[arg(long, required = true, value_name = "FIELD=V1,V2")]
        grid: Vec<String>,
        /// JSON object of base DecoderParams overrides.
        #[arg(long, default_value = "{}")]
        params: String,
        #[arg(long)]
        max_sentences: Option<usize>,
        #[arg(long)]
        no_cases: bool,
    },
    /// The auto-apply operating curve on dev: auto_margin and rival_margin only gate the best
    /// correction, so one decode per input scores every pair. Writes reports/sweeps/gate-NAME.tsv.
    GateCurve {
        #[arg(long, value_parser = report_name)]
        name: String,
        /// JSON object of DecoderParams overrides.
        #[arg(long, default_value = "{}")]
        params: String,
        #[arg(
            long,
            value_delimiter = ',',
            required = true,
            allow_negative_numbers = true
        )]
        auto: Vec<i64>,
        #[arg(
            long,
            value_delimiter = ',',
            required = true,
            allow_negative_numbers = true
        )]
        rival: Vec<i64>,
        #[arg(long)]
        max_sentences: Option<usize>,
    },
    /// Score trials exported from the app's collection screen: the decoder replayed on their taps,
    /// scored as the synthetic set is, and every keyboard on the text it left. Writes
    /// reports/NAME.json and per-trial rows to reports/runs/NAME.jsonl.
    Trials {
        #[arg(required = true)]
        files: Vec<PathBuf>,
        #[arg(long, value_parser = report_name)]
        name: String,
        /// Failures to print.
        #[arg(long, default_value_t = 15)]
        show: usize,
        /// Only the trials of this half of the split by prompt id (docs/experiments.md).
        #[arg(long, value_enum)]
        half: Option<Half>,
        #[command(flatten)]
        params: Box<ParamArgs>,
    },
    /// Fit the synthetic generator's parameters to the fit half of real trials (docs/experiments.md,
    /// Split by prompt id) and write them with what they rest on. Held-half trials are skipped.
    Fit {
        #[arg(required = true)]
        files: Vec<PathBuf>,
        #[arg(long)]
        out: PathBuf,
        /// A trial or prompt id to leave out, such as a trial that typed a different word.
        #[arg(long)]
        exclude: Vec<String>,
    },
    /// Score the held half's taps under the old generator and under fitted parameter files: log
    /// likelihood, and where simulated taps land against the real ones. Writes reports/NAME.json.
    FitCheck {
        #[arg(required = true)]
        files: Vec<PathBuf>,
        #[arg(long, value_parser = report_name)]
        name: String,
        #[arg(long, required = true)]
        params: Vec<PathBuf>,
        #[arg(long)]
        exclude: Vec<String>,
    },
    /// Generate a synthetic set from the dev sentences of eval/corpus/sentences.tsv: per sentence 3
    /// clean samples and 6 typo samples, two each with 1, 2 and 3 errors. Never writes over
    /// eval/data/synthetic.jsonl.
    Synth {
        /// A file `typo-ime fit` wrote, or a GenParams object. Without it, the hand-picked
        /// parameters eval/data/synthetic.jsonl was built with.
        #[arg(long)]
        params: Option<PathBuf>,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value = "synthetic-v1")]
        seed: String,
    },
    /// Write ios/KeyboardTests/romaji_cases.json, the compositions the Swift table must match.
    RomajiCases {
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Write what the app bundles: ios/Keyboard/layout.json, ios/Keyboard/romaji.tsv,
    /// ios/App/prompts.tsv and ios/App/game.tsv.
    ExportIos,
    /// Write ios/App/Licenses/rust-crates.txt, the license notices of the crates the keyboard links.
    Notices {
        /// Fail if the file is stale instead of writing it.
        #[arg(long)]
        check: bool,
    },
    /// Flag the long dash and stock filler words in Markdown (default: README.md AGENTS.md docs/).
    LintProse { paths: Vec<PathBuf> },
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Split {
    Dev,
    Test,
}

impl Split {
    fn name(self) -> &'static str {
        match self {
            Split::Dev => "dev",
            Split::Test => "test",
        }
    }
}

#[derive(Args)]
struct EvalArgs {
    /// Report name, [A-Za-z0-9._-]+.
    #[arg(long, value_parser = report_name)]
    name: String,
    #[arg(long, value_enum, default_value = "dev")]
    split: Split,
    /// Required with --split test.
    #[arg(long)]
    milestone: Option<String>,
    #[arg(long)]
    data: Option<PathBuf>,
    #[arg(long)]
    cases: Option<PathBuf>,
    #[arg(long)]
    no_cases: bool,
    /// The first N sentences of the split.
    #[arg(long)]
    max_sentences: Option<usize>,
    /// Failures to print (dev only).
    #[arg(long, default_value_t = 15)]
    show: usize,
    #[command(flatten)]
    params: ParamArgs,
}

#[derive(Args)]
struct RescoreArgs {
    #[arg(long, value_parser = report_name)]
    name: String,
    #[arg(long)]
    data: Option<PathBuf>,
    #[arg(long)]
    max_sentences: Option<usize>,
    /// A zenz GGUF file; needs `--features zenz`.
    #[arg(long)]
    zenz: Option<PathBuf>,
    /// llama.cpp threads for zenz.
    #[arg(long, default_value_t = 1)]
    threads: i32,
    /// Score each pool in one llama.cpp call.
    #[arg(long)]
    batched: bool,
    /// Sentences, one per line, for character n-grams.
    #[arg(long)]
    char_corpus: Option<PathBuf>,
    /// The same sentences with words separated by spaces, for word n-grams scored over the
    /// candidates' dictionary words.
    #[arg(long)]
    word_corpus: Option<PathBuf>,
    #[arg(long, value_delimiter = ',', default_value = "1,3,5")]
    orders: Vec<usize>,
    /// Also build each n-gram model without the n-grams seen fewer than this many times.
    #[arg(long)]
    prune: Option<u32>,
    /// Leave out every corpus sentence that holds an evaluation sentence, not only those equal to
    /// one; the models are named with -within.
    #[arg(long)]
    exclude_within: bool,
    /// Print every change the cross-validated rules make.
    #[arg(long)]
    show: bool,
    /// Print zenz's greedy conversion of each dev reading.
    #[arg(long)]
    greedy: bool,
    /// zenz's context in tokens, which sizes its KV cache.
    #[arg(long, default_value_t = 256)]
    n_ctx: u32,
    /// Tokens zenz computes at once, which sizes its compute buffer; n_ctx when not given.
    #[arg(long)]
    n_ubatch: Option<u32>,
    /// Time zenz and read the process's footprint instead of scoring the rules.
    #[arg(long)]
    bench: bool,
    /// With --bench, also write each pool with zenz's tokens and scores here, for the phone probe
    /// (ios/Probe).
    #[arg(long)]
    pools_out: Option<PathBuf>,
}

#[derive(Args)]
struct RerankArgs {
    #[arg(long, value_parser = report_name)]
    name: String,
    /// The set the rules are chosen on; the committed synthetic set when not given.
    #[arg(long)]
    data: Option<PathBuf>,
    /// Further sets scored with the rules chosen on the first.
    #[arg(long)]
    fitted: Vec<PathBuf>,
    /// Tables to rerank with; both builds in data/ngram when not given. Losses are checked against
    /// the corpus without near copies when the file name ends in -within.tng.
    #[arg(long)]
    ngram: Vec<PathBuf>,
    #[arg(long)]
    max_sentences: Option<usize>,
}

#[derive(Args)]
struct EnglishArgs {
    #[arg(long, value_parser = report_name)]
    name: String,
    /// The set the setting is chosen on; the committed synthetic set when not given.
    #[arg(long)]
    data: Option<PathBuf>,
    /// Sets the settings that pass are tried on in order, until one passes on all of them.
    #[arg(long)]
    fitted: Vec<PathBuf>,
    /// Letter n-grams to price the keys with, the first the one the rule chooses with; both
    /// builds in data/english when not given.
    #[arg(long)]
    letters: Vec<PathBuf>,
    /// The learning replay of check 9 picks from every this many dev inputs.
    #[arg(long, default_value_t = 1)]
    replay_step: usize,
    #[arg(long)]
    max_sentences: Option<usize>,
}

#[derive(Args)]
#[command(next_help_heading = "DecoderParams overrides (applied after --params)")]
struct ParamArgs {
    /// JSON object of DecoderParams fields.
    #[arg(long, default_value = "{}")]
    params: String,
    #[arg(long, value_name = "V")]
    scale: Option<f64>,
    #[arg(long, value_name = "V")]
    sigma_x: Option<f64>,
    #[arg(long, value_name = "V")]
    sigma_y: Option<f64>,
    #[arg(long, value_name = "V")]
    p_delete: Option<f64>,
    #[arg(long, value_name = "V")]
    p_insert: Option<f64>,
    #[arg(long, value_name = "V")]
    p_insert_far: Option<f64>,
    #[arg(long, value_name = "V")]
    p_transpose: Option<f64>,
    #[arg(long, value_name = "V")]
    max_unit_cost: Option<f64>,
    #[arg(long, value_name = "V")]
    max_word_edits: Option<u32>,
    #[arg(long, value_name = "V")]
    max_word_channel: Option<f64>,
    #[arg(long, value_name = "V")]
    core_cost: Option<u16>,
    #[arg(long, value_name = "V", allow_negative_numbers = true)]
    unknown_cost: Option<i64>,
    #[arg(long, value_name = "V", allow_negative_numbers = true)]
    auto_margin: Option<i64>,
    #[arg(long, value_name = "V", allow_negative_numbers = true)]
    rival_margin: Option<i64>,
    #[arg(long, value_name = "V")]
    beam: Option<usize>,
    /// The character n-gram the rerank uses, instead of data/ngram/tatoeba-within.tng.
    #[arg(long, value_name = "FILE")]
    ngram: Option<PathBuf>,
    /// The letter n-gram the English hypothesis uses, instead of
    /// data/english/letters-within.tng.
    #[arg(long, value_name = "FILE")]
    letters: Option<PathBuf>,
}

impl ParamArgs {
    fn resolve(&self) -> Result<DecoderParams> {
        let field = |name, v: Option<Value>| (name, v);
        eval::params(
            &self.params,
            &[
                field("scale", self.scale.map(Value::from)),
                field("sigma_x", self.sigma_x.map(Value::from)),
                field("sigma_y", self.sigma_y.map(Value::from)),
                field("p_delete", self.p_delete.map(Value::from)),
                field("p_insert", self.p_insert.map(Value::from)),
                field("p_insert_far", self.p_insert_far.map(Value::from)),
                field("p_transpose", self.p_transpose.map(Value::from)),
                field("max_unit_cost", self.max_unit_cost.map(Value::from)),
                field("max_word_edits", self.max_word_edits.map(Value::from)),
                field("max_word_channel", self.max_word_channel.map(Value::from)),
                field("core_cost", self.core_cost.map(Value::from)),
                field("unknown_cost", self.unknown_cost.map(Value::from)),
                field("auto_margin", self.auto_margin.map(Value::from)),
                field("rival_margin", self.rival_margin.map(Value::from)),
                field("beam", self.beam.map(Value::from)),
            ],
        )
    }
}

fn report_name(name: &str) -> std::result::Result<String, String> {
    let ok = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if ok {
        Ok(name.to_owned())
    } else {
        Err("may contain only letters, digits, dot, underscore, and hyphen".into())
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    let root = data::root();
    match cli.command {
        Command::Decode {
            keys,
            partial,
            limit,
            more,
            after,
            params,
        } => {
            let params = DecoderParams {
                left_context: after.is_some(),
                ..eval::params(&params, &[])?
            };
            let decoder = data::open_decoder(&root, params, None)?;
            let left = match &after {
                Some(romaji) => {
                    let result = decoder
                        .decode(&keystrokes(romaji), true, limit)
                        .map_err(|e| format!("{romaji}: {e:?}"))?;
                    let committed = result.candidates.first().ok_or("nothing to commit")?;
                    let last = committed.segments.last().ok_or("nothing to commit")?;
                    let ids = decoder.left_ids(&last.reading, &last.surface);
                    println!("  確定: {} (rid {ids:?})", committed.surface);
                    ids
                }
                None => Vec::new(),
            };
            for text in keys {
                let result = decoder
                    .decode_after(&left, &keystrokes(&text), !partial, limit)
                    .map_err(|e| format!("{text}: {e:?}"))?;
                let baseline = result.baseline.as_ref().map_or("", |b| b.surface.as_str());
                println!("  通常のIME: {} -> {baseline}", result.preedit);
                for (i, c) in result.candidates.iter().enumerate() {
                    let mark = if i == 0 && result.auto_apply {
                        '*'
                    } else {
                        ' '
                    };
                    println!(
                        " {mark}{}. {}  [{}] cost={} channel={}",
                        i + 1,
                        c.surface,
                        c.romaji,
                        c.cost,
                        c.channel
                    );
                }
                let keys = keystrokes(&text);
                let whole = match decoder.read_in_full(&left, &keys, &result, limit) {
                    Some(whole) if more > 0 => {
                        let added = decoder.more(&left, &whole, more);
                        whole.candidates.into_iter().chain(added).collect()
                    }
                    _ => Vec::new(),
                };
                let added = decoder.more(&left, &result, more);
                for (i, c) in whole.iter().chain(&added).enumerate() {
                    let note = if i < whole.len() {
                        " (read in full)"
                    } else {
                        ""
                    };
                    println!(
                        "  +{}. {}  [{}] cost={} channel={}{note}",
                        i + 1,
                        c.surface,
                        c.romaji,
                        c.cost,
                        c.channel
                    );
                }
            }
        }
        Command::BuildLexicon { mozc, out } => {
            let mozc = mozc.unwrap_or_else(|| root.join("data/mozc"));
            let out = out.unwrap_or_else(|| data::lexicon_path(&root));
            if let Some(dir) = out.parent() {
                fs::create_dir_all(dir)?;
            }
            let summary =
                typo_ime::lexicon::build(&mozc, &out, MAX_ENTRIES_PER_READING, CORE_COST)?;
            println!(
                "wrote {}: {} readings, {} entries, {} core readings, {} bytes",
                out.display(),
                summary.reading_count,
                summary.entry_count,
                summary.core_count,
                summary.file_len
            );
        }
        Command::BuildNgram {
            corpus,
            out,
            exclude_within,
            order,
            min,
            check,
        } => {
            let corpus = corpus.unwrap_or_else(|| corpus::tatoeba_path(&root));
            let out = out.unwrap_or_else(|| data::ngram_path(&root, exclude_within));
            let built = corpus::build_ngram(&root, &corpus, &out, exclude_within, order, min)?;
            println!(
                "wrote {}: {} sentences ({} left out), {} keys, {} characters, {} bytes",
                out.display(),
                built.summary.sentences,
                built.excluded,
                built.summary.keys,
                built.summary.vocab,
                built.summary.file_len
            );
            if let Some(lines) = check {
                check_ngram(&root, &out, &lines, exclude_within, order, min)?;
            }
        }
        Command::BuildEnglish { out, order } => {
            let out = out.unwrap_or_else(|| data::english_dir(&root));
            let built = typo_ime_cli::scowl::build(&root, &out, order)?;
            println!(
                "{}: {} forms of letters only of {} expanded ({} stems never suggested left out), {} keys, {} bytes",
                out.join(data::ENGLISH_WORDS).display(),
                built.forms,
                built.expanded,
                built.skipped,
                built.keys,
                built.words_len
            );
            for (name, (counted, left_out, len)) in
                [data::ENGLISH_LETTERS, data::ENGLISH_LETTERS_WITHIN]
                    .iter()
                    .zip(built.letters)
            {
                println!(
                    "{}: {counted} keys ({left_out} left out), {len} bytes",
                    out.join(name).display()
                );
            }
        }
        Command::Dump { out, compact } => {
            let decoder = data::open_decoder(&root, DecoderParams::default(), None)?;
            let mut rows = Vec::new();
            for input in parity::inputs(&root)? {
                let result = parity::decode(&decoder, &input)?;
                rows.push(if compact {
                    parity::compact_row(&input.id, input.final_, &result)
                } else {
                    parity::full_row(&input, &result)
                });
            }
            if compact {
                rows = parity::shrink(rows);
            }
            let mut file = std::io::BufWriter::new(fs::File::create(&out)?);
            for row in rows {
                writeln!(file, "{}", serde_json::to_string(&row)?)?;
            }
            println!("wrote {}", out.display());
        }
        Command::Eval(args) => run_eval(&root, &args)?,
        Command::ContextEval {
            name,
            params,
            max_sentences,
            ngram,
        } => run_context_eval(&root, &name, &params, max_sentences, ngram.as_deref())?,
        Command::Rescore(args) => run_rescore(&root, &args)?,
        Command::Rerank(args) => run_rerank(&root, &args)?,
        Command::English(args) => run_english(&root, &args)?,
        Command::Sweep {
            name,
            grid,
            params,
            max_sentences,
            no_cases,
        } => run_sweep(&root, &name, &grid, &params, max_sentences, no_cases)?,
        Command::GateCurve {
            name,
            params,
            auto,
            rival,
            max_sentences,
        } => run_gate_curve(&root, &name, &params, &auto, &rival, max_sentences)?,
        Command::Trials {
            files,
            name,
            show,
            half,
            params,
        } => run_trials(&root, &files, &name, show, half, &params)?,
        Command::Fit {
            files,
            out,
            exclude,
        } => run_fit(&root, &files, &out, &exclude)?,
        Command::FitCheck {
            files,
            name,
            params,
            exclude,
        } => run_fit_check(&root, &files, &name, &params, &exclude)?,
        Command::Synth { params, out, seed } => run_synth(&root, params.as_deref(), &out, &seed)?,
        Command::RomajiCases { out } => {
            let out = out.unwrap_or_else(|| ios::romaji_cases_path(&root));
            fs::write(&out, serde_json::to_string(&ios::romaji_cases())?)?;
            println!("wrote {}", out.display());
        }
        Command::ExportIos => {
            for path in ios::export(&root)? {
                println!("wrote {}", path.display());
            }
        }
        Command::Notices { check } => {
            let path = notices::path(&root);
            let text = notices::render(&root)?;
            if !check {
                fs::write(&path, text)?;
                println!("wrote {}", path.display());
            } else if fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
                eprintln!("{} is stale: run `just notices`", path.display());
                return Ok(ExitCode::FAILURE);
            }
        }
        Command::LintProse { paths } => {
            let findings = prose::run(&root, &paths)?;
            for line in &findings {
                println!("{line}");
            }
            if !findings.is_empty() {
                return Ok(ExitCode::FAILURE);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Serialize)]
struct Report<'a> {
    name: &'a str,
    split: &'a str,
    milestone: Option<&'a str>,
    created: String,
    commit: Option<String>,
    dirty: bool,
    params: &'a DecoderParams,
    data: DataInfo,
    synthetic: &'a Summary,
    /// The same samples decoded as typed so far (final=false), as the strip shows them, which is
    /// what the space key walks; its latency is of those decodes.
    typing: &'a Summary,
    cases: &'a Ordered<CaseSummary>,
}

#[derive(Serialize)]
struct DataInfo {
    path: String,
    sha256: String,
    samples: usize,
    sentences: usize,
    burned_excluded: usize,
    max_sentences: Option<usize>,
}

fn run_eval(root: &Path, args: &EvalArgs) -> Result<()> {
    let params = args.params.resolve()?;
    let ngram = args.params.ngram.as_deref();
    let letters = args.params.letters.as_deref();
    let reports = root.join("reports");
    let split = args.split.name();
    if args.split == Split::Test {
        // The guard spends the milestone on whatever runs, so a run on part of the set or
        // another set would leave no run on the whole committed one.
        if args.max_sentences.is_some() || args.data.is_some() {
            return Err(
                "--split test runs the whole committed set; drop --max-sentences and --data".into(),
            );
        }
        guard_test_run(&reports, &args.name, args.milestone.as_deref())?;
    }
    let data_path = args
        .data
        .clone()
        .unwrap_or_else(|| data::synthetic_path(root));
    let burned = if args.split == Split::Test {
        data::load_burned(&root.join("eval/corpus/burned_test_ids.txt"))?
    } else {
        HashSet::new()
    };
    let samples = data::first_sentences(
        data::load_samples(&data_path, split)?
            .into_iter()
            .filter(|s| !burned.contains(&s.sentence))
            .collect(),
        args.max_sentences,
    );
    let cases = if args.no_cases {
        Vec::new()
    } else {
        let path = args.cases.clone().unwrap_or_else(|| data::cases_path(root));
        data::load_cases(&path)?
    };

    let decoder = data::open_decoder_with(root, params.clone(), ngram, letters)?;
    let total = samples.len();
    let mut outcomes = eval::run_samples(&decoder, &samples, |done| {
        if done % 100 == 0 || done == total {
            eprintln!("  {done}/{total}");
        }
    })?;
    let mut typing = eval::decode_samples(&decoder, &samples, false, |_| {})?;
    eval::add_spellings(&decoder, &mut outcomes, true)?;
    eval::add_spellings(&decoder, &mut typing, false)?;
    let (case_summary, case_rows) = eval::run_cases(&decoder, &cases)?;
    let summary = eval::summarize(&outcomes);
    let typing_summary = eval::summarize(&typing);
    let (commit, dirty) = git_state(root);
    let report = Report {
        name: &args.name,
        split,
        milestone: args.milestone.as_deref(),
        created: utc_now(),
        commit,
        dirty,
        params: &params,
        data: DataInfo {
            path: shown_path(root, &data_path),
            sha256: Sha256::digest(fs::read(&data_path)?)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
            samples: samples.len(),
            sentences: samples
                .iter()
                .map(|s| &s.sentence)
                .collect::<HashSet<_>>()
                .len(),
            burned_excluded: burned.len(),
            max_sentences: args.max_sentences,
        },
        synthetic: &summary,
        typing: &typing_summary,
        cases: &case_summary,
    };
    fs::create_dir_all(&reports)?;
    let path = reports.join(format!("{}.json", args.name));
    fs::write(path, py::dumps_indented(&report)? + "\n")?;
    println!(
        "{}",
        eval::render(&args.name, split, &summary, &case_summary)
    );
    println!(
        "{}",
        eval::render(
            &format!("{} as typed so far", args.name),
            split,
            &typing_summary,
            &Ordered(Vec::new())
        )
    );
    if args.split == Split::Dev {
        let runs = reports.join("runs");
        fs::create_dir_all(&runs)?;
        let lines = eval::run_lines(&outcomes, &case_rows)?;
        fs::write(runs.join(format!("{}.jsonl", args.name)), lines)?;
        let lines = eval::run_lines(&typing, &[])?;
        fs::write(runs.join(format!("{}.typing.jsonl", args.name)), lines)?;
        println!(
            "{}",
            eval::render_failures(&outcomes, &case_rows, args.show)
        );
    }
    println!("report: reports/{}.json", args.name);
    Ok(())
}

#[derive(Serialize)]
struct TrialsReport<'a> {
    name: &'a str,
    created: String,
    commit: Option<String>,
    dirty: bool,
    params: &'a DecoderParams,
    data: TrialsData,
    decoder: &'a Summary,
    agreement: trials::Agreement,
    typing: Ordered<trials::Typing>,
}

#[derive(Serialize)]
struct TrialsData {
    paths: Vec<String>,
    records: usize,
    replayed: usize,
    not_replayed: BTreeMap<&'static str, usize>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    left_out: BTreeMap<&'static str, usize>,
}

fn run_trials(
    root: &Path,
    files: &[PathBuf],
    name: &str,
    show: usize,
    half: Option<Half>,
    params: &ParamArgs,
) -> Result<()> {
    let ngram = params.ngram.clone();
    let letters = params.letters.clone();
    let params = params.resolve()?;
    let (records, left_out) = trials::measured(
        trials::load(files)?
            .into_iter()
            .filter(|r| half.is_none() || trials::half(&r.prompt_id) == half)
            .collect(),
    );
    let mut not_replayed = BTreeMap::new();
    let mut replayable = Vec::new();
    for record in &records {
        match record.unreplayable() {
            Some(reason) => *not_replayed.entry(reason).or_insert(0) += 1,
            None => replayable.push(record),
        }
    }
    let samples = replayable
        .iter()
        .map(|r| trials::sample(r))
        .collect::<Result<Vec<_>>>()?;
    let decoder =
        data::open_decoder_with(root, params.clone(), ngram.as_deref(), letters.as_deref())?;
    let outcomes = eval::run_samples(&decoder, &samples, |_| {})?;
    let summary = eval::summarize(&outcomes);
    let agreement = trials::agreement(&replayable, &outcomes);
    let typing = trials::by_setup(&records);
    let (commit, dirty) = git_state(root);
    let report = TrialsReport {
        name,
        created: utc_now(),
        commit,
        dirty,
        params: &params,
        data: TrialsData {
            paths: files.iter().map(|f| shown_path(root, f)).collect(),
            records: records.len(),
            replayed: samples.len(),
            not_replayed: not_replayed.clone(),
            left_out: left_out.clone(),
        },
        decoder: &summary,
        agreement,
        typing,
    };
    let reports = root.join("reports");
    let runs = reports.join("runs");
    fs::create_dir_all(&runs)?;
    fs::write(
        reports.join(format!("{name}.json")),
        py::dumps_indented(&report)? + "\n",
    )?;
    fs::write(
        runs.join(format!("{name}.jsonl")),
        eval::run_lines(&outcomes, &[])?,
    )?;
    let skipped: Vec<String> = not_replayed
        .iter()
        .map(|(reason, n)| format!("{reason} {n}"))
        .collect();
    println!(
        "{} records, {} replayed; not replayed: {}",
        records.len(),
        samples.len(),
        if skipped.is_empty() {
            "none".into()
        } else {
            skipped.join(", ")
        }
    );
    if !left_out.is_empty() {
        let reasons: Vec<String> = left_out
            .iter()
            .map(|(reason, n)| format!("{reason} {n}"))
            .collect();
        println!(
            "left out as the game leaves them out: {}",
            reasons.join(", ")
        );
    }
    println!(
        "{}",
        eval::render(name, "trials", &summary, &Ordered(Vec::new()))
    );
    println!(
        "  device commit = replayed pick: {}/{}",
        report.agreement.same, report.agreement.n
    );
    for (setup, t) in &report.typing.0 {
        let show_opt = |v: Option<f64>| v.map_or("-".into(), py::float);
        println!(
            "  {setup:<16} n {}  exact {}  cer {}  deletions {}  backspaces {}  s {}  kana/min {}",
            t.n,
            show_opt(t.exact),
            show_opt(t.cer),
            show_opt(t.deletions),
            show_opt(t.backspaces),
            show_opt(t.seconds),
            show_opt(t.kana_per_minute)
        );
    }
    println!("{}", eval::render_failures(&outcomes, &[], show));
    println!("report: reports/{name}.json");
    Ok(())
}

fn run_fit(root: &Path, files: &[PathBuf], out: &Path, exclude: &[String]) -> Result<()> {
    let records = trials::load(files)?;
    let taps = fit::collect(
        &Generator::new(GenParams::default()),
        &records,
        Half::Fit,
        exclude,
    )?;
    let (params, mut diagnostics) = fit::fit(&taps)?;
    let (commit, dirty) = git_state(root);
    diagnostics["files"] = files.iter().map(|f| shown_path(root, f)).collect();
    diagnostics["exclude"] = exclude.into();
    diagnostics["half"] = "fit".into();
    diagnostics["commit"] = commit.into();
    diagnostics["dirty"] = dirty.into();
    let doc = serde_json::json!({"params": params, "fit": diagnostics});
    if let Some(dir) = out.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(out, py::dumps_indented(&doc)? + "\n")?;
    let d = &doc["fit"];
    println!(
        "{} fit-half trials, {} aimed taps, {} extra; skipped {}",
        d["trials"], d["aimed_taps"], d["extra_taps"], d["skipped"]
    );
    println!("core      {}", d["core"]["pooled"]);
    for row in d["rows"].as_array().into_iter().flatten() {
        println!(
            "  {:<10} raw {}  shrunk {}",
            row["row"].as_str().unwrap_or(""),
            row["raw"],
            row["shrunk"]
        );
    }
    println!("tail      {}", d["tail"]);
    println!("errors    {}", d["errors"]);
    println!("landing   {}", d["landing"]);
    println!("spelling  {}", d["spelling_observed_not_used"]);
    println!("wrote {}", out.display());
    Ok(())
}

fn run_fit_check(
    root: &Path,
    files: &[PathBuf],
    name: &str,
    params: &[PathBuf],
    exclude: &[String],
) -> Result<()> {
    let records = trials::load(files)?;
    let taps = fit::collect(
        &Generator::new(GenParams::default()),
        &records,
        Half::Held,
        exclude,
    )?;
    let mut models = vec![("old".to_owned(), GenParams::default())];
    for path in params {
        models.push((shown_path(root, path), GenParams::load(path)?));
    }
    let mut report = fit::check(&taps, &models);
    let (commit, dirty) = git_state(root);
    report["name"] = name.into();
    report["half"] = "held".into();
    report["files"] = files.iter().map(|f| shown_path(root, f)).collect();
    report["created"] = utc_now().into();
    report["commit"] = commit.into();
    report["dirty"] = dirty.into();
    let reports = root.join("reports");
    fs::create_dir_all(&reports)?;
    fs::write(
        reports.join(format!("{name}.json")),
        py::dumps_indented(&report)? + "\n",
    )?;
    println!(
        "{} held-half trials, {} aimed taps; skipped {}",
        report["trials"], report["aimed_taps"], report["skipped"]
    );
    println!("observed  {}", report["observed"]);
    for model in report["models"].as_array().into_iter().flatten() {
        println!(
            "{}  log likelihood per tap {}\n  simulated {}",
            model["model"].as_str().unwrap_or(""),
            model["log_likelihood_per_tap"],
            model["landing"]
        );
    }
    println!("report: reports/{name}.json");
    Ok(())
}

#[derive(Serialize)]
struct ContextReport<'a> {
    name: &'a str,
    split: &'a str,
    created: String,
    commit: Option<String>,
    dirty: bool,
    params: &'a DecoderParams,
    data: &'a str,
    max_sentences: Option<usize>,
    context: &'a context::Summary,
}

fn run_rescore(root: &Path, args: &RescoreArgs) -> Result<()> {
    let data_path = args
        .data
        .clone()
        .unwrap_or_else(|| data::synthetic_path(root));
    let samples = data::first_sentences(data::load_samples(&data_path, "dev")?, args.max_sentences);
    let cases = data::load_cases(&data::cases_path(root))?;
    let decoder = data::open_decoder(root, DecoderParams::default(), None)?;
    let inputs = rescore::inputs(&decoder, &samples, &cases)?;
    let mut unchanged = 0;
    for s in &samples {
        let short = decoder
            .decode(&s.keys, true, eval::LIMIT)
            .map_err(|e| format!("{}: {e:?}", s.id))?;
        let long = decoder
            .decode(&s.keys, true, rescore::POOL_LIMIT)
            .map_err(|e| format!("{}: {e:?}", s.id))?;
        unchanged += usize::from(
            short.auto_apply == long.auto_apply
                && short.candidates.first().map(|c| &c.surface)
                    == long.candidates.first().map(|c| &c.surface),
        );
    }
    println!(
        "first candidate and auto_apply the same at limit {} and {}: {unchanged} of {}",
        eval::LIMIT,
        rescore::POOL_LIMIT,
        samples.len()
    );

    let exclude = corpus::eval_surfaces(root)?;
    let mut scorers: Vec<Box<dyn rescore::Scorer>> = Vec::new();
    let mut corpora = Vec::new();
    for (corpus, unit, label) in [
        (&args.char_corpus, rescore::Unit::Char, "char"),
        (&args.word_corpus, rescore::Unit::Word, "word"),
    ] {
        let Some(corpus) = corpus else { continue };
        let mins: Vec<u32> = std::iter::once(1).chain(args.prune).collect();
        for (&order, &min) in args
            .orders
            .iter()
            .flat_map(|o| mins.iter().map(move |m| (o, m)))
        {
            let mut name = if min > 1 {
                format!("{label}{order}-min{min}")
            } else {
                format!("{label}{order}")
            };
            if args.exclude_within {
                name.push_str("-within");
            }
            let lm = rescore::NGram::build(
                &name,
                corpus,
                unit,
                order,
                min,
                &exclude,
                args.exclude_within,
            )?;
            corpora.push(serde_json::json!({
                "scorer": name,
                "path": shown_path(root, corpus),
                "sha256": Sha256::digest(fs::read(corpus)?).iter().map(|b| format!("{b:02x}")).collect::<String>(),
                "sentences": lm.sentences,
                "excluded": lm.excluded,
                "entries": lm.entries(),
                "fst_bytes": lm.table_bytes()?,
            }));
            scorers.push(Box::new(lm));
        }
    }
    if let Some(path) = &args.zenz {
        if args.bench {
            bench_exact(&decoder, &samples)?;
            return bench_zenz(path, args, &inputs);
        }
        scorers.push(open_zenz(path, args, &samples)?);
    }
    let (text, report, rows) =
        rescore::report(&inputs, &mut scorers, decoder.params().scale, args.show)?;
    println!("{text}");
    let (commit, dirty) = git_state(root);
    let report = serde_json::json!({
        "name": args.name,
        "created": utc_now(),
        "commit": commit,
        "dirty": dirty,
        "data": shown_path(root, &data_path),
        "samples": samples.len(),
        "first_unchanged_at_pool_limit": unchanged,
        "corpora": corpora,
        "threads": args.threads,
        "batched": args.batched,
        "results": report,
    });
    let reports = root.join("reports");
    fs::create_dir_all(reports.join("runs"))?;
    fs::write(
        reports.join(format!("rescore-{}.json", args.name)),
        py::dumps_indented(&report)? + "\n",
    )?;
    fs::write(
        reports
            .join("runs")
            .join(format!("rescore-{}.jsonl", args.name)),
        rows,
    )?;
    Ok(())
}

fn run_english(root: &Path, args: &EnglishArgs) -> Result<()> {
    use std::time::Instant;
    let selection = args
        .data
        .clone()
        .unwrap_or_else(|| data::synthetic_path(root));
    let dir = data::english_dir(root);
    let tables = if args.letters.is_empty() {
        vec![
            dir.join(data::ENGLISH_LETTERS_WITHIN),
            dir.join(data::ENGLISH_LETTERS),
        ]
    } else {
        args.letters.clone()
    };
    let words = dir.join(data::ENGLISH_WORDS);
    let off_params = DecoderParams {
        english: false,
        ..DecoderParams::default()
    };
    let cases_path = data::cases_path(root);
    let cases = data::load_cases(&cases_path)?;
    let set = |path: &Path| -> Result<(Value, Vec<data::Sample>)> {
        let samples = data::first_sentences(data::load_samples(path, "dev")?, args.max_sentences);
        let shown = serde_json::json!({
            "data": shown_path(root, path),
            "sha256": sha256_hex(&fs::read(path)?),
            "samples": samples.len(),
        });
        Ok((shown, samples))
    };
    let (selection_shown, samples) = set(&selection)?;
    let fitted: Vec<(Value, Vec<data::Sample>)> =
        args.fitted.iter().map(|p| set(p)).collect::<Result<_>>()?;
    let load_before = load_average();
    let started = Instant::now();
    let mut off = data::open_decoder_with(root, off_params.clone(), None, Some(&tables[0]))?;
    off.set_threads(1);
    let sets: Vec<&[data::Sample]> = std::iter::once(&samples)
        .chain(fitted.iter().map(|(_, s)| s))
        .map(Vec::as_slice)
        .collect();
    // Each set decoded committed (final=true), then as typed so far (final=false).
    let both = |decoder: &Decoder, set: usize| -> Result<_> {
        Ok((
            eval::run_samples(decoder, sets[set], |_| {})?,
            eval::decode_samples(decoder, sets[set], false, |_| {})?,
        ))
    };
    let mut off_sets = in_parallel(sets.len(), |i| both(&off, i))?;
    let fitted_off = off_sets.split_off(1);
    let off_samples = off_sets.remove(0);
    let (_, off_cases) = eval::run_cases(&off, &cases)?;
    let replay_inputs = replay::inputs(root, args.replay_step)?;
    let off_replay = replay::replay(&off, &replay_inputs)?;
    let on_params = |setting: english::Setting| DecoderParams {
        english: true,
        english_cost: setting.english_cost,
        english_scale: setting.english_scale,
        ..off_params.clone()
    };
    let words_len = fs::metadata(&words)?.len();
    let mut text = String::new();
    let mut results = Vec::new();
    for table in &tables {
        let label = shown_path(root, table);
        let bytes = fs::metadata(table)?.len();
        let size_ok = words_len + bytes <= 8 << 20;
        let _ = writeln!(
            text,
            "{label} ({bytes} bytes; with the words table {} bytes, check 10 {})",
            words_len + bytes,
            if size_ok { "passes" } else { "fails" }
        );
        eprintln!("{label}");
        let mut base = data::open_decoder_with(root, off_params.clone(), None, Some(table))?;
        base.set_threads(1);
        let grid = english::grid();
        let scored = in_parallel(grid.len(), |i| {
            let decoder = base.with_params(on_params(grid[i]));
            let on = both(&decoder, 0)?;
            let (summary, rows) = eval::run_cases(&decoder, &cases)?;
            let s = english::Scored::new(
                grid[i],
                english::decodes((&off_samples.0, &off_samples.1), (&on.0, &on.1)),
                english::cases(&off_cases, &rows, &summary),
            );
            eprintln!("  {}", english::render(&s));
            Ok(s)
        })?;
        for s in &scored {
            let _ = writeln!(text, "  {}", english::render(s));
        }
        let order = english::order(&scored);
        let mut tried = Vec::new();
        let mut chosen = None;
        for &setting in &order {
            if fitted.is_empty() {
                break;
            }
            let mut decoder = base.with_params(on_params(setting));
            decoder.set_threads(1);
            let on_sets = in_parallel(fitted.len(), |i| both(&decoder, i + 1))?;
            let mut per_set = Vec::new();
            let mut diffs = [Vec::new(), Vec::new()];
            for (((shown, _), off), on) in fitted.iter().zip(&fitted_off).zip(&on_sets) {
                let compared = english::decodes((&off.0, &off.1), (&on.0, &on.1));
                let typo = &compared.committed.typo;
                for (d, (a, b)) in diffs.iter_mut().zip([typo.top1, typo.top3]) {
                    d.push((b as f64 - a as f64) / typo.n as f64);
                }
                per_set.push(serde_json::json!({
                    "data": shown["data"],
                    "check1": compared.check1(),
                    "check3": compared.check3(),
                    "check11": compared.check11(),
                    "check12": compared.check12(),
                    "samples": compared,
                }));
            }
            let check7 = per_set.iter().all(|s| {
                ["check1", "check3", "check11", "check12"]
                    .iter()
                    .all(|c| s[c] == true)
            });
            let [top1, top3] = diffs.map(|d| english::mean_sd(&d));
            let _ = writeln!(
                text,
                "  fitted sets at cost {} scale {}: typo top1 {:+.4} ± {:.4}, top3 {:+.4} ± {:.4}, check 7 {}",
                setting.english_cost,
                setting.english_scale,
                top1.0,
                top1.1,
                top3.0,
                top3.1,
                if check7 { "passes" } else { "fails" }
            );
            let mut tried_setting = serde_json::json!({
                "setting": setting,
                "sets": per_set,
                "typo_top1_difference": {"mean": top1.0, "sd": top1.1},
                "typo_top3_difference": {"mean": top3.0, "sd": top3.1},
                "check7": check7,
            });
            if check7 {
                let on_replay = replay::replay(&decoder, &replay_inputs)?;
                let english_forms = [("github", "GitHub"), ("python", "Python")]
                    .iter()
                    .map(|(keys, form)| replay::picked_first(&decoder, keys, form))
                    .collect::<Result<Vec<bool>>>()?
                    .into_iter()
                    .all(|first| first);
                let compared = english::replay(&off_replay, &on_replay, english_forms);
                let check9 = compared.check9();
                let _ = writeln!(
                    text,
                    "  replay at cost {} scale {}: off {:?}, on {:?}, exact lost {}, new exact missed {}, exact gone {}, corrected lost {}, GitHub and Python first {english_forms}, check 9 {}",
                    setting.english_cost,
                    setting.english_scale,
                    compared.off,
                    compared.on,
                    compared.exact_lost.len(),
                    compared.exact_new_missed.len(),
                    compared.exact_gone.len(),
                    compared.corrected_lost.len(),
                    if check9 { "passes" } else { "fails" }
                );
                tried_setting["replay"] = serde_json::to_value(&compared)?;
                tried_setting["check9"] = check9.into();
                if check9 {
                    chosen = Some(setting);
                }
            }
            tried.push(tried_setting);
            if chosen.is_some() {
                break;
            }
        }
        let _ = writeln!(
            text,
            "  order {:?}\n  chosen {chosen:?}",
            order
                .iter()
                .map(|s| (s.english_cost, s.english_scale))
                .collect::<Vec<_>>(),
        );
        results.push(serde_json::json!({
            "letters": label,
            "sha256": sha256_hex(&fs::read(table)?),
            "bytes": bytes,
            "grid": scored,
            "order": order,
            "fitted": tried,
            "chosen": chosen,
            "check10": size_ok,
        }));
    }
    let (commit, dirty) = git_state(root);
    let report = serde_json::json!({
        "name": args.name,
        "commit": commit,
        "dirty": dirty,
        "load_average": [load_before, load_average()],
        "seconds": started.elapsed().as_secs_f64(),
        "data": selection_shown,
        "cases": {
            "path": shown_path(root, &cases_path),
            "sha256": sha256_hex(&fs::read(&cases_path)?),
        },
        "fitted": fitted.iter().map(|(shown, _)| shown.clone()).collect::<Vec<_>>(),
        "replay": {"step": args.replay_step, "inputs": replay_inputs.len()},
        "words": {
            "path": shown_path(root, &words),
            "sha256": sha256_hex(&fs::read(&words)?),
            "bytes": words_len,
        },
        "tables": results,
    });
    let path = root.join(format!("reports/english-{}.json", args.name));
    fs::create_dir_all(path.parent().ok_or("no reports directory")?)?;
    fs::write(&path, serde_json::to_string_pretty(&report)? + "\n")?;
    print!("{text}");
    println!("report: reports/english-{}.json", args.name);
    Ok(())
}

/// `work` for each of `0..jobs`, on as many threads as there are cores, in order.
fn in_parallel<T: Send>(jobs: usize, work: impl Fn(usize) -> Result<T> + Sync) -> Result<Vec<T>> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let next = AtomicUsize::new(0);
    let mut done = std::thread::scope(|scope| -> Result<Vec<(usize, T)>> {
        let workers: Vec<_> = (0..threads.min(jobs))
            .map(|_| {
                scope.spawn(|| -> Result<Vec<(usize, T)>> {
                    let mut done = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= jobs {
                            return Ok(done);
                        }
                        done.push((i, work(i)?));
                    }
                })
            })
            .collect();
        let mut all = Vec::new();
        for worker in workers {
            all.extend(worker.join().map_err(|_| "a worker panicked")??);
        }
        Ok(all)
    })?;
    done.sort_by_key(|(i, _)| *i);
    Ok(done.into_iter().map(|(_, t)| t).collect())
}

/// Whether `table` is the build the swap gate guards, however its path was spelled: a
/// relative path, a path with redundant segments or a symlink names the same file as the
/// absolute one `data::ngram_path` returns, and the gate must hold for all of them.
fn gate_table(table: &Path, root: &Path) -> bool {
    let canonical = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canonical(table) == canonical(&data::ngram_path(root, false))
}

fn run_rerank(root: &Path, args: &RerankArgs) -> Result<()> {
    use rerank::Rule;
    use std::time::Instant;
    let selection = args
        .data
        .clone()
        .unwrap_or_else(|| data::synthetic_path(root));
    let tables = if args.ngram.is_empty() {
        vec![data::ngram_path(root, true), data::ngram_path(root, false)]
    } else {
        args.ngram.clone()
    };
    let params = DecoderParams {
        rerank: false,
        ..DecoderParams::default()
    };
    let scale = params.scale;
    let decoder = Decoder::new(std::sync::Arc::new(data::open_lexicon(root)?), params);
    let mut items = Vec::new();
    let mut ranges = Vec::new();
    let mut sets = Vec::new();
    for (i, path) in std::iter::once(&selection).chain(&args.fitted).enumerate() {
        let samples = data::first_sentences(data::load_samples(path, "dev")?, args.max_sentences);
        let start = items.len();
        items.extend(rerank::items(&decoder, i, &samples)?);
        ranges.push(start..items.len());
        sets.push(serde_json::json!({
            "data": shown_path(root, path),
            "sha256": sha256_hex(&fs::read(path)?),
            "samples": samples.len(),
        }));
    }
    let committed = ranges[0].clone();
    let baseline_path = root.join("eval/baseline.json");
    let swap_gate = match fs::read_to_string(&baseline_path) {
        Ok(contents) => {
            let baseline: serde_json::Value = serde_json::from_str(&contents)?;
            rerank::swap_gate(&baseline)?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let mut gate_evaluated = false;
    let mut gate_failed: Vec<String> = Vec::new();
    let corpus = corpus::tatoeba_path(root);
    let mut text = String::new();
    let mut results = Vec::new();
    let mut rows = String::new();
    for table in &tables {
        let within = table
            .file_name()
            .is_some_and(|n| n.to_string_lossy().ends_with("-within.tng"));
        let load_before = load_average();
        let before = typo_ime::memory::footprint();
        let ngram = corpus::open_ngram(root, table)?;
        // As the decoder does it, so the time is the rerank's own; the first pass reads the table
        // from disk, the second has it in memory.
        let mut passes = Vec::new();
        let mut lm = vec![Vec::new(); items.len()];
        for _ in 0..2 {
            let mut times = Vec::with_capacity(committed.len());
            for i in committed.clone() {
                let item = &items[i];
                let t = Instant::now();
                let group =
                    typo_ime::decoder::rerank_group(&item.candidates, item.baseline.as_ref());
                let scores: Vec<f64> = if group.len() < 2 {
                    Vec::new()
                } else {
                    group
                        .iter()
                        .map(|&g| ngram.logprob(&item.candidates[g].surface))
                        .collect()
                };
                std::hint::black_box(rerank::pick(
                    item,
                    &scores,
                    Rule {
                        lambda: 1.0,
                        tau: 1.0,
                    },
                    scale,
                ));
                times.push(t.elapsed().as_secs_f64() * 1000.0);
                lm[i] = scores;
            }
            times.sort_by(f64::total_cmp);
            passes.push(times);
        }
        let after = typo_ime::memory::footprint();
        let load = [load_before, load_average()];
        for (i, item) in items.iter().enumerate().skip(committed.end) {
            if item.group.len() >= 2 {
                lm[i] = rerank::score(&ngram, std::slice::from_ref(item)).remove(0);
            }
        }
        let (sentences, _, _) = corpus::tatoeba_sentences(root, &corpus, within)?;
        let absent = |text: &str| !sentences.iter().any(|s| s.contains(text));

        let folds = rerank::fold_rules(&items, &lm, 0, scale);
        let picks = rerank::picks(&items, &lm, &folds, scale);
        let changes = rerank::changes(&items, &picks, &absent);
        let (chosen, chosen_lm): (Vec<&rerank::Item>, Vec<&Vec<f64>>) = items[committed.clone()]
            .iter()
            .zip(&lm[committed.clone()])
            .unzip();
        let default = rerank::best(&chosen, &chosen_lm, scale);
        let default_picks = rerank::picks(
            &items[committed.clone()],
            &lm[committed.clone()],
            &[default, default],
            scale,
        );
        let default_changes = rerank::changes(&items[committed.clone()], &default_picks, &absent);

        let label = shown_path(root, table);
        let bytes = fs::metadata(table)?.len();
        let _ = writeln!(
            text,
            "{label} ({bytes} bytes)\n  fold rules: fold 0 λ={} τ={}, fold 1 λ={} τ={}",
            folds[0].lambda, folds[0].tau, folds[1].lambda, folds[1].tau
        );
        let mut per_set = Vec::new();
        let mut checks = BTreeMap::new();
        let mut word_losses = 0;
        for (s, range) in ranges.iter().enumerate() {
            let set_changes: Vec<rerank::Change> =
                changes.iter().filter(|c| c.set == s).cloned().collect();
            let [clean, typo] = [true, false].map(|clean| {
                rerank::tally(
                    &items[range.clone()],
                    &picks[range.clone()],
                    &set_changes,
                    clean,
                )
            });
            let name = sets[s]["data"].as_str().unwrap_or_default().to_owned();
            for (kind, t) in [("clean", &clean), ("typo", &typo)] {
                let _ = writeln!(
                    text,
                    "  {}",
                    rerank::render_tally(&format!("{name} {kind}"), t)
                );
            }
            word_losses += clean.word_losses + if within { 0 } else { clean.artifact_losses };
            if s == 0 {
                checks.insert("1", clean.net() >= 10 && 3 * clean.losses <= clean.wins);
                checks.insert("2", typo.net() >= 0);
            } else {
                let ok = clean.net() >= 0 && typo.net() >= 0 && clean.net() + typo.net() > 0;
                checks.insert("3", checks.get("3").copied().unwrap_or(true) && ok);
            }
            per_set.push(serde_json::json!({"data": name, "clean": clean, "typo": typo}));
        }
        checks.insert("4", word_losses == 0);
        let percentile =
            |times: &[f64], q: f64| times[((times.len() - 1) as f64 * q).round() as usize];
        let own: Vec<serde_json::Value> = passes
            .iter()
            .map(|t| {
                serde_json::json!({
                    "p50": percentile(t, 0.5),
                    "p95": percentile(t, 0.95),
                    "max": percentile(t, 1.0),
                })
            })
            .collect();
        checks.insert(
            "6 (own time)",
            passes.iter().all(|t| percentile(t, 0.95) <= 0.5),
        );
        let footprint = before.zip(after).map(|(b, a)| {
            serde_json::json!({
                "before": b.phys_footprint,
                "after": a.phys_footprint,
                "added": a.phys_footprint as i64 - b.phys_footprint as i64,
            })
        });
        let added = footprint.as_ref().and_then(|f| f["added"].as_i64());
        checks.insert(
            "7",
            bytes <= 32 << 20 && added.is_some_and(|a| a <= 2 << 20),
        );
        let _ = writeln!(
            text,
            "  own time per decode (ms), first pass p50 {:.4} p95 {:.4} max {:.3}, second p50 {:.4} p95 {:.4} max {:.3}",
            percentile(&passes[0], 0.5),
            percentile(&passes[0], 0.95),
            percentile(&passes[0], 1.0),
            percentile(&passes[1], 0.5),
            percentile(&passes[1], 0.95),
            percentile(&passes[1], 1.0)
        );
        let _ = writeln!(text, "  load average before and after: {load:?}");
        let _ = writeln!(
            text,
            "  phys_footprint added by opening it and reranking the first set: {}",
            added.map_or("unknown".to_owned(), |a| format!("{a} bytes"))
        );
        let [dclean, dtypo] = [true, false].map(|clean| {
            rerank::tally(
                &items[committed.clone()],
                &default_picks,
                &default_changes,
                clean,
            )
        });
        let _ = writeln!(
            text,
            "  default on all of the first set: λ={} τ={}",
            default.lambda, default.tau
        );
        for (kind, t) in [("clean", &dclean), ("typo", &dtypo)] {
            let _ = writeln!(
                text,
                "  {}",
                rerank::render_tally(&format!("default {kind}"), t)
            );
        }
        let mut gate_json: Option<serde_json::Value> = None;
        if gate_table(table, root)
            && let Some(gate) = &swap_gate
        {
            gate_evaluated = true;
            let committed_rule = Rule {
                lambda: decoder.params().rerank_lambda,
                tau: decoder.params().rerank_tau,
            };
            let committed_picks =
                rerank::picks(&items, &lm, &[committed_rule, committed_rule], scale);
            let committed_changes = rerank::changes(&items, &committed_picks, &absent);
            let mut committed_tallies = Vec::new();
            for (s, range) in ranges.iter().enumerate() {
                let set_changes: Vec<rerank::Change> = committed_changes
                    .iter()
                    .filter(|c| c.set == s)
                    .cloned()
                    .collect();
                for clean in [true, false] {
                    committed_tallies.push(rerank::tally(
                        &items[range.clone()],
                        &committed_picks[range.clone()],
                        &set_changes,
                        clean,
                    ));
                }
            }
            let tally_refs: Vec<&rerank::Tally> = committed_tallies.iter().collect();
            let verdicts = rerank::gate_verdicts(gate, &tally_refs);
            let passed = verdicts.iter().all(|v| v.passed);
            for verdict in verdicts.iter().filter(|v| !v.passed) {
                gate_failed.push(match verdict.tag {
                    rerank::Tag::Digit => "digit".to_owned(),
                    rerank::Tag::Latin => "latin".to_owned(),
                    rerank::Tag::KatakanaHeavy => "katakana_heavy".to_owned(),
                });
            }
            text.push_str(&rerank::render_gate(&verdicts));
            gate_json = Some(serde_json::json!({
                "rule": committed_rule,
                "verdicts": verdicts,
                "passed": passed,
            }));
        }
        let _ = writeln!(text, "  checks {checks:?}");
        let _ = writeln!(text, "  changes on the first set, fold rules:");
        let first: Vec<rerank::Change> = changes.iter().filter(|c| c.set == 0).cloned().collect();
        text.push_str(&rerank::render_changes(&first));
        let _ = writeln!(text, "  changes on the other sets, fold rules:");
        let rest: Vec<rerank::Change> = changes.iter().filter(|c| c.set != 0).cloned().collect();
        text.push_str(&rerank::render_changes(&rest));

        for (rules, list) in [("folds", &changes), ("default", &default_changes)] {
            for c in list {
                let mut row = serde_json::to_value(c)?;
                row["table"] = label.clone().into();
                row["rules"] = rules.into();
                rows.push_str(&serde_json::to_string(&row)?);
                rows.push('\n');
            }
        }
        let mut result = serde_json::json!({
            "table": label,
            "bytes": bytes,
            "sha256": sha256_hex(&fs::read(table)?),
            "within": within,
            "fold_rules": folds,
            "sets": per_set,
            "default": {"rule": default, "clean": dclean, "typo": dtypo},
            "own_time_ms": own,
            "load_average": load,
            "footprint": footprint,
            "checks": checks,
        });
        if let Some(gate) = gate_json {
            result["gate"] = gate;
        }
        results.push(result);
    }
    println!("{text}");
    if swap_gate.is_some() && !gate_evaluated {
        println!("swap gate was not evaluated because tatoeba.tng was not among the tables");
    }
    let (commit, dirty) = git_state(root);
    let report = serde_json::json!({
        "name": args.name,
        "created": utc_now(),
        "commit": commit,
        "dirty": dirty,
        "scale": scale,
        "sets": sets,
        "results": results,
    });
    let reports = root.join("reports");
    fs::create_dir_all(reports.join("runs"))?;
    fs::write(
        reports.join(format!("rerank-{}.json", args.name)),
        py::dumps_indented(&report)? + "\n",
    )?;
    fs::write(
        reports
            .join("runs")
            .join(format!("rerank-{}.jsonl", args.name)),
        rows,
    )?;
    if !gate_failed.is_empty() {
        return Err(format!("swap gate failed for {}", gate_failed.join(", ")).into());
    }
    Ok(())
}

/// The 1, 5 and 15 minute load averages, recorded beside any time.
fn load_average() -> Option<String> {
    let out = process::Command::new("sysctl")
        .args(["-n", "vm.loadavg"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    Some(text.trim().trim_matches(['{', '}']).trim().to_owned())
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The largest difference in log-probability between the mapped table and the prototype's model
/// over the evaluation sentences and the corpus.
fn check_ngram(
    root: &Path,
    table: &Path,
    lines: &Path,
    within: bool,
    order: usize,
    min: u32,
) -> Result<()> {
    use rescore::Scorer as _;
    let mapped = typo_ime::ngram::NGram::open(table)?;
    let exclude = corpus::eval_surfaces(root)?;
    let mut proto = rescore::NGram::build(
        "check",
        lines,
        rescore::Unit::Char,
        order,
        min,
        &exclude,
        within,
    )?;
    let mut texts: Vec<String> = exclude.iter().cloned().collect();
    texts.sort();
    texts.extend(
        fs::read_to_string(lines)?
            .lines()
            .map(|l| typo_ime::ngram::trim_sentence(l).to_owned()),
    );
    let pool: Vec<rescore::Entry> = texts
        .iter()
        .map(|t| rescore::Entry {
            surface: t.clone(),
            words: Vec::new(),
            delta: 0,
            rank: None,
        })
        .collect();
    let want = proto.score("", &pool)?;
    let (mut worst, mut at) = (0.0f64, 0);
    for (i, (t, w)) in texts.iter().zip(&want).enumerate() {
        let diff = (mapped.logprob(t) - w).abs() / w.abs().max(1.0);
        if diff > worst {
            (worst, at) = (diff, i);
        }
    }
    println!(
        "check: {} texts, largest relative difference {worst:.3e} ({})",
        texts.len(),
        texts.get(at).map_or("", String::as_str)
    );
    if worst > 1e-9 {
        return Err("the mapped table disagrees with the prototype".into());
    }
    Ok(())
}

#[cfg(feature = "zenz")]
fn zenz_options(args: &RescoreArgs) -> typo_ime_cli::zenz::Options {
    typo_ime_cli::zenz::Options {
        threads: args.threads,
        n_ctx: args.n_ctx,
        n_ubatch: args.n_ubatch,
        batched: args.batched,
        gpu: false,
    }
}

#[cfg(feature = "zenz")]
fn open_zenz(
    path: &Path,
    args: &RescoreArgs,
    samples: &[data::Sample],
) -> Result<Box<dyn rescore::Scorer>> {
    let mut zenz = typo_ime_cli::zenz::Zenz::open(path, &zenz_options(args))?;
    if args.greedy {
        let mut seen = HashSet::new();
        let (mut same, mut total) = (0, 0);
        for s in samples {
            if seen.insert(s.sentence.clone()) {
                let out = zenz.greedy(&s.reading, 64)?;
                total += 1;
                same += usize::from(out == s.surface);
                println!(
                    "greedy {} {} -> {out}{}",
                    s.sentence,
                    s.surface,
                    if out == s.surface { "" } else { "  *" }
                );
            }
        }
        println!("greedy conversion is the corpus surface for {same} of {total} dev readings");
    }
    Ok(Box::new(zenz))
}

/// Footprint before and after zenz opens and scores, and the time per pool of the decoder's first
/// eight candidates and of the whole pool.
#[cfg(feature = "zenz")]
fn bench_zenz(path: &Path, args: &RescoreArgs, inputs: &[rescore::Input]) -> Result<()> {
    use rescore::Scorer as _;
    use std::time::Instant;
    let mb = || typo_ime::memory::footprint().map_or(0.0, |f| f.phys_footprint as f64 / 1048576.0);
    let before = mb();
    let t = Instant::now();
    let mut zenz = typo_ime_cli::zenz::Zenz::open(path, &zenz_options(args))?;
    let open_ms = t.elapsed().as_secs_f64() * 1000.0;
    let opened = mb();
    let top8 = |i: &rescore::Input| -> Vec<rescore::Entry> {
        i.pool
            .iter()
            .filter(|e| e.rank.is_some_and(|r| r < 8))
            .cloned()
            .collect()
    };
    let t = Instant::now();
    zenz.score(&inputs[0].reading, &top8(&inputs[0]))?;
    let first_ms = t.elapsed().as_secs_f64() * 1000.0;
    let first = mb();
    println!(
        "threads {} batched {} n_ctx {} n_ubatch {}: footprint {before:.1} MB before, {opened:.1} after opening ({open_ms:.0} ms), {first:.1} after the first pool ({first_ms:.1} ms)",
        args.threads,
        args.batched,
        args.n_ctx,
        args.n_ubatch.unwrap_or(args.n_ctx)
    );
    for (label, whole) in [("top8", false), ("pool", true)] {
        let mut ms = Vec::new();
        let mut entries = 0;
        for input in inputs {
            let pool = if whole {
                input.pool.clone()
            } else {
                top8(input)
            };
            entries += pool.len();
            let t = Instant::now();
            zenz.score(&input.reading, &pool)?;
            ms.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        ms.sort_by(f64::total_cmp);
        let at = |q: f64| ms[((ms.len() - 1) as f64 * q).round() as usize];
        println!(
            "  {label}: {:.1} entries a pool, {:.2} / {:.2} / {:.2} ms (p50 / p95 / max), footprint {:.1} MB",
            entries as f64 / inputs.len() as f64,
            at(0.5),
            at(0.95),
            ms[ms.len() - 1],
            mb()
        );
    }
    if let Some(out) = &args.pools_out {
        let model = path.file_stem().and_then(|s| s.to_str()).unwrap_or("model");
        let fixture = typo_ime_cli::zenz_probe::fixture(&mut zenz, model, inputs)?;
        std::fs::write(out, serde_json::to_vec(&fixture)?)?;
        println!("wrote {} pools to {}", fixture.pools.len(), out.display());
    }
    Ok(())
}

/// What the pool's decode of the committed romaji adds to a commit.
fn bench_exact(decoder: &Decoder, samples: &[data::Sample]) -> Result<()> {
    use std::time::Instant;
    let exact = rescore::exact_decoder(decoder);
    let mut ms = Vec::new();
    for s in samples {
        let result = decoder
            .decode(&s.keys, true, eval::LIMIT)
            .map_err(|e| format!("{}: {e:?}", s.id))?;
        let Some(top) = result.candidates.first() else {
            continue;
        };
        let t = Instant::now();
        exact
            .decode(&keystrokes(&top.romaji), true, rescore::POOL_LIMIT)
            .map_err(|e| format!("{}: {e:?}", s.id))?;
        ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    ms.sort_by(f64::total_cmp);
    let at = |q: f64| ms[((ms.len() - 1) as f64 * q).round() as usize];
    println!(
        "exact decode of the committed romaji: {:.2} / {:.2} / {:.2} ms (p50 / p95 / max)",
        at(0.5),
        at(0.95),
        ms[ms.len() - 1]
    );
    Ok(())
}

#[cfg(not(feature = "zenz"))]
fn bench_zenz(_: &Path, _: &RescoreArgs, _: &[rescore::Input]) -> Result<()> {
    Err("--bench needs the zenz feature: cargo run --features zenz ...".into())
}

#[cfg(not(feature = "zenz"))]
fn open_zenz(_: &Path, _: &RescoreArgs, _: &[data::Sample]) -> Result<Box<dyn rescore::Scorer>> {
    Err("--zenz needs the zenz feature: cargo run --features zenz ...".into())
}

fn run_context_eval(
    root: &Path,
    name: &str,
    params: &str,
    max_sentences: Option<usize>,
    ngram: Option<&Path>,
) -> Result<()> {
    let params = eval::params(params, &[])?;
    let data_path = data::synthetic_path(root);
    let samples = data::first_sentences(data::load_samples(&data_path, "dev")?, max_sentences);
    let pos = context::pos_names(&root.join("data/mozc/id.def"))?;
    let start = data::open_decoder(
        root,
        DecoderParams {
            left_context: false,
            ..params.clone()
        },
        ngram,
    )?;
    let after = start.with_params(DecoderParams {
        left_context: true,
        ..params.clone()
    });
    // The gold conversions and the rid prefixes come from the rerank off, so a run with it on
    // covers the same cuts as one with it off and the two can be paired cut by cut.
    let gold = start.with_params(DecoderParams {
        left_context: false,
        rerank: false,
        ..params.clone()
    });
    let (splits, skipped) = context::splits(&gold, &samples, &pos)?;
    let outcomes = context::run(&start, &after, splits, |done, total| {
        if done % 500 == 0 || done == total {
            eprintln!("  {done}/{total}");
        }
    })?;
    let summary = context::summarize(&outcomes, skipped);
    let (commit, dirty) = git_state(root);
    let report = ContextReport {
        name,
        split: "dev",
        created: utc_now(),
        commit,
        dirty,
        params: &params,
        data: &shown_path(root, &data_path),
        max_sentences,
        context: &summary,
    };
    let reports = root.join("reports");
    let runs = reports.join("runs");
    fs::create_dir_all(&runs)?;
    fs::write(
        reports.join(format!("context-{name}.json")),
        py::dumps_indented(&report)? + "\n",
    )?;
    fs::write(
        runs.join(format!("context-{name}.jsonl")),
        context::run_lines(&outcomes)?,
    )?;
    println!("{}", context::render(name, &summary));
    println!("report: reports/context-{name}.json");
    Ok(())
}

fn run_synth(root: &Path, params: Option<&Path>, out: &Path, seed: &str) -> Result<()> {
    let canonical = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let target = out
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .map_or_else(|| canonical(Path::new(".")), canonical)
        .join(out.file_name().ok_or("--out needs a file name")?);
    if target == canonical(&data::synthetic_path(root)) {
        return Err(
            "eval/data/synthetic.jsonl is the committed set; write the new one elsewhere".into(),
        );
    }
    let params = params.map_or_else(|| Ok(GenParams::default()), GenParams::load)?;
    let sentences: Vec<synth::Sentence> =
        synth::load_sentences(&root.join("eval/corpus/sentences.tsv"))?
            .into_iter()
            .filter(|s| s.split == "dev")
            .collect();
    let records = synth::build(&Generator::new(params), &sentences, seed)?;
    let mut text = String::new();
    for record in &records {
        text += &serde_json::to_string(record)?;
        text.push('\n');
    }
    if let Some(dir) = out.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(out, text)?;
    println!(
        "wrote {} samples of {} dev sentences to {}",
        records.len(),
        sentences.len(),
        out.display()
    );
    Ok(())
}

/// The test split runs once per milestone, under a name no report has.
fn guard_test_run(reports: &Path, name: &str, milestone: Option<&str>) -> Result<()> {
    let Some(milestone) = milestone else {
        return Err(
            "--split test needs --milestone; the test split runs once per milestone".into(),
        );
    };
    let mut paths: Vec<PathBuf> = fs::read_dir(reports)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    paths.sort();
    for path in paths {
        let report: Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
        if report["split"] == "test" && report["milestone"] == milestone {
            let file = path.file_name().unwrap_or_default().to_string_lossy();
            return Err(format!(
                "milestone {} already has a test run in {file}",
                py::repr_str(milestone)
            )
            .into());
        }
    }
    if reports.join(format!("{name}.json")).exists() {
        return Err(format!("reports/{name}.json exists; pick a new name for a test run").into());
    }
    Ok(())
}

fn run_sweep(
    root: &Path,
    name: &str,
    specs: &[String],
    params: &str,
    max_sentences: Option<usize>,
    no_cases: bool,
) -> Result<()> {
    let grid = specs
        .iter()
        .map(|spec| eval::parse_grid(spec))
        .collect::<Result<Vec<_>>>()?;
    let base = serde_json::to_string(&eval::params(params, &[])?)?;
    let samples = data::first_sentences(
        data::load_samples(&data::synthetic_path(root), "dev")?,
        max_sentences,
    );
    let cases = if no_cases {
        Vec::new()
    } else {
        data::load_cases(&data::cases_path(root))?
    };
    let decoder = data::open_decoder(root, eval::params(&base, &[])?, None)?;

    let mut combos: Vec<Vec<Value>> = vec![Vec::new()];
    for (_, values) in &grid {
        combos = combos
            .into_iter()
            .flat_map(|combo| {
                values.iter().map(move |v| {
                    let mut next = combo.clone();
                    next.push(v.clone());
                    next
                })
            })
            .collect();
    }
    let relative = format!("reports/sweeps/{name}.tsv");
    let out = root.join(&relative);
    if let Some(dir) = out.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut file = fs::File::create(&out)?;
    let header: Vec<&str> = grid
        .iter()
        .map(|(field, _)| field.as_str())
        .chain(eval::SWEEP_COLUMNS.iter().map(|(column, _)| *column))
        .collect();
    writeln!(file, "{}", header.join("\t"))?;
    for (i, values) in combos.iter().enumerate() {
        let fields: Vec<(&str, Option<Value>)> = grid
            .iter()
            .zip(values)
            .map(|((field, _), v)| (field.as_str(), Some(v.clone())))
            .collect();
        let tuned = decoder.with_params(eval::params(&base, &fields)?);
        let outcomes = eval::run_samples(&tuned, &samples, |_| {})?;
        let (case_summary, _) = eval::run_cases(&tuned, &cases)?;
        let columns = eval::sweep_columns(&eval::summarize(&outcomes), &case_summary)?;
        let row: Vec<String> = values
            .iter()
            .map(py::value)
            .chain(columns.clone())
            .collect();
        writeln!(file, "{}", row.join("\t"))?;
        file.flush()?;
        let set: Vec<String> = grid
            .iter()
            .zip(values)
            .map(|((field, _), v)| format!("{field}={}", py::value(v)))
            .collect();
        println!("[{}/{}] {}", i + 1, combos.len(), set.join("  "));
        let shown: Vec<String> = eval::SWEEP_COLUMNS
            .iter()
            .zip(&columns)
            .map(|((column, _), v)| format!("{column} {v}"))
            .collect();
        println!("  {}", shown.join("  "));
    }
    println!("wrote {relative}");
    Ok(())
}

fn run_gate_curve(
    root: &Path,
    name: &str,
    params: &str,
    auto: &[i64],
    rival: &[i64],
    max_sentences: Option<usize>,
) -> Result<()> {
    // Zero margins keep every correction in the candidates; the gate is replayed on them below.
    let zero = Some(Value::from(0));
    let tuned = eval::params(
        params,
        &[("auto_margin", zero.clone()), ("rival_margin", zero)],
    )?;
    let decoder = data::open_decoder(root, tuned, None)?;
    let decode = |id: &str, keys: &[typo_ime::Keystroke], final_: bool| {
        decoder
            .decode(keys, final_, eval::LIMIT)
            .map_err(|e| format!("{id}: {e:?}"))
    };
    let mut scored = Vec::new();
    let samples = data::first_sentences(
        data::load_samples(&data::synthetic_path(root), "dev")?,
        max_sentences,
    );
    for sample in &samples {
        let result = decode(&sample.id, &sample.keys, true)?;
        scored.extend(Scored::new(&sample.kind, Some(&sample.reading), &result));
    }
    let cases = data::load_cases(&data::cases_path(root))?;
    for kind in [CaseKind::MustNotChange, CaseKind::Ambiguous] {
        for case in cases
            .iter()
            .filter(|(k, _)| *k == kind)
            .flat_map(|(_, e)| e)
        {
            let result = decode(&case.id, &case.keystrokes(), case.final_)?;
            scored.extend(Scored::new(kind.name(), None, &result));
        }
    }

    let relative = format!("reports/sweeps/gate-{name}.tsv");
    let out = root.join(&relative);
    if let Some(dir) = out.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut lines = vec![
        ["auto_margin", "rival_margin"]
            .into_iter()
            .chain(eval::GATE_COLUMNS)
            .collect::<Vec<_>>()
            .join("\t"),
    ];
    for &a in auto {
        for &r in rival {
            let row: Vec<String> = [a.to_string(), r.to_string()]
                .into_iter()
                .chain(eval::gate_row(&scored, a, r))
                .collect();
            lines.push(row.join("\t"));
        }
    }
    fs::write(&out, lines.join("\n") + "\n")?;
    let shown: Value = serde_json::from_str(params)?;
    println!("params {}", py::dumps(&shown)?);
    println!("{}", lines.join("\n"));
    println!("wrote {relative}");
    Ok(())
}

fn shown_path(root: &Path, path: &Path) -> String {
    // Lexically first: in a worktree data/ is a symlink into the main checkout, which
    // canonicalizing would write into the report.
    let given = std::env::current_dir().map_or_else(|_| path.to_path_buf(), |here| here.join(path));
    if let Ok(inside) = given.strip_prefix(root) {
        return inside.display().to_string();
    }
    let canonical = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let path = canonical(path);
    path.strip_prefix(canonical(root))
        .unwrap_or(&path)
        .display()
        .to_string()
}

fn git_state(root: &Path) -> (Option<String>, bool) {
    let run = |args: &[&str]| {
        process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
            .unwrap_or_default()
    };
    let commit = run(&["rev-parse", "HEAD"]);
    let dirty = run(&[
        "--no-optional-locks",
        "status",
        "--porcelain",
        "--untracked-files=no",
    ]);
    ((!commit.is_empty()).then_some(commit), !dirty.is_empty())
}

/// Now in UTC to the second, as datetime.isoformat gives it: 2026-10-19T05:30:00+00:00.
fn utc_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}+00:00",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_through_a_symlinked_data_dir_is_shown_from_the_root() {
        let base = std::env::temp_dir().join(format!("shown-path-{}", process::id()));
        let (root, elsewhere) = (base.join("root"), base.join("elsewhere"));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(elsewhere.join("trials")).unwrap();
        fs::write(elsewhere.join("trials/a.jsonl"), "").unwrap();
        std::os::unix::fs::symlink(&elsewhere, root.join("data")).unwrap();
        let shown = shown_path(&root, &root.join("data/trials/a.jsonl"));
        fs::remove_dir_all(&base).unwrap();
        assert_eq!(shown, "data/trials/a.jsonl");
    }

    #[test]
    fn the_gate_table_is_the_same_file_however_spelled() {
        let base = std::env::temp_dir().join(format!("gate-table-{}", process::id()));
        let root = base.join("root");
        fs::create_dir_all(root.join("data/ngram")).unwrap();
        fs::write(root.join("data/ngram/tatoeba.tng"), "").unwrap();
        fs::write(root.join("data/ngram/tatoeba-within.tng"), "").unwrap();
        assert!(gate_table(&data::ngram_path(&root, false), &root));
        assert!(gate_table(
            &root.join("data/ngram/../ngram/tatoeba.tng"),
            &root
        ));
        assert!(!gate_table(&data::ngram_path(&root, true), &root));

        let (linked, elsewhere) = (base.join("linked"), base.join("elsewhere"));
        fs::create_dir_all(elsewhere.join("ngram")).unwrap();
        fs::write(elsewhere.join("ngram/tatoeba.tng"), "").unwrap();
        fs::create_dir_all(&linked).unwrap();
        std::os::unix::fs::symlink(&elsewhere, linked.join("data")).unwrap();
        assert!(gate_table(&elsewhere.join("ngram/tatoeba.tng"), &linked));
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_partial_test_run_is_refused_before_it_spends_the_milestone() {
        let root = std::env::temp_dir().join(format!("partial-test-{}", process::id()));
        for extra in [["--max-sentences", "5"], ["--data", "other.jsonl"]] {
            let args = [
                "typo-ime",
                "eval",
                "--name",
                "t",
                "--split",
                "test",
                "--milestone",
                "M9",
            ];
            let cli = Cli::try_parse_from(args.iter().chain(&extra)).unwrap();
            let Command::Eval(eval) = cli.command else {
                unreachable!()
            };
            let err = run_eval(&root, &eval).unwrap_err().to_string();
            assert!(err.contains("whole committed set"), "{err}");
        }
        assert!(!root.exists());
    }
}
