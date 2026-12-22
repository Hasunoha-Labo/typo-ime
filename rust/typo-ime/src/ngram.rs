//! A character n-gram model of written Japanese, which reranks the conversions of one reading
//! (decoder.rs). Like the lexicon it is one read-only file that is memory-mapped, so its pages stay
//! clean and out of the keyboard's memory footprint.
//!
//! Interpolated Kneser-Ney: the top order and the n-grams that open a sentence keep raw counts,
//! the lower orders count the distinct characters seen before them, and each order has one
//! discount, n1 / (n1 + 2·n2) clamped to [0.1, 0.95].
//!
//! Layout, little-endian:
//! - header: magic, version, order, vocabulary, unigram total, unigram types, the SHA-256 of
//!   what the builder left out (for the character tables, the surfaces an outside model must
//!   not have seen), then the fst's offset and length
//! - the discount of each order, as f64
//! - an fst map from each n-gram, a sentence's start and end written as U+0002 and U+0003, to its
//!   count, and, when it is the context of a longer n-gram, that order's total and distinct
//!   followers after it

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::sync::Arc;

use fst::raw::Output;
use memmap2::Mmap;

use crate::lexicon::Mapped;

const MAGIC: &[u8; 8] = b"TYPONGR1";
const VERSION: u64 = 2;
const HEADER_LEN: usize = 96;
pub const BOS: char = '\u{2}';
pub const EOS: char = '\u{3}';
/// Characters per n-gram key, packed 21 bits each while counting.
const MAX_ORDER: usize = 6;
/// Bits per field of a key's value. The three fields are interleaved bit by bit, so a key whose
/// counts are all small, as most are, gets a small value, which the fst stores in fewer bytes.
const FIELD_BITS: u32 = 21;

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

/// Sentence-final punctuation the corpus has and candidates lack.
pub fn trim_sentence(line: &str) -> &str {
    line.trim()
        .trim_end_matches(['。', '！', '？', '!', '?', '．', '.'])
}

/// What one n-gram key holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Counts {
    count: u32,
    /// As a context: the sum of its followers' counts, and how many there are.
    total: u32,
    types: u32,
}

impl Counts {
    fn pack(self) -> Option<u64> {
        let fields = [self.count, self.total, self.types];
        if fields.iter().any(|&v| v >> FIELD_BITS != 0) {
            return None;
        }
        let mut packed = 0u64;
        for bit in 0..FIELD_BITS {
            for (i, v) in fields.iter().enumerate() {
                packed |= u64::from(v >> bit & 1) << (3 * bit + i as u32);
            }
        }
        Some(packed)
    }

    fn unpack(packed: u64) -> Counts {
        let mut fields = [0u32; 3];
        let mut rest = packed;
        let mut bit = 0;
        while rest != 0 {
            for f in &mut fields {
                *f |= ((rest & 1) as u32) << bit;
                rest >>= 1;
            }
            bit += 1;
        }
        let [count, total, types] = fields;
        Counts {
            count,
            total,
            types,
        }
    }
}

pub struct NGram {
    fst: fst::Map<Mapped>,
    order: usize,
    vocab: f64,
    unigram_total: f64,
    unigram_types: f64,
    discounts: Vec<f64>,
    excluded: [u8; 32],
    pub file_len: usize,
}

#[derive(Debug)]
pub struct Summary {
    pub sentences: usize,
    pub keys: usize,
    pub vocab: usize,
    pub file_len: usize,
}

fn pack_gram(gram: &[char]) -> u128 {
    gram.iter()
        .fold(0, |key, &c| key << 21 | u128::from(u32::from(c)))
}

fn unpack_gram(mut key: u128, n: usize) -> String {
    let mut chars = vec!['\0'; n];
    for c in chars.iter_mut().rev() {
        *c = char::from_u32((key & 0x1f_ffff) as u32).expect("packed from a char");
        key >>= 21;
    }
    chars.into_iter().collect()
}

/// Builds the model of `order` from sentences, each a line of the corpus already trimmed
/// (`trim_sentence`), and writes it to `out`. N-grams of two characters or more counted fewer
/// than `min` times are dropped, and what they held goes to the shorter contexts. `excluded`
/// is the SHA-256 of what the caller left out of `sentences`, recorded in the header so a
/// reader can refuse a table built from another set; all zero when nothing was left out.
pub fn build(
    sentences: &[&str],
    order: usize,
    min: u32,
    excluded: [u8; 32],
    out: &Path,
) -> io::Result<Summary> {
    if !(1..=MAX_ORDER).contains(&order) {
        return Err(invalid("order must be 1 to 6"));
    }
    // raw[n - 1]: every n-gram ending at a character or the end of a sentence.
    let mut raw: Vec<HashMap<u128, u32>> = vec![HashMap::new(); order];
    let mut chars: HashSet<char> = HashSet::new();
    let mut s: Vec<char> = Vec::new();
    for sentence in sentences {
        s.clear();
        s.push(BOS);
        s.extend(sentence.chars());
        s.push(EOS);
        chars.extend(&s[1..s.len() - 1]);
        if s[1..s.len() - 1].iter().any(|&c| c == BOS || c == EOS) {
            return Err(invalid("a sentence holds U+0002 or U+0003"));
        }
        for end in 1..s.len() {
            for n in 1..=order.min(end + 1) {
                *raw[n - 1]
                    .entry(pack_gram(&s[end + 1 - n..=end]))
                    .or_default() += 1;
            }
        }
    }
    // Below the top order an n-gram counts the distinct characters seen before it. One that opens
    // a sentence has none and keeps its raw count.
    let bos_at = |key: u128, n: usize| (key >> (21 * (n - 1))) as u32 == u32::from(BOS);
    let mut counts: Vec<HashMap<u128, u32>> = vec![HashMap::new(); order];
    for n in 1..=order {
        for (&gram, &c) in &raw[n - 1] {
            if n == order || bos_at(gram, n) {
                *counts[n - 1].entry(gram).or_default() += c;
            }
            if n >= 2 {
                let suffix = gram & ((1u128 << (21 * (n - 1))) - 1);
                *counts[n - 2].entry(suffix).or_default() += 1;
            }
        }
    }
    drop(raw);
    for table in counts.iter_mut().skip(1) {
        table.retain(|_, c| *c >= min);
    }
    // contexts[n - 1]: per n-gram, its total and types as the context of order n + 1.
    let mut contexts: Vec<HashMap<u128, (u32, u32)>> = vec![HashMap::new(); order];
    for n in 2..=order {
        for (&gram, &c) in &counts[n - 1] {
            let e = contexts[n - 2].entry(gram >> 21).or_default();
            e.0 += c;
            e.1 += 1;
        }
    }
    let unigram_total: u64 = counts[0].values().map(|&c| u64::from(c)).sum();
    let unigram_types = counts[0].len() as u64;
    let discounts: Vec<f64> = counts
        .iter()
        .map(|table| {
            let n1 = table.values().filter(|&&c| c == 1).count() as f64;
            let n2 = table.values().filter(|&&c| c == 2).count() as f64;
            if n1 + n2 > 0.0 {
                (n1 / (n1 + 2.0 * n2)).clamp(0.1, 0.95)
            } else {
                0.75
            }
        })
        .collect();

    let mut keys: Vec<(String, u64)> = Vec::new();
    for n in 1..=order {
        let mut grams: HashMap<u128, Counts> = HashMap::new();
        for (&gram, &count) in &counts[n - 1] {
            grams.entry(gram).or_default().count = count;
        }
        for (&gram, &(total, types)) in &contexts[n - 1] {
            let e = grams.entry(gram).or_default();
            (e.total, e.types) = (total, types);
        }
        for (gram, c) in grams {
            let value = c
                .pack()
                .ok_or_else(|| invalid(&format!("counts too large to pack: {c:?}")))?;
            keys.push((unpack_gram(gram, n), value));
        }
    }
    keys.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut map = fst::MapBuilder::memory();
    for (key, value) in &keys {
        map.insert(key, *value)
            .map_err(|e| invalid(&e.to_string()))?;
    }
    let map = map.into_inner().map_err(|e| invalid(&e.to_string()))?;

    let fst_offset = (HEADER_LEN + 8 * order) as u64;
    let mut file = Vec::with_capacity(fst_offset as usize + map.len());
    file.extend_from_slice(MAGIC);
    for value in [
        VERSION,
        order as u64,
        chars.len() as u64 + 2,
        unigram_total,
        unigram_types,
    ] {
        file.extend_from_slice(&value.to_le_bytes());
    }
    file.extend_from_slice(&excluded);
    for value in [fst_offset, map.len() as u64] {
        file.extend_from_slice(&value.to_le_bytes());
    }
    for d in &discounts {
        file.extend_from_slice(&d.to_le_bytes());
    }
    file.extend_from_slice(&map);
    fs::write(out, &file)?;
    Ok(Summary {
        sentences: sentences.len(),
        keys: keys.len(),
        vocab: chars.len(),
        file_len: file.len(),
    })
}

impl NGram {
    pub fn open(path: &Path) -> io::Result<NGram> {
        // SAFETY: the file is written once by `build` and only read afterwards.
        let map = Arc::new(unsafe { Mmap::map(&File::open(path)?)? });
        if map.len() < HEADER_LEN || &map[..8] != MAGIC || u64_at(&map, 8) != VERSION {
            return Err(invalid("not an n-gram file of this version"));
        }
        let order = u64_at(&map, 16) as usize;
        let (offset, len) = (u64_at(&map, 80) as usize, u64_at(&map, 88) as usize);
        if !(1..=MAX_ORDER).contains(&order)
            || offset != HEADER_LEN + 8 * order
            || offset.checked_add(len) != Some(map.len())
        {
            return Err(invalid("n-gram sections disagree with the header"));
        }
        let mut excluded = [0u8; 32];
        excluded.copy_from_slice(&map[48..80]);
        let discounts = (0..order)
            .map(|n| f64::from_bits(u64_at(&map, HEADER_LEN + 8 * n)))
            .collect();
        Ok(NGram {
            order,
            vocab: u64_at(&map, 24) as f64,
            unigram_total: u64_at(&map, 32) as f64,
            unigram_types: u64_at(&map, 40) as f64,
            discounts,
            excluded,
            file_len: map.len(),
            fst: fst::Map::new(Mapped::new(map.clone(), offset..offset + len))
                .map_err(|e| invalid(&e.to_string()))?,
        })
    }

    pub fn order(&self) -> usize {
        self.order
    }

    /// The SHA-256 of what the builder left out, as recorded in the header.
    pub fn excluded_hash(&self) -> [u8; 32] {
        self.excluded
    }

    /// The natural-log probability of `text` as a whole sentence.
    pub fn logprob(&self, text: &str) -> f64 {
        let mut s = Vec::with_capacity(text.len() + 2);
        s.push(BOS);
        s.extend(text.chars());
        s.push(EOS);
        self.probs(&s).iter().map(|p| p.ln()).sum()
    }

    /// The probability of each character of `s` after the ones before it, from the second on.
    fn probs(&self, s: &[char]) -> Vec<f64> {
        let order = self.order;
        // known[j][l - 1]: what the key of the l characters from j holds.
        let mut known = vec![[Counts::default(); MAX_ORDER]; s.len()];
        let fst = self.fst.as_fst();
        let mut buf = [0u8; 4];
        for j in 0..s.len() {
            let (mut node, mut out) = (fst.root(), Output::zero());
            'walk: for l in 1..=order.min(s.len() - j) {
                for &byte in s[j + l - 1].encode_utf8(&mut buf).as_bytes() {
                    let Some(i) = node.find_input(byte) else {
                        break 'walk;
                    };
                    let t = node.transition(i);
                    (node, out) = (fst.node(t.addr), out.cat(t.out));
                }
                if node.is_final() {
                    known[j][l - 1] = Counts::unpack(out.cat(node.final_output()).value());
                }
            }
        }
        (1..s.len())
            .map(|end| {
                let d = self.discounts[0];
                let c = f64::from(known[end][0].count);
                let mut p = ((c - d).max(0.0) + d * self.unigram_types * (1.0 / self.vocab))
                    / self.unigram_total;
                for k in 1..=(order - 1).min(end) {
                    let context = known[end - k][k - 1];
                    if context.types == 0 {
                        continue;
                    }
                    let c = f64::from(known[end - k][k].count);
                    let d = self.discounts[k];
                    p = ((c - d).max(0.0) + d * f64::from(context.types) * p)
                        / f64::from(context.total);
                }
                p
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CORPUS: [&str; 6] = [
        "雨が降ってきた",
        "雨が降る",
        "雪が降ってきた",
        "今日は雨",
        "今日は晴れ",
        "雨が降ってきたね",
    ];

    fn built(name: &str, sentences: &[&str], order: usize, min: u32) -> NGram {
        let path = std::env::temp_dir().join(format!("ngram-{}-{name}.tng", std::process::id()));
        build(sentences, order, min, [0xAB; 32], &path).unwrap();
        NGram::open(&path).unwrap()
    }

    #[test]
    fn the_header_records_what_was_left_out() {
        let lm = built("excluded", &CORPUS, 3, 1);
        assert_eq!(lm.excluded_hash(), [0xAB; 32]);
    }

    #[test]
    fn an_older_version_is_refused() {
        let path = std::env::temp_dir().join(format!("ngram-{}-v1.tng", std::process::id()));
        let mut file = vec![0u8; 128];
        file[..8].copy_from_slice(MAGIC);
        file[8..16].copy_from_slice(&1u64.to_le_bytes());
        fs::write(&path, &file).unwrap();
        assert!(NGram::open(&path).is_err());
    }

    #[test]
    fn probabilities_after_every_history_sum_to_one() {
        let mut next: Vec<char> = CORPUS.iter().flat_map(|s| s.chars()).collect();
        next.sort_unstable();
        next.dedup();
        // EOS, and one character the corpus lacks for every one it lacks.
        next.extend([EOS, '猫']);
        for (order, min) in [(1, 1), (3, 1), (5, 1), (5, 2)] {
            let lm = built(&format!("sum-{order}-{min}"), &CORPUS, order, min);
            for history in ["", "雨", "雨が降", "今日は晴", "猫犬"] {
                let sum: f64 = next
                    .iter()
                    .map(|&w| {
                        let mut s = vec![BOS];
                        s.extend(history.chars());
                        s.push(w);
                        *lm.probs(&s).last().unwrap()
                    })
                    .sum();
                assert!(
                    (sum - 1.0).abs() < 1e-9,
                    "order {order} min {min} {history:?}: {sum}"
                );
            }
        }
    }

    #[test]
    fn packing_round_trips() {
        for c in [
            Counts::default(),
            Counts {
                count: 1,
                total: 0,
                types: 0,
            },
            Counts {
                count: 7,
                total: 249_137,
                types: 3446,
            },
            Counts {
                count: (1 << 21) - 1,
                total: (1 << 21) - 1,
                types: (1 << 21) - 1,
            },
        ] {
            assert_eq!(Counts::unpack(c.pack().unwrap()), c);
        }
        assert_eq!(
            Counts {
                count: 1 << 21,
                total: 0,
                types: 0
            }
            .pack(),
            None
        );
    }

    #[test]
    fn a_seen_sentence_beats_its_characters_reordered() {
        let lm = built("order", &CORPUS, 5, 1);
        assert!(
            lm.logprob("雨が降ってきた")
                > lm.logprob("雨が降ってきた".chars().rev().collect::<String>().as_str())
        );
        assert!(lm.logprob("雨が降ってきた") > lm.logprob("雨が振ってきた"));
    }
}
