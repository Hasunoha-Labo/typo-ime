//! English words the keys may spell in Latin letters (decoder.rs): a word list that maps each
//! word's lowercase spelling, its key, to the forms it is written in, and a letter n-gram over the
//! keys (ngram.rs) that also prices keys the list lacks. Both are read-only files that are
//! memory-mapped, like the lexicon.
//!
//! Layout of the word file, little-endian:
//! - header: magic, version, the number of keys, then the fst's offset and length and the forms'
//!   offset and length
//! - an fst map from each key to where its forms start in the forms section
//! - the forms of each key in byte order, separated by tabs, each key's ending with a newline

use std::fs::{self, File};
use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use memmap2::Mmap;

use crate::lexicon::Mapped;
use crate::ngram::NGram;

const MAGIC: &[u8; 8] = b"TYPOENW1";
const VERSION: u64 = 1;
const HEADER_LEN: usize = 56;
/// The share of the hypothesis' probability that rests on the word list; the letter n-gram has
/// the rest.
const LISTED_SHARE: f64 = 0.5;

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

/// Whether `key` is what the English hypothesis can spell: one or more letters a to z.
pub fn is_key(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| b.is_ascii_lowercase())
}

/// Writes the word file for `forms`, each a word spelled with a to z and A to Z only, to `out`.
/// Returns the number of keys and the file's length.
pub fn build_words<'a>(
    forms: impl IntoIterator<Item = &'a str>,
    out: &Path,
) -> io::Result<(usize, usize)> {
    let mut pairs: Vec<(String, &str)> = Vec::new();
    for form in forms {
        if form.is_empty() || !form.bytes().all(|b| b.is_ascii_alphabetic()) {
            return Err(invalid(&format!("not a word of letters: {form:?}")));
        }
        pairs.push((form.to_ascii_lowercase(), form));
    }
    pairs.sort_unstable();
    pairs.dedup();
    let mut map = fst::MapBuilder::memory();
    let mut text = Vec::new();
    let mut keys = 0;
    for (i, (key, form)) in pairs.iter().enumerate() {
        if i == 0 || pairs[i - 1].0 != *key {
            if i > 0 {
                text.push(b'\n');
            }
            map.insert(key, text.len() as u64)
                .map_err(|e| invalid(&e.to_string()))?;
            keys += 1;
        } else {
            text.push(b'\t');
        }
        text.extend_from_slice(form.as_bytes());
    }
    if !text.is_empty() {
        text.push(b'\n');
    }
    let map = map.into_inner().map_err(|e| invalid(&e.to_string()))?;
    let mut file = Vec::with_capacity(HEADER_LEN + map.len() + text.len());
    file.extend_from_slice(MAGIC);
    let forms_offset = HEADER_LEN + map.len();
    for value in [
        VERSION,
        keys as u64,
        HEADER_LEN as u64,
        map.len() as u64,
        forms_offset as u64,
        text.len() as u64,
    ] {
        file.extend_from_slice(&value.to_le_bytes());
    }
    file.extend_from_slice(&map);
    file.extend_from_slice(&text);
    fs::write(out, &file)?;
    Ok((keys, file.len()))
}

/// The word file, mapped.
pub struct Words {
    map: Arc<Mmap>,
    fst: fst::Map<Mapped>,
    forms: Range<usize>,
    keys: usize,
    pub file_len: usize,
}

impl Words {
    pub fn open(path: &Path) -> io::Result<Words> {
        // SAFETY: the file is written once by `build_words` and only read afterwards.
        let map = Arc::new(unsafe { Mmap::map(&File::open(path)?)? });
        if map.len() < HEADER_LEN || &map[..8] != MAGIC || u64_at(&map, 8) != VERSION {
            return Err(invalid("not an English word file of this version"));
        }
        let keys = u64_at(&map, 16) as usize;
        let (fst_offset, fst_len) = (u64_at(&map, 24) as usize, u64_at(&map, 32) as usize);
        let (forms_offset, forms_len) = (u64_at(&map, 40) as usize, u64_at(&map, 48) as usize);
        if fst_offset != HEADER_LEN
            || fst_offset.checked_add(fst_len) != Some(forms_offset)
            || forms_offset.checked_add(forms_len) != Some(map.len())
            || std::str::from_utf8(&map[forms_offset..]).is_err()
        {
            return Err(invalid("English word sections disagree with the header"));
        }
        Ok(Words {
            fst: fst::Map::new(Mapped::new(map.clone(), fst_offset..forms_offset))
                .map_err(|e| invalid(&e.to_string()))?,
            forms: forms_offset..map.len(),
            file_len: map.len(),
            keys,
            map,
        })
    }

    /// How many keys the list has.
    pub fn len(&self) -> usize {
        self.keys
    }

    pub fn is_empty(&self) -> bool {
        self.keys == 0
    }

    /// The forms the list writes `key` in, in byte order, or None when it lacks the key.
    pub fn forms(&self, key: &str) -> Option<impl Iterator<Item = &str>> {
        let start = self.forms.start + self.fst.get(key)? as usize;
        let text = std::str::from_utf8(&self.map[start..self.forms.end]).ok()?;
        let line = text.split('\n').next()?;
        Some(line.split('\t'))
    }
}

/// The word list and the letter n-gram the English hypothesis is priced with.
pub struct English {
    pub words: Words,
    pub letters: NGram,
}

impl English {
    pub fn open(words: &Path, letters: &Path) -> io::Result<English> {
        Ok(English {
            words: Words::open(words)?,
            letters: NGram::open(letters)?,
        })
    }

    /// −ln of the probability that the keys spell an English word: an even mix of a listed key
    /// drawn uniformly and the letter n-gram's probability of the keys as a whole word.
    pub fn nats(&self, key: &str) -> f64 {
        let letters = (1.0 - LISTED_SHARE).ln() + self.letters.logprob(key);
        if self.words.forms(key).is_none() {
            return -letters;
        }
        let listed = (LISTED_SHARE / self.words.len() as f64).ln();
        let (hi, lo) = if listed > letters {
            (listed, letters)
        } else {
            (letters, listed)
        };
        -(hi + (lo - hi).exp().ln_1p())
    }

    /// The forms to offer for `key`, best first: the key itself when the list has it, then the
    /// list's other forms of it, then the key when the list lacks it.
    pub fn forms<'a>(&'a self, key: &'a str) -> Vec<&'a str> {
        let listed: Vec<&str> = self
            .words
            .forms(key)
            .map_or_else(Vec::new, Iterator::collect);
        let typed = listed.contains(&key);
        let mut forms = Vec::with_capacity(listed.len() + 1);
        if typed {
            forms.push(key);
        }
        forms.extend(listed.into_iter().filter(|&f| f != key));
        if !typed {
            forms.push(key);
        }
        forms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("typo-ime-english-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    fn english(name: &str, forms: &[&str]) -> English {
        let words = scratch(&format!("{name}.tew"));
        build_words(forms.iter().copied(), &words).unwrap();
        let letters = scratch(&format!("{name}.tng"));
        let keys: Vec<String> = forms.iter().map(|f| f.to_ascii_lowercase()).collect();
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        crate::ngram::build(&keys, 3, 1, [0; 32], &letters).unwrap();
        English::open(&words, &letters).unwrap()
    }

    #[test]
    fn maps_each_key_to_its_forms() {
        let path = scratch("map.tew");
        let (keys, _) = build_words(["python", "Python", "GitHub", "zoom", "zoom"], &path).unwrap();
        assert_eq!(keys, 3);
        let words = Words::open(&path).unwrap();
        let forms = |k: &str| words.forms(k).map(|f| f.collect::<Vec<_>>());
        assert_eq!(forms("python"), Some(vec!["Python", "python"]));
        assert_eq!(forms("github"), Some(vec!["GitHub"]));
        assert_eq!(forms("zoom"), Some(vec!["zoom"]));
        assert_eq!(forms("zoo"), None);
        assert_eq!(forms("zooms"), None);
    }

    #[test]
    fn refuses_forms_with_other_characters() {
        assert!(build_words(["don't"], &scratch("bad.tew")).is_err());
        assert!(build_words(["Wi-Fi"], &scratch("bad.tew")).is_err());
    }

    #[test]
    fn offers_the_keys_first_when_listed_and_last_otherwise() {
        let e = english("order", &["python", "Python", "GitHub", "zoom"]);
        assert_eq!(e.forms("python"), vec!["python", "Python"]);
        assert_eq!(e.forms("github"), vec!["GitHub", "github"]);
        assert_eq!(e.forms("zoom"), vec!["zoom"]);
        assert_eq!(e.forms("gitjub"), vec!["gitjub"]);
    }

    #[test]
    fn a_listed_key_costs_less_than_one_the_list_lacks() {
        let e = english("cost", &["github", "zoom", "slack"]);
        let listed = e.nats("zoom");
        assert!(listed < e.nats("zopm"));
        let letters = -(0.5f64.ln() + e.letters.logprob("zoom"));
        let uniform = -(0.5f64 / 3.0).ln();
        assert!(listed < letters.min(uniform));
        assert!((e.nats("zopm") - -(0.5f64.ln() + e.letters.logprob("zopm"))).abs() < 1e-12);
    }

    #[test]
    fn spells_only_lowercase_letters() {
        assert!(is_key("github"));
        assert!(!is_key(""));
        assert!(!is_key("ra-men"));
        assert!(!is_key("GitHub"));
    }
}
