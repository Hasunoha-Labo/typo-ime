//! The Tatoeba export the character n-gram is counted from, and the sentences an outside model
//! must not have seen.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use typo_ime::ngram::trim_sentence;

use crate::data::{self, CaseKind, Result};

/// Tatoeba's Japanese sentences (CC BY 2.0 FR), the export of 2026-10-20 as committed in
/// eval/corpus/tatoeba/, decompressed there by `just ngram`.
pub fn tatoeba_path(root: &Path) -> PathBuf {
    root.join("data/corpora/tatoeba/jpn_sentences.tsv")
}

/// SHA-256 of that file; a newer export would change the model.
pub const TATOEBA_SHA256: &str = "2a59a095d5884bf138d5f6d95a60bbdf0ca3f79c7b7d3d900eb093e2728aa163";

/// A sentence as corpus lines and held-out sentences are compared: without final punctuation
/// and spaces.
pub fn normalize(sentence: &str) -> String {
    trim_sentence(sentence).replace(' ', "")
}

/// What an outside model must not have seen: the surfaces of the evaluation and prompt
/// sentences, of the typing game's scenarios and of the hand-written cases, normalized. The English cases' surfaces are left out:
/// they are Latin letters, which the n-gram never scores, and as substrings they would drop the
/// Japanese sentences that quote a PDF or a URL.
pub fn eval_surfaces(root: &Path) -> Result<HashSet<String>> {
    let mut surfaces = HashSet::new();
    for file in [
        "eval/corpus/sentences.tsv",
        "eval/corpus/prompts.tsv",
        "eval/corpus/game.tsv",
    ] {
        for line in fs::read_to_string(root.join(file))?.lines().skip(1) {
            if let Some(surface) = line.split('\t').nth(1) {
                surfaces.insert(normalize(surface));
            }
        }
    }
    for (kind, cases) in data::load_cases(&data::cases_path(root))? {
        match kind {
            CaseKind::MustFix
            | CaseKind::MustNotChange
            | CaseKind::Ambiguous
            | CaseKind::Incomplete
            | CaseKind::Both => {}
            CaseKind::English | CaseKind::EnglishTypo | CaseKind::Deliberate => continue,
        }
        for case in cases {
            if let Some(surface) = case.str("surface") {
                surfaces.insert(normalize(surface));
            }
        }
    }
    surfaces.remove("");
    Ok(surfaces)
}

/// The hash a table's header records for the surfaces it left out: SHA-256 of the surfaces,
/// sorted, one to a line.
pub fn exclusion_hash(surfaces: &HashSet<String>) -> [u8; 32] {
    let mut sorted: Vec<&str> = surfaces.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    let mut hasher = Sha256::new();
    for surface in sorted {
        hasher.update(surface.as_bytes());
        hasher.update(b"\n");
    }
    hasher.finalize().into()
}

/// The hash of the surfaces `eval_surfaces` names in the repo as it stands.
pub fn expected_exclusion_hash(root: &Path) -> Result<[u8; 32]> {
    Ok(exclusion_hash(&eval_surfaces(root)?))
}

/// Opens the character n-gram at `path`, refusing one whose header records a hash other than
/// the surfaces the repo names now: a table built before the cases changed would otherwise
/// pass silently wherever a decoder is opened with it.
pub fn open_ngram(root: &Path, path: &Path) -> Result<typo_ime::ngram::NGram> {
    let table =
        typo_ime::ngram::NGram::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if table.excluded_hash() != expected_exclusion_hash(root)? {
        return Err(format!(
            "{}: it records other left-out surfaces than the evaluation, prompt and case \
             surfaces of this repo; rebuild it with `just ngram` or `typo-ime build-ngram`",
            path.display()
        )
        .into());
    }
    Ok(table)
}

/// Whether a corpus sentence is left out: equal to one of `exclude`, or with `within` holding
/// one.
pub fn excluded(sentence: &str, exclude: &HashSet<String>, within: bool) -> bool {
    let sentence = normalize(sentence);
    exclude.contains(&sentence) || within && exclude.iter().any(|e| sentence.contains(e.as_str()))
}

pub struct BuiltNgram {
    pub summary: typo_ime::ngram::Summary,
    pub excluded: usize,
}

/// The sentences of the pinned Tatoeba file an n-gram is counted from: the third column, without
/// final punctuation, less those `excluded` leaves out. Also returns how many were left out and
/// the hash of the surfaces left out.
pub fn tatoeba_sentences(
    root: &Path,
    corpus: &Path,
    within: bool,
) -> Result<(Vec<String>, usize, [u8; 32])> {
    let bytes = fs::read(corpus).map_err(|e| {
        format!(
            "{}: {e}; run `just ngram` to decompress it",
            corpus.display()
        )
    })?;
    let sha: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if sha != TATOEBA_SHA256 {
        return Err(format!(
            "{}: SHA-256 {sha}, not the pinned {TATOEBA_SHA256}",
            corpus.display()
        )
        .into());
    }
    let text = String::from_utf8(bytes)?;
    let exclude = eval_surfaces(root)?;
    let mut sentences = Vec::new();
    let mut left_out = 0;
    for line in text.lines() {
        let sentence = line
            .splitn(3, '\t')
            .nth(2)
            .ok_or("a line without three columns")?;
        let sentence = trim_sentence(sentence);
        if sentence.is_empty() {
            continue;
        }
        if excluded(sentence, &exclude, within) {
            left_out += 1;
            continue;
        }
        sentences.push(sentence.to_owned());
    }
    Ok((sentences, left_out, exclusion_hash(&exclude)))
}

/// Builds the n-gram from `tatoeba_sentences` and writes it to `out`.
pub fn build_ngram(
    root: &Path,
    corpus: &Path,
    out: &Path,
    within: bool,
    order: usize,
    min: u32,
) -> Result<BuiltNgram> {
    let (sentences, excluded, hash) = tatoeba_sentences(root, corpus, within)?;
    if let Some(dir) = out.parent() {
        fs::create_dir_all(dir)?;
    }
    let lines: Vec<&str> = sentences.iter().map(String::as_str).collect();
    let summary = typo_ime::ngram::build(&lines, order, min, hash, out)?;
    Ok(BuiltNgram { summary, excluded })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentences_compare_without_final_punctuation_or_spaces() {
        let exclude: HashSet<String> = ["家に着いたら連絡します", "了解しました"]
            .into_iter()
            .map(normalize)
            .collect();
        assert!(excluded("家に着いたら連絡します。", &exclude, false));
        assert!(excluded("了解 しました！", &exclude, false));
        assert!(!excluded("はい、了解しました。", &exclude, false));
        assert!(excluded("はい、了解しました。", &exclude, true));
        assert!(!excluded("家に帰ったら連絡します", &exclude, true));
        assert_eq!(normalize("今どこにいるの？"), "今どこにいるの");
    }

    #[test]
    fn the_cases_are_held_out_with_the_sentences_prompts_and_scenarios() {
        let surfaces = eval_surfaces(&data::root()).unwrap();
        assert!(surfaces.contains("家に着いたら連絡します"));
        assert!(surfaces.contains("Wi-Fiにつながらない"));
        assert!(!surfaces.contains(""));
        assert!(surfaces.iter().all(|s| *s == normalize(s)));
    }

    #[test]
    fn a_table_built_from_other_exclusions_is_refused() {
        let root = data::root();
        let path = std::env::temp_dir().join(format!("corpus-{}-stale.tng", std::process::id()));
        let other: HashSet<String> = ["何か"].into_iter().map(str::to_owned).collect();
        typo_ime::ngram::build(&["雨が降ってきた"], 3, 1, exclusion_hash(&other), &path).unwrap();
        assert!(open_ngram(&root, &path).is_err(), "a stale table opens");
        typo_ime::ngram::build(
            &["雨が降ってきた"],
            3,
            1,
            expected_exclusion_hash(&root).unwrap(),
            &path,
        )
        .unwrap();
        assert!(
            open_ngram(&root, &path).is_ok(),
            "the repo's own table is refused"
        );
    }
}
