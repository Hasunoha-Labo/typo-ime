//! The candidates the open candidate list adds after the strip: the other spellings the dictionary
//! has of the readings the strip shows, of the whole reading as one word and of each of its words.
//!
//! They come from the strip and the dictionary alone, after the search, so the strip, its first
//! candidate and `auto_apply` are what they would be without them.

use std::collections::HashSet;
use std::fs::File;
use std::io;
use std::path::Path;

use memmap2::Mmap;

use crate::decoder::{Decoder, EOS};
use crate::lexicon::{Entry, UNKNOWN_ID};
use crate::literal;
use crate::num::round_int;
use crate::types::{Candidate, DecodeResult, Keystroke, Segment};

/// The pinned Mozc TSV, small enough to scan on opening the list.
pub struct Kaomoji(Mmap);

impl Kaomoji {
    pub fn open(path: &Path) -> io::Result<Self> {
        // The bundled resource is read-only for the lifetime of the keyboard.
        let map = unsafe { Mmap::map(&File::open(path)?)? };
        std::str::from_utf8(&map).map_err(io::Error::other)?;
        Ok(Self(map))
    }

    fn reading_body(reading: &str) -> &str {
        reading.trim_end_matches(|ch: char| !ch.is_alphanumeric())
    }

    /// A face and the typed marks that remain after reading its key. The whole authored suffix
    /// can spell the reading, as ・・ does in どうしましょう・・. Marks beyond it still belong to
    /// the input. Without the authored suffix the bare reading can still select the face.
    pub fn forms<'a>(&'a self, reading: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
        let table = std::str::from_utf8(&self.0).expect("checked on open");
        let body = Self::reading_body(reading);
        let suffix = &reading[body.len()..];
        let catalog = body == "かおもじ";
        let mut seen = HashSet::new();
        table.lines().skip(1).filter_map(move |line| {
            let mut fields = line.split('\t');
            let surface = fields.next()?;
            let keys = fields.next()?;
            let remaining = if catalog {
                suffix
            } else {
                keys.split_whitespace()
                    .filter(|key| Self::reading_body(key) == body)
                    .map(|key| suffix.strip_prefix(&key[body.len()..]).unwrap_or(suffix))
                    .min_by_key(|remaining| remaining.len())?
            };
            let face = (surface, remaining);
            seen.insert(face).then_some(face)
        })
    }
}

impl Decoder {
    /// The decode of `keys` read in full, whose strip and other spellings the keyboard offers in
    /// place of those of `result`, their decode as still typed, when it leaves an n waiting.
    /// kikan reads きか with the n waiting, so they would otherwise all be 聞かn and the like,
    /// and 期間 would come only after them.
    /// Only an n, which reads ん on its own: read in full, another letter would complete the
    /// word, as kik does to 聞く, which is the strip's completion and not this list's.
    pub fn read_in_full(
        &self,
        left: &[u16],
        keys: &[Keystroke],
        result: &DecodeResult,
        limit: usize,
    ) -> Option<DecodeResult> {
        if result.pending != "n" {
            return None;
        }
        let full = self.decode_after(left, keys, true, limit).ok()?;
        Some(self.preview_full(&full).unwrap_or(full))
    }

    /// A pending n uses the final search for the strip, but a completion can lead only on Enter.
    pub fn preview_full(&self, full: &DecodeResult) -> Option<DecodeResult> {
        if !self.params().extended_completion
            || !full.top().is_some_and(|c| c.corrected && c.tail_completion)
        {
            return None;
        }
        let baseline = full.baseline.as_ref()?;
        let mut preview = full.clone();
        preview.candidates.retain(|c| c.surface != baseline.surface);
        preview.candidates.insert(0, baseline.clone());
        preview.auto_apply = false;
        preview.tail_rival_gap = None;
        Some(preview)
    }

    /// The candidates for the list after the strip of `result`, which was decoded after the
    /// part-of-speech ids `left` (`decode_after`). Readings typed as they are come before
    /// corrected ones, each in the order the strip first shows it. Of a reading, the spellings the
    /// dictionary has of it as one word come first, then its first conversion in the strip with a
    /// word spelled otherwise, each cheapest first: the strip's later conversions of a reading are
    /// often fragments, such as わ田辺 for わたなべ, that would only add more. Every spelling
    /// comes of a reading typed as it is and of the first candidate's, which a correction that
    /// leads makes what was meant; the rest come up to `limit` in all, since a sentence has
    /// hundreds and the spellings of a correction that does not lead are rarely what was meant.
    /// Half of `limit` is kept for the first correction in the strip, so the readings typed as
    /// they are cannot use it all up. None repeats a surface the strip or the baseline shows.
    pub fn more(&self, left: &[u16], result: &DecodeResult, limit: usize) -> Vec<Candidate> {
        if left
            .iter()
            .any(|&id| id as usize >= self.lexicon().matrix_size)
        {
            return Vec::new();
        }
        if let Some((letters, symbols)) = literal::split_symbols(result) {
            let mut added = self.more(left, &letters, limit);
            for c in &mut added {
                literal::append_symbols(c, &symbols);
            }
            return added;
        }
        let start = self.start_ids(left);
        let strip: Vec<&Candidate> = result.candidates.iter().filter(|c| !c.english).collect();
        let mut readings: Vec<&Candidate> = Vec::new();
        for corrected in [false, true] {
            for &c in &strip {
                if c.corrected == corrected && readings.iter().all(|r| r.reading != c.reading) {
                    readings.push(c);
                }
            }
        }
        let mut seen: HashSet<String> = result
            .candidates
            .iter()
            .chain(&result.baseline)
            .map(|c| c.surface.clone())
            .collect();
        let lead = result.candidates.first().map(|c| c.reading.as_str());
        // The correction the strip shows first is most often what a mistyped word meant, and the
        // readings typed as they are, which come before it, could use up every place.
        let correction = strip
            .iter()
            .find(|c| c.corrected)
            .map(|c| c.reading.as_str());
        let mut listed = Vec::new();
        for first in readings {
            let mut words = self.as_one_word(first, start);
            words.sort_by_key(|c| c.cost);
            let mut swaps = self.word_by_word(first, start);
            swaps.extend(literal_forms(first, result.pending.is_empty()));
            swaps.sort_by_key(|c| c.cost);
            let meant = !first.corrected || lead == Some(first.reading.as_str());
            let corrects = correction == Some(first.reading.as_str());
            let words = words.into_iter().map(|c| (c, !meant));
            for (c, counted) in words.chain(swaps.into_iter().map(|c| (c, true))) {
                if !literal::adds_number(&c) && seen.insert(c.surface.clone()) {
                    listed.push((c, counted.then_some(corrects)));
                }
            }
        }
        // Half the places go to that correction first, then the rest in order.
        let reserved = limit / 2;
        let mut counted: Vec<(bool, usize)> = Vec::new();
        let mut of_correction = 0;
        for (index, (_, counted_as)) in listed.iter().enumerate() {
            if let Some(corrects) = *counted_as {
                let first = corrects && of_correction < reserved;
                of_correction += usize::from(corrects);
                counted.push((!first, index));
            }
        }
        counted.sort_unstable();
        let kept: HashSet<usize> = counted
            .iter()
            .take(limit)
            .map(|&(_, index)| index)
            .collect();
        listed
            .into_iter()
            .enumerate()
            .filter(|(index, (_, counted))| counted.is_none() || kept.contains(index))
            .map(|(_, (c, _))| c)
            .collect()
    }

    /// Every entry of the dictionary for the whole reading of `c`, explained by the same keys.
    fn as_one_word(&self, c: &Candidate, start: &[u16]) -> Vec<Candidate> {
        if c.segments
            .iter()
            .any(|s| literal::starts_latin(&s.observed))
        {
            return Vec::new();
        }
        let lexicon = self.lexicon();
        let scale = self.params().scale;
        let segment = |e: &Entry| Segment {
            surface: e.surface.to_owned(),
            reading: c.reading.clone(),
            romaji: c.romaji.clone(),
            observed: c.segments.iter().map(|s| s.observed.as_str()).collect(),
            edited: c.segments.iter().any(|s| s.edited),
            lid: e.lid,
            rid: e.rid,
        };
        lexicon
            .lookup(&c.reading)
            .map(|e| {
                let cost = self.opening(start, e.lid)
                    + f64::from(e.cost)
                    + f64::from(lexicon.transition(e.rid, EOS))
                    + scale * c.channel;
                Candidate {
                    surface: e.surface.to_owned(),
                    reading: c.reading.clone(),
                    romaji: c.romaji.clone(),
                    cost: round_int(cost),
                    channel: c.channel,
                    segments: vec![segment(&e)],
                    corrected: c.corrected,
                    english: false,
                    tail_completion: false,
                }
            })
            .collect()
    }

    /// `c` with one of its words in each other spelling the dictionary has for its reading.
    fn word_by_word(&self, c: &Candidate, start: &[u16]) -> Vec<Candidate> {
        let lexicon = self.lexicon();
        let words = &c.segments;
        let before = |i: usize, lid: u16| match i {
            0 => self.opening(start, lid),
            _ => f64::from(lexicon.transition(words[i - 1].rid, lid)),
        };
        let after = |i: usize, rid: u16| match words.get(i + 1) {
            Some(next) => f64::from(lexicon.transition(rid, next.lid)),
            None => f64::from(lexicon.transition(rid, EOS)),
        };
        let mut spellings = Vec::new();
        for (i, word) in words.iter().enumerate() {
            if literal::starts_latin(&word.observed) {
                continue;
            }
            // A word of one kana in a longer reading is mostly a particle or an ending, and its
            // kanji would fill the list with fragments such as は死 for はし.
            if words.len() > 1 && word.reading.chars().count() == 1 {
                continue;
            }
            let Some(cost) = self.word_cost(word) else {
                continue;
            };
            let was = cost as f64 + before(i, word.lid) + after(i, word.rid);
            for e in lexicon.lookup(&word.reading) {
                if (e.surface, e.lid, e.rid) == (word.surface.as_str(), word.lid, word.rid) {
                    continue;
                }
                let now = f64::from(e.cost) + before(i, e.lid) + after(i, e.rid);
                let mut segments = words.clone();
                segments[i] = Segment {
                    surface: e.surface.to_owned(),
                    lid: e.lid,
                    rid: e.rid,
                    ..word.clone()
                };
                spellings.push(Candidate {
                    surface: segments.iter().map(|s| s.surface.as_str()).collect(),
                    cost: c.cost + round_int(now - was),
                    segments,
                    english: false,
                    tail_completion: false,
                    ..c.clone()
                });
            }
        }
        spellings
    }

    /// What a word of a candidate cost in the search: a learned entry in place of the dictionary's,
    /// as the search puts it, or the kana of the keys as a word the dictionary lacks.
    fn word_cost(&self, word: &Segment) -> Option<i64> {
        if let Some(entry) = self
            .learned()
            .and_then(|l| l.entry(&word.reading, &word.surface, word.lid, word.rid))
        {
            return Some(entry.cost);
        }
        let entry = self
            .lexicon()
            .lookup(&word.reading)
            .find(|e| (e.surface, e.lid, e.rid) == (word.surface.as_str(), word.lid, word.rid));
        match entry {
            Some(e) => Some(i64::from(e.cost)),
            None => {
                (word.lid == UNKNOWN_ID && word.rid == UNKNOWN_ID && word.surface == word.reading)
                    .then_some(self.params().unknown_cost)
            }
        }
    }
}

/// `c` with a number or a symbol in each of its other forms, as `literal::number_forms` and
/// `symbol_forms` give them; the strip has room for only the first few of 1230's ten.
fn literal_forms(c: &Candidate, whole: bool) -> Vec<Candidate> {
    let alone = whole && c.segments.len() == 1;
    let mut forms = Vec::new();
    for (i, word) in c.segments.iter().enumerate() {
        if literal::starts_latin(&word.observed) {
            continue;
        }
        let mut keys = word.observed.chars();
        let (Some(first), true) = (keys.next(), word.observed.chars().all(literal::is_literal))
        else {
            continue;
        };
        let offered = if literal::is_digit(first) {
            literal::number_forms(&word.observed, alone)
        } else if keys.next().is_none() {
            literal::symbol_forms(first, alone)
        } else {
            continue;
        };
        let Some(&(_, was)) = offered.iter().find(|(form, _)| *form == word.surface) else {
            continue;
        };
        for (form, extra) in offered {
            if form == word.surface {
                continue;
            }
            let mut segments = c.segments.clone();
            segments[i].surface = form;
            forms.push(Candidate {
                surface: segments.iter().map(|s| s.surface.as_str()).collect(),
                cost: c.cost + extra - was,
                segments,
                english: false,
                tail_completion: false,
                ..c.clone()
            });
        }
    }
    forms
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use super::*;
    use crate::{DecoderParams, Lexicon, keystrokes};

    fn decoder() -> Decoder {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/lexicon/mozc.tlex");
        let lexicon = Lexicon::open(&path).expect("run `just lexicon`");
        Decoder::new(Arc::new(lexicon), DecoderParams::default())
    }

    fn words(c: &Candidate) -> Vec<(&str, u16, u16)> {
        c.segments
            .iter()
            .map(|s| (s.surface.as_str(), s.lid, s.rid))
            .collect()
    }

    #[test]
    fn a_word_costs_as_one_word_what_the_search_gave_it() {
        let decoder = decoder();
        let result = decoder.decode(&keystrokes("hashi"), false, 8).unwrap();
        let mut checked = 0;
        for c in result.candidates.iter().filter(|c| c.segments.len() == 1) {
            let same = decoder.as_one_word(c, &[0]);
            let same = same.iter().find(|o| words(o) == words(c)).unwrap();
            assert!(
                (same.cost - c.cost).abs() <= 1,
                "{} {} {}",
                c.surface,
                c.cost,
                same.cost
            );
            checked += 1;
        }
        assert!(checked >= 3, "{checked}");
    }

    #[test]
    fn spelling_a_word_back_gives_back_the_cost() {
        let decoder = decoder();
        let keys = keystrokes("kyouhaamegafurunodekasawomotteiku");
        let first = decoder
            .decode(&keys, false, 8)
            .unwrap()
            .candidates
            .remove(0);
        let swaps = decoder.word_by_word(&first, &[0]);
        assert!(swaps.len() > 20, "{}", swaps.len());
        for swap in swaps.iter().step_by(7) {
            let back = decoder.word_by_word(swap, &[0]);
            let back = back.iter().find(|b| words(b) == words(&first)).unwrap();
            assert!(
                (back.cost - first.cost).abs() <= 1,
                "{} {}",
                swap.surface,
                back.cost
            );
        }
    }
}
