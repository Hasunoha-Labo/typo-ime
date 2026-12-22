//! Flags the long dash (U+2014) and a short list of stock English filler words in Markdown.
//!
//! Japanese text is never touched: the only non-ASCII character checked is U+2014, and the
//! words match at ASCII letter boundaries, so they are found inside mixed text such as "robustな".
//! A line that contains `lint-prose: ignore` is skipped.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::data::Result;
use crate::py;

pub const DEFAULT_PATHS: [&str; 3] = ["README.md", "AGENTS.md", "docs"];
const IGNORE_MARKER: &str = "lint-prose: ignore";
const LONG_DASH: char = '\u{2014}';
const LONG_DASH_MESSAGE: &str = "long dash (U+2014); use a comma, colon, parentheses or a period";

const WORDS: [&str; 20] = [
    "delve",
    "delves",
    "delved",
    "delving",
    "seamless",
    "seamlessly",
    "robust",
    "robustness",
    "robustly",
    "leverage",
    "leverages",
    "leveraged",
    "leveraging",
    "tapestry",
    "cutting-edge",
    "cutting edge",
    "game-changer",
    "game changer",
    "game-changers",
    "game changers",
];

/// (line number, message) for each finding in one document.
pub fn check_text(text: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.contains(IGNORE_MARKER) {
            continue;
        }
        if line.contains(LONG_DASH) {
            found.push((i + 1, LONG_DASH_MESSAGE.to_owned()));
        }
        let bytes = line.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            let after_letter = at > 0 && bytes[at - 1].is_ascii_alphabetic();
            let word = (!after_letter)
                .then(|| {
                    WORDS.iter().find(|w| {
                        let end = at + w.len();
                        end <= bytes.len()
                            && bytes[at..end].eq_ignore_ascii_case(w.as_bytes())
                            && !bytes.get(end).is_some_and(u8::is_ascii_alphabetic)
                    })
                })
                .flatten();
            match word {
                Some(w) => {
                    let matched = &line[at..at + w.len()];
                    found.push((i + 1, format!("filler word {}", py::repr_str(matched))));
                    at += w.len();
                }
                None => at += 1,
            }
        }
    }
    found
}

/// Markdown files under the paths: directories expanded, missing paths dropped, and a file
/// reached twice, as through the CLAUDE.md symlink, kept once.
pub fn markdown_files(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for path in paths {
        let mut candidates = Vec::new();
        if path.is_dir() {
            collect_markdown(path, &mut candidates);
            candidates.sort();
        } else if path.is_file() {
            candidates.push(path.clone());
        }
        for candidate in candidates {
            let key = fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
            if seen.insert(key) {
                files.push(candidate);
            }
        }
    }
    files
}

fn collect_markdown(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_markdown(&path, out);
        } else if path.extension().is_some_and(|e| e == "md") {
            out.push(path);
        }
    }
}

/// The findings as `path:line: message`, paths shown from the root when they are under it.
pub fn run(root: &Path, paths: &[PathBuf]) -> Result<Vec<String>> {
    let paths: Vec<PathBuf> = if paths.is_empty() {
        DEFAULT_PATHS.iter().map(|p| root.join(p)).collect()
    } else {
        paths.to_vec()
    };
    let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut lines = Vec::new();
    for path in markdown_files(&paths) {
        let text = fs::read_to_string(&path)?;
        let shown = fs::canonicalize(&path)
            .ok()
            .and_then(|p| p.strip_prefix(&root).ok().map(Path::to_path_buf))
            .unwrap_or_else(|| path.clone());
        for (number, message) in check_text(&text) {
            lines.push(format!("{}:{number}: {message}", shown.display()));
        }
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flagged_lines(text: &str) -> Vec<usize> {
        let mut lines: Vec<usize> = check_text(text).into_iter().map(|(n, _)| n).collect();
        lines.dedup();
        lines
    }

    #[test]
    fn flags_filler() {
        for text in [
            "It was \u{2014} as expected \u{2014} slow.",
            "We delve into the data.",
            "Delving deeper.",
            "A seamless flow, seamlessly.",
            "A robust decoder and its robustness.",
            "This leverages the lexicon; leveraged and leveraging too.",
            "A rich tapestry of keys.",
            "A cutting-edge model and a cutting edge one.",
            "A game-changer, two game changers.",
            "robustなデコーダ",
        ] {
            assert_eq!(flagged_lines(text), [1], "{text}");
        }
    }

    #[test]
    fn passes_ordinary_text() {
        for text in [
            "誤入力に強いローマ字変換。",
            "デコーダ――ローマ字──かな",
            "コーヒーとレイアウトのキー間隔",
            "An en dash 1\u{2013}2 and a hyphen-ated word are fine.",
            "Names like robustify or delvers continue the word, so they pass.",
            "The delver and the tapestries are different words.",
        ] {
            assert_eq!(flagged_lines(text), [] as [usize; 0], "{text}");
        }
    }

    #[test]
    fn reports_each_word_as_it_was_written() {
        assert_eq!(
            check_text("Delving, seamlessly"),
            [
                (1, "filler word 'Delving'".to_owned()),
                (1, "filler word 'seamlessly'".to_owned())
            ]
        );
    }

    #[test]
    fn reports_each_line_number() {
        assert_eq!(
            flagged_lines("clean\nwith \u{2014} dash\nclean\nseamless\n"),
            [2, 4]
        );
    }

    #[test]
    fn the_ignore_marker_skips_only_its_line() {
        let text = "robust to typos <!-- lint-prose: ignore -->\nrobust to typos\n";
        assert_eq!(flagged_lines(text), [2]);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lint-prose-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reports_the_file_and_line() {
        let dir = scratch("file");
        let doc = dir.join("note.md");
        fs::write(&doc, "fine\nA seamless thing\n").unwrap();
        let lines = run(Path::new("/nonexistent"), std::slice::from_ref(&doc)).unwrap();
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].ends_with("note.md:2: filler word 'seamless'"),
            "{}",
            lines[0]
        );
    }

    #[test]
    fn walks_markdown_in_directories_and_skips_missing_paths() {
        let dir = scratch("walk");
        let docs = dir.join("docs");
        fs::create_dir_all(&docs).unwrap();
        fs::write(docs.join("a.md"), "ok\n").unwrap();
        fs::write(docs.join("b.md"), "leverage it\n").unwrap();
        fs::write(docs.join("c.txt"), "leverage it\n").unwrap();
        let lines = run(&dir, &[docs, dir.join("missing")]).unwrap();
        assert_eq!(lines, ["docs/b.md:1: filler word 'leverage'"]);
    }

    #[test]
    fn passes_a_clean_japanese_document() {
        let dir = scratch("clean");
        let doc = dir.join("ok.md");
        fs::write(&doc, "# 概要\n\nローマ字の誤入力を直す。\n").unwrap();
        assert!(run(&dir, &[doc]).unwrap().is_empty());
    }

    #[test]
    fn a_symlinked_duplicate_is_reported_once() {
        let dir = scratch("link");
        let real = dir.join("AGENTS.md");
        fs::write(&real, "seamless\n").unwrap();
        let link = dir.join("CLAUDE.md");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert_eq!(run(&dir, &[real, link]).unwrap().len(), 1);
    }
}
