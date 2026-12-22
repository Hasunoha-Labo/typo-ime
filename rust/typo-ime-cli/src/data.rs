//! The evaluation inputs: the synthetic samples, the hand-written cases and the paths to them.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use typo_ime::{Keystroke, keystrokes};

pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Result<T> = std::result::Result<T, Error>;

pub const ERROR_KINDS: [&str; 4] = ["substitution", "omission", "insertion", "transposition"];

/// The repository root: the nearest directory above the current one that holds rust/Cargo.toml.
pub fn root() -> PathBuf {
    let here = std::env::current_dir().expect("a current directory");
    here.ancestors()
        .find(|dir| dir.join("rust/Cargo.toml").is_file())
        .map_or(here.clone(), Path::to_path_buf)
}

pub fn lexicon_path(root: &Path) -> PathBuf {
    root.join("data/lexicon/mozc.tlex")
}

/// The character n-gram the decoder reranks with; `within` names the build without every
/// sentence that holds an evaluation, prompt or case sentence.
pub fn ngram_path(root: &Path, within: bool) -> PathBuf {
    root.join(if within {
        "data/ngram/tatoeba-within.tng"
    } else {
        "data/ngram/tatoeba.tng"
    })
}

/// The English word list and letter n-grams `build-english` writes, in data/english; the n-gram
/// named -within was counted without every key a case types or means.
pub const ENGLISH_WORDS: &str = "words.tew";
pub const ENGLISH_LETTERS: &str = "letters.tng";
pub const ENGLISH_LETTERS_WITHIN: &str = "letters-within.tng";

pub fn english_dir(root: &Path) -> PathBuf {
    root.join("data/english")
}

pub fn synthetic_path(root: &Path) -> PathBuf {
    root.join("eval/data/synthetic.jsonl")
}

pub fn cases_path(root: &Path) -> PathBuf {
    root.join("eval/cases/handwritten.toml")
}

pub fn open_lexicon(root: &Path) -> Result<typo_ime::Lexicon> {
    let path = lexicon_path(root);
    typo_ime::Lexicon::open(&path).map_err(|e| {
        format!(
            "{}: {e}; run `just lexicon` to build it from data/mozc",
            path.display()
        )
        .into()
    })
}

/// A decoder over the lexicon with `params`, and with the character n-gram at `ngram`, or at
/// `data/ngram/tatoeba-within.tng` when that is not given, if the file is there. The rerank needs
/// it, so a missing table is an error only then.
pub fn open_decoder(
    root: &Path,
    params: typo_ime::DecoderParams,
    ngram: Option<&Path>,
) -> Result<typo_ime::Decoder> {
    open_decoder_with(root, params, ngram, None)
}

/// `open_decoder`, also with the English letter n-gram at `letters`, or at
/// `data/english/letters-within.tng` when that is not given, beside the word list. The English
/// hypothesis needs both, so missing tables are an error only then.
pub fn open_decoder_with(
    root: &Path,
    params: typo_ime::DecoderParams,
    ngram: Option<&Path>,
    letters: Option<&Path>,
) -> Result<typo_ime::Decoder> {
    use std::sync::Arc;
    let (rerank, english) = (params.rerank, params.english);
    let mut decoder = typo_ime::Decoder::new(Arc::new(open_lexicon(root)?), params);
    let path = ngram.map_or_else(|| ngram_path(root, true), Path::to_path_buf);
    if path.exists() || rerank || ngram.is_some() {
        let table = crate::corpus::open_ngram(root, &path)?;
        decoder = decoder.with_ngram(Some(Arc::new(table)));
    }
    let words = english_dir(root).join(ENGLISH_WORDS);
    let letters = letters.map_or_else(
        || english_dir(root).join(ENGLISH_LETTERS_WITHIN),
        Path::to_path_buf,
    );
    if words.exists() && letters.exists() || english {
        let tables = typo_ime::english::English::open(&words, &letters).map_err(|e| {
            format!(
                "{} or {}: {e}; run `just english` to build them",
                words.display(),
                letters.display()
            )
        })?;
        decoder = decoder.with_english(Some(Arc::new(tables)));
    }
    Ok(decoder)
}

#[derive(Clone, Debug)]
pub struct Sample {
    pub id: String,
    pub sentence: String,
    pub split: String,
    pub kind: String,
    pub reading: String,
    pub surface: String,
    pub intended: String,
    pub typed: String,
    pub error_kinds: Vec<String>,
    pub edits: Vec<Edit>,
    pub keys: Vec<Keystroke>,
}

/// One injected error: `intended[pos..pos + intended.len()]` was typed as `typed`. Errors never
/// overlap, so they map positions in the intended romaji to positions in the keys.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Edit {
    pub kind: String,
    pub pos: usize,
    pub intended: String,
    pub typed: String,
}

#[derive(Deserialize)]
struct Row {
    id: String,
    sentence: String,
    split: String,
    kind: String,
    reading: String,
    surface: String,
    intended: String,
    typed: String,
    errors: Vec<Edit>,
    keys: Vec<(String, f64, f64)>,
}

pub fn load_samples(path: &Path, split: &str) -> Result<Vec<Sample>> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut samples = Vec::new();
    for line in text.lines() {
        let row: Row = serde_json::from_str(line)?;
        if row.split != split {
            continue;
        }
        let keys = row
            .keys
            .iter()
            .map(|(k, x, y)| {
                let mut chars = k.chars();
                match (chars.next(), chars.next()) {
                    (Some(key), None) => Ok(Keystroke::at(key, *x, *y)),
                    _ => Err(format!("{}: key {k:?} is not one character", row.id)),
                }
            })
            .collect::<std::result::Result<_, _>>()?;
        samples.push(Sample {
            id: row.id,
            sentence: row.sentence,
            split: row.split,
            kind: row.kind,
            reading: row.reading,
            surface: row.surface,
            intended: row.intended,
            typed: row.typed,
            error_kinds: row.errors.iter().map(|e| e.kind.clone()).collect(),
            edits: row.errors,
            keys,
        });
    }
    Ok(samples)
}

pub fn load_burned(path: &Path) -> Result<HashSet<String>> {
    if !path.exists() {
        return Ok(HashSet::new());
    }
    Ok(fs::read_to_string(path)?
        .lines()
        .map(|line| line.split('#').next().unwrap_or("").trim())
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

/// The samples of the first `n` sentences, in file order.
pub fn first_sentences(samples: Vec<Sample>, n: Option<usize>) -> Vec<Sample> {
    let Some(n) = n else {
        return samples;
    };
    let mut keep: Vec<String> = Vec::new();
    for s in &samples {
        if !keep.contains(&s.sentence) {
            keep.push(s.sentence.clone());
        }
    }
    keep.truncate(n);
    samples
        .into_iter()
        .filter(|s| keep.contains(&s.sentence))
        .collect()
}

/// What a hand-written case asserts; its name is the table name in the cases file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CaseKind {
    MustFix,
    MustNotChange,
    Ambiguous,
    Incomplete,
    English,
    EnglishTypo,
    Both,
    Deliberate,
}

impl CaseKind {
    pub const ALL: [CaseKind; 8] = [
        CaseKind::MustFix,
        CaseKind::MustNotChange,
        CaseKind::Ambiguous,
        CaseKind::Incomplete,
        CaseKind::English,
        CaseKind::EnglishTypo,
        CaseKind::Both,
        CaseKind::Deliberate,
    ];

    pub fn name(self) -> &'static str {
        match self {
            CaseKind::MustFix => "must_fix",
            CaseKind::MustNotChange => "must_not_change",
            CaseKind::Ambiguous => "ambiguous",
            CaseKind::Incomplete => "incomplete",
            CaseKind::English => "english",
            CaseKind::EnglishTypo => "english_typo",
            CaseKind::Both => "both",
            CaseKind::Deliberate => "deliberate",
        }
    }

    pub fn parse(name: &str) -> Option<CaseKind> {
        CaseKind::ALL.into_iter().find(|k| k.name() == name)
    }

    /// The fields a case of this kind must have.
    pub fn required(self) -> &'static [&'static str] {
        match self {
            CaseKind::MustFix => &["id", "keys", "final", "intended", "reading", "errors"],
            CaseKind::MustNotChange => &["id", "keys", "final", "reading"],
            CaseKind::Ambiguous => &["id", "keys", "final", "alternatives"],
            CaseKind::Incomplete => &["id", "keys", "final", "reading", "pending"],
            CaseKind::English => &["id", "keys", "final", "surface", "top_n"],
            CaseKind::EnglishTypo => &["id", "keys", "final", "surface", "top_n", "intended"],
            CaseKind::Both => &["id", "keys", "final", "reading", "english", "top_n"],
            CaseKind::Deliberate => &["id", "keys", "final", "source"],
        }
    }
}

/// One hand-written case. Fields beyond these stay in `table` for the checks that read them.
#[derive(Clone, Debug)]
pub struct Case {
    pub id: String,
    pub keys: String,
    pub final_: bool,
    pub table: toml::Table,
}

impl Case {
    pub fn keystrokes(&self) -> Vec<Keystroke> {
        keystrokes(&self.keys)
    }

    pub fn str(&self, field: &str) -> Option<&str> {
        self.table.get(field).and_then(|v| v.as_str())
    }

    pub fn int(&self, field: &str) -> Option<i64> {
        self.table.get(field).and_then(|v| v.as_integer())
    }

    pub fn strings(&self, field: &str) -> Vec<String> {
        self.table
            .get(field)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Cases by kind, kinds in file order.
pub type Cases = Vec<(CaseKind, Vec<Case>)>;

pub fn load_cases(path: &Path) -> Result<Cases> {
    let shown = path.display();
    let doc: toml::Table = fs::read_to_string(path)?.parse()?;
    let mut cases = Vec::new();
    let mut ids = HashSet::new();
    for (name, entries) in doc {
        let Some(kind) = CaseKind::parse(&name) else {
            return Err(format!("{shown}: unknown case kind {name}").into());
        };
        let entries = entries
            .as_array()
            .ok_or_else(|| format!("{shown}: {name} is not an array of tables"))?;
        let mut list = Vec::new();
        for entry in entries {
            let table = entry
                .as_table()
                .ok_or_else(|| format!("{shown}: {name} has an entry that is not a table"))?
                .clone();
            let id = table.get("id").and_then(|v| v.as_str()).unwrap_or("?");
            let missing: Vec<&str> = kind
                .required()
                .iter()
                .copied()
                .filter(|f| !table.contains_key(*f))
                .collect();
            if !missing.is_empty() {
                return Err(format!("{shown}: {name} {id} lacks {missing:?}").into());
            }
            if !ids.insert(id.to_owned()) {
                return Err(format!("{shown}: duplicate case id {id}").into());
            }
            let case = Case {
                id: id.to_owned(),
                keys: table["keys"]
                    .as_str()
                    .ok_or("keys must be a string")?
                    .to_owned(),
                final_: table["final"].as_bool().ok_or("final must be a boolean")?,
                table,
            };
            let bad: Vec<String> = case
                .strings("errors")
                .into_iter()
                .filter(|e| !ERROR_KINDS.contains(&e.as_str()))
                .collect();
            if !bad.is_empty() {
                return Err(format!("{shown}: {} has unknown error kinds {bad:?}", case.id).into());
            }
            list.push(case);
        }
        cases.push((kind, list));
    }
    Ok(cases)
}
