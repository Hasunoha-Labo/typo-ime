//! SCOWL's en_US speller dictionary, which `just fetch-scowl` puts in data/scowl, expanded into
//! the words the English hypothesis offers, and the tables `build-english` writes from them.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::data::{self, CaseKind, Result};

pub fn dir(root: &Path) -> PathBuf {
    root.join("data/scowl")
}

/// SHA-256 of en_US.dic and en_US.aff in hunspell-en_US-2026.02.25.zip.
pub const DIC_SHA256: &str = "ab012ae86ce4b46b60db5b150869288de9c4a87bc747911764e582125b1b961e";
pub const AFF_SHA256: &str = "526e1dc32d1c0e8806dd72809c017b5546f2104b08b9424a4c47311aca526cca";

/// One prefix or suffix rule: strip these letters, add those, where the condition matches.
struct Rule {
    strip: String,
    add: String,
    condition: Vec<Class>,
}

/// One character of a rule's condition.
enum Class {
    Any,
    Of(Vec<char>),
    NotOf(Vec<char>),
}

impl Class {
    fn matches(&self, c: char) -> bool {
        match self {
            Class::Any => true,
            Class::Of(set) => set.contains(&c),
            Class::NotOf(set) => !set.contains(&c),
        }
    }
}

fn condition(text: &str) -> Result<Vec<Class>> {
    let mut classes = Vec::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        classes.push(match c {
            '.' => Class::Any,
            '[' => {
                let mut set = Vec::new();
                let mut negated = false;
                loop {
                    match chars.next() {
                        Some(']') => break,
                        Some('^') if set.is_empty() && !negated => negated = true,
                        Some(c) => set.push(c),
                        None => return Err(format!("unclosed condition {text}").into()),
                    }
                }
                if negated {
                    Class::NotOf(set)
                } else {
                    Class::Of(set)
                }
            }
            c => Class::Of(vec![c]),
        });
    }
    Ok(classes)
}

struct Affix {
    prefix: bool,
    cross: bool,
    rules: Vec<Rule>,
}

impl Affix {
    fn apply(&self, word: &str) -> Vec<String> {
        let chars: Vec<char> = word.chars().collect();
        let mut out = Vec::new();
        for rule in &self.rules {
            let n = rule.condition.len();
            if n > chars.len() {
                continue;
            }
            let at = if self.prefix { 0 } else { chars.len() - n };
            if !rule
                .condition
                .iter()
                .zip(&chars[at..at + n])
                .all(|(class, &c)| class.matches(c))
            {
                continue;
            }
            if self.prefix {
                if let Some(rest) = word.strip_prefix(rule.strip.as_str()) {
                    out.push(format!("{}{rest}", rule.add));
                }
            } else if let Some(rest) = word.strip_suffix(rule.strip.as_str()) {
                out.push(format!("{rest}{}", rule.add));
            }
        }
        out
    }
}

/// The affixes of an .aff file by flag, and the flag that marks a stem never to suggest.
struct Aff {
    affixes: Vec<(char, Affix)>,
    nosuggest: Option<char>,
}

fn parse_aff(text: &str) -> Result<Aff> {
    let mut affixes = Vec::new();
    let mut nosuggest = None;
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        match parts.as_slice() {
            ["NOSUGGEST", flag] => nosuggest = flag.chars().next(),
            [kind @ ("PFX" | "SFX"), flag, cross @ ("Y" | "N"), n] => {
                let flag = flag.chars().next().ok_or("an empty flag")?;
                let mut rules = Vec::new();
                for _ in 0..n.parse::<usize>()? {
                    let line = lines.next().ok_or("an affix ends early")?;
                    let p: Vec<&str> = line.split_whitespace().collect();
                    let [_, _, strip, add, rest @ ..] = p.as_slice() else {
                        return Err(format!("a short affix line: {line}").into());
                    };
                    let none = |s: &str| {
                        if s == "0" {
                            String::new()
                        } else {
                            s.to_owned()
                        }
                    };
                    if add.contains('/') {
                        return Err(format!("continuation classes are not read: {line}").into());
                    }
                    rules.push(Rule {
                        strip: none(strip),
                        add: none(add),
                        condition: condition(rest.first().copied().unwrap_or("."))?,
                    });
                }
                affixes.push((
                    flag,
                    Affix {
                        prefix: *kind == "PFX",
                        cross: *cross == "Y",
                        rules,
                    },
                ));
            }
            _ => {}
        }
    }
    Ok(Aff { affixes, nosuggest })
}

/// Every form a .dic and its .aff spell, stems marked never to suggest left out, in .dic order;
/// also returns how many stems were left out.
pub fn expand(dic: &str, aff: &str) -> Result<(Vec<String>, usize)> {
    let Aff { affixes, nosuggest } = parse_aff(aff)?;
    let mut forms = Vec::new();
    let mut skipped = 0;
    for line in dic.lines().skip(1) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (stem, flags) = line.split_once('/').unwrap_or((line, ""));
        if nosuggest.is_some_and(|f| flags.contains(f)) {
            skipped += 1;
            continue;
        }
        let of = |prefix: bool| {
            affixes
                .iter()
                .filter(move |(f, a)| a.prefix == prefix && flags.contains(*f))
                .map(|(_, a)| a)
        };
        let mut words: Vec<String> = vec![stem.to_owned()];
        let mut suffixed: Vec<(String, bool)> = Vec::new();
        for affix in of(false) {
            suffixed.extend(affix.apply(stem).into_iter().map(|w| (w, affix.cross)));
        }
        words.extend(suffixed.iter().map(|(w, _)| w.clone()));
        for affix in of(true) {
            words.extend(affix.apply(stem));
            if affix.cross {
                for (w, cross) in &suffixed {
                    if *cross {
                        words.extend(affix.apply(w));
                    }
                }
            }
        }
        let mut seen = HashSet::new();
        words.retain(|w| seen.insert(w.clone()));
        forms.extend(words);
    }
    Ok((forms, skipped))
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn read_pinned(path: &Path, sha: &str) -> Result<String> {
    let bytes =
        fs::read(path).map_err(|e| format!("{}: {e}; run `just fetch-scowl`", path.display()))?;
    let got = sha256(&bytes);
    if got != sha {
        return Err(format!("{}: SHA-256 {got}, not the pinned {sha}", path.display()).into());
    }
    Ok(String::from_utf8(bytes)?)
}

/// The forms the English hypothesis offers: those of the pinned dictionary spelled with a to z
/// and A to Z only. Also returns every form expanded and the stems left out.
pub fn words(root: &Path) -> Result<(Vec<String>, usize, usize)> {
    let dir = dir(root);
    let dic = read_pinned(&dir.join("en_US.dic"), DIC_SHA256)?;
    let aff = read_pinned(&dir.join("en_US.aff"), AFF_SHA256)?;
    let (forms, skipped) = expand(&dic, &aff)?;
    let all = forms.len();
    let kept = forms
        .into_iter()
        .filter(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_alphabetic()))
        .collect();
    Ok((kept, all, skipped))
}

/// Keys the letter n-gram must not have seen: every key a case types that the hypothesis could
/// spell, and every word an english_typo case means.
pub fn case_keys(root: &Path) -> Result<HashSet<String>> {
    let mut keys = HashSet::new();
    for (kind, cases) in data::load_cases(&data::cases_path(root))? {
        for case in cases {
            keys.insert(case.keys.clone());
            match kind {
                CaseKind::EnglishTypo => {
                    keys.extend(case.str("intended").map(str::to_owned));
                }
                CaseKind::MustFix
                | CaseKind::MustNotChange
                | CaseKind::Ambiguous
                | CaseKind::Incomplete
                | CaseKind::English
                | CaseKind::Both
                | CaseKind::Deliberate => {}
            }
        }
    }
    keys.retain(|k| typo_ime::english::is_key(k));
    Ok(keys)
}

pub struct Built {
    pub forms: usize,
    pub expanded: usize,
    pub skipped: usize,
    pub keys: usize,
    pub words_len: usize,
    /// For the full letter n-gram and the one without the case keys: keys counted, keys left
    /// out, and the file's length.
    pub letters: [(usize, usize, usize); 2],
}

/// Writes `name` in `out` through a temporary file, since other worktrees can share data/ and
/// read it meanwhile.
fn place<T>(out: &Path, name: &str, write: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    let tmp = out.join(format!(".{name}.{}", std::process::id()));
    let made = write(&tmp)?;
    fs::rename(&tmp, out.join(name))?;
    Ok(made)
}

/// Writes the word table and both letter n-grams into `out`.
pub fn build(root: &Path, out: &Path, order: usize) -> Result<Built> {
    let (forms, expanded, skipped) = words(root)?;
    fs::create_dir_all(out)?;
    let (keys, words_len) = place(out, data::ENGLISH_WORDS, |path| {
        Ok(typo_ime::english::build_words(
            forms.iter().map(String::as_str),
            path,
        )?)
    })?;
    let mut all: Vec<String> = forms.iter().map(|f| f.to_ascii_lowercase()).collect();
    all.sort_unstable();
    all.dedup();
    let held = case_keys(root)?;
    let mut letters = [(0, 0, 0); 2];
    for (i, (name, within)) in [
        (data::ENGLISH_LETTERS, false),
        (data::ENGLISH_LETTERS_WITHIN, true),
    ]
    .into_iter()
    .enumerate()
    {
        let lines: Vec<&str> = all
            .iter()
            .map(String::as_str)
            .filter(|k| !within || !held.contains(*k))
            .collect();
        let excluded = if within {
            crate::corpus::exclusion_hash(&held)
        } else {
            [0; 32]
        };
        let len = place(out, name, |path| {
            Ok(typo_ime::ngram::build(&lines, order, 1, excluded, path)?.file_len)
        })?;
        letters[i] = (lines.len(), all.len() - lines.len(), len);
    }
    Ok(Built {
        forms: forms.len(),
        expanded,
        skipped,
        keys,
        words_len,
        letters,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const AFF: &str = "NOSUGGEST !\n\
        PFX U Y 1\n\
        PFX U 0 un .\n\
        SFX D Y 4\n\
        SFX D 0 d e\n\
        SFX D y ied [^aeiou]y\n\
        SFX D 0 ed [^ey]\n\
        SFX D 0 ed [aeiou]y\n\
        SFX S N 1\n\
        SFX S 0 s .\n";

    #[test]
    fn expands_stems_by_their_rules() {
        let dic = "5\ntie/UD\ncry/D\nplay/DS\nhello\nbadword/!\n";
        let (forms, skipped) = expand(dic, AFF).unwrap();
        assert_eq!(skipped, 1);
        assert_eq!(
            forms,
            [
                "tie", "tied", "untie", "untied", "cry", "cried", "play", "played", "plays",
                "hello"
            ]
        );
    }

    #[test]
    fn a_suffix_without_cross_products_takes_no_prefix() {
        let dic = "1\nlock/US\n";
        let (forms, _) = expand(dic, AFF).unwrap();
        assert_eq!(forms, ["lock", "locks", "unlock"]);
    }
}
