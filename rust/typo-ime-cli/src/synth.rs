//! The synthetic typing generator, ported from the Python `typo_gen.py` and `build_synthetic.py`
//! (removed in 5ec88f5): the romaji a typist with a randomly drawn habit would enter for a
//! reading, then keystroke-level errors, every key with a tap point. Its `GenParams` are kept
//! apart from the decoder's `DecoderParams` on purpose: grading the decoder on data drawn from its
//! own assumptions would overstate it.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use typo_ime::keyboard::{Layout, iphone_romaji};
use typo_ime::romaji::{N_CONTINUATIONS, RomajiTable, default_table, is_kana_char};

use crate::data::{ERROR_KINDS, Edit, Result};
use crate::py;

pub const ROWS: [&str; 3] = ["qwertyuiop", "asdfghjkl-", "zxcvbnm"];
const VOWELS: &str = "aiueo";
const CLEAN_SAMPLES: usize = 3;
const TYPO_ERRORS: [usize; 6] = [1, 1, 2, 2, 3, 3];
// A tight core lands off target in about one draw in fifty, and Python's 64 tries would then
// widen the spread instead of finding a substitution.
const TAP_TRIES: usize = 4096;

/// Where taps aimed at a key land around its cap center, in key pitches; y grows downward.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spread {
    pub bias_x: f64,
    pub bias_y: f64,
    pub sigma_x: f64,
    pub sigma_y: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KindWeights {
    pub substitution: f64,
    pub omission: f64,
    pub insertion: f64,
    pub transposition: f64,
}

impl KindWeights {
    /// In the order of `ERROR_KINDS`.
    pub fn as_array(&self) -> [f64; 4] {
        [
            self.substitution,
            self.omission,
            self.insertion,
            self.transposition,
        ]
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GenParams {
    pub core: Spread,
    /// Per letter row of `ROWS`; empty means `core` for every row.
    pub rows: Vec<Spread>,
    /// The share of taps drawn from a broader Gaussian around the same point: the misses of two
    /// keys or more that one Gaussian as tight as real taps cannot produce.
    pub tail_weight: f64,
    pub tail_sigma_x: f64,
    pub tail_sigma_y: f64,
    pub kinds: KindWeights,
    pub vowel_omission_weight: f64,
    pub kunrei_rate: f64,
    pub single_n_rate: f64,
    pub final_single_n_rate: f64,
    pub max_attempts: usize,
}

impl Default for GenParams {
    /// The hand-picked settings eval/data/synthetic.jsonl was built with.
    fn default() -> Self {
        GenParams {
            // Thumbs were assumed to land below the key center.
            core: Spread {
                bias_x: 0.0,
                bias_y: 0.1,
                sigma_x: 0.28,
                sigma_y: 0.34,
            },
            rows: Vec::new(),
            tail_weight: 0.0,
            tail_sigma_x: 1.0,
            tail_sigma_y: 1.0,
            kinds: KindWeights {
                substitution: 0.45,
                omission: 0.25,
                insertion: 0.15,
                transposition: 0.15,
            },
            vowel_omission_weight: 3.0,
            kunrei_rate: 0.2,
            single_n_rate: 0.7,
            final_single_n_rate: 0.5,
            max_attempts: 60,
        }
    }
}

impl GenParams {
    /// A file `typo-ime fit` wrote, whose `params` field holds them, or a bare GenParams object.
    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut value: serde_json::Value = serde_json::from_str(&text)?;
        if let Some(params) = value.get_mut("params") {
            value = params.take();
        }
        let params: GenParams =
            serde_json::from_value(value).map_err(|e| format!("{}: {e}", path.display()))?;
        if !params.rows.is_empty() && params.rows.len() != ROWS.len() {
            return Err(format!("{}: rows needs {} entries", path.display(), ROWS.len()).into());
        }
        Ok(params)
    }

    pub fn spread(&self, key: char) -> Spread {
        match row_of(key) {
            Some(row) if !self.rows.is_empty() => self.rows[row],
            _ => self.core,
        }
    }
}

pub fn row_of(key: char) -> Option<usize> {
    ROWS.iter().position(|row| row.contains(key))
}

/// xoshiro256** seeded through SplitMix64. Not Python's Mersenne Twister, so samples differ from
/// the Python generator's draw for draw.
pub struct Rng {
    s: [u64; 4],
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        let mut x = seed;
        let mut next = || {
            x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = x;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        Rng {
            s: [next(), next(), next(), next()],
        }
    }

    fn next_u64(&mut self) -> u64 {
        let result = self.s[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = self.s[1] << 17;
        self.s[2] ^= self.s[0];
        self.s[3] ^= self.s[1];
        self.s[1] ^= self.s[2];
        self.s[0] ^= self.s[3];
        self.s[2] ^= t;
        self.s[3] = self.s[3].rotate_left(45);
        result
    }

    /// Uniform in [0, 1).
    pub fn uniform(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn gauss(&mut self) -> f64 {
        let u = 1.0 - self.uniform();
        (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * self.uniform()).cos()
    }

    pub fn below(&mut self, n: usize) -> usize {
        ((self.uniform() * n as f64) as usize).min(n - 1)
    }

    pub fn weighted(&mut self, weights: &[f64]) -> usize {
        let mut r = self.uniform() * weights.iter().sum::<f64>();
        for (i, w) in weights.iter().enumerate() {
            if r < *w {
                return i;
            }
            r -= w;
        }
        weights.len() - 1
    }
}

/// (Hepburn, Kunrei) per family. A typist keeps one habit per family within a message.
const FAMILIES: [&[(&str, &str, &str)]; 5] = [
    &[
        ("し", "shi", "si"),
        ("しゃ", "sha", "sya"),
        ("しゅ", "shu", "syu"),
        ("しょ", "sho", "syo"),
        ("しぇ", "she", "sye"),
    ],
    &[
        ("ち", "chi", "ti"),
        ("ちゃ", "cha", "tya"),
        ("ちゅ", "chu", "tyu"),
        ("ちょ", "cho", "tyo"),
        ("ちぇ", "che", "tye"),
    ],
    &[("つ", "tsu", "tu")],
    &[("ふ", "fu", "hu")],
    &[
        ("じ", "ji", "zi"),
        ("じゃ", "ja", "zya"),
        ("じゅ", "ju", "zyu"),
        ("じょ", "jo", "zyo"),
        ("じぇ", "je", "zye"),
    ],
];

/// The family of a kana `FAMILIES` lists, with its Hepburn and Kunrei spellings.
pub fn family_of(kana: &str) -> Option<(usize, &'static str, &'static str)> {
    FAMILIES.iter().enumerate().find_map(|(family, pairs)| {
        pairs
            .iter()
            .find(|(k, _, _)| *k == kana)
            .map(|(_, hepburn, kunrei)| (family, *hepburn, *kunrei))
    })
}

pub const FAMILY_NAMES: [&str; 5] = ["shi", "chi", "tsu", "fu", "ji"];

/// Spelling habits for one sample.
#[derive(Clone, Debug)]
pub struct Style {
    pub kunrei: [bool; FAMILIES.len()],
    pub single_n: bool,
    pub final_single_n: bool,
    pub sokuon_ch: char,
    pub small: char,
}

#[derive(Clone, Debug, Serialize)]
pub struct Record {
    pub id: String,
    pub sentence: String,
    pub split: String,
    pub kind: &'static str,
    pub surface: String,
    pub n_errors: usize,
    pub reading: String,
    pub intended: String,
    pub typed: String,
    pub errors: Vec<Edit>,
    pub keys: Vec<(String, f64, f64)>,
}

#[derive(Clone, Debug)]
pub struct Sentence {
    pub id: String,
    pub surface: String,
    pub reading: String,
    pub split: String,
}

const READING_LENGTH: std::ops::RangeInclusive<usize> = 5..=22;

/// About 70% dev. The split is written into sentences.tsv once, and loading checks it, so a
/// hand edit cannot move a sentence between dev and test.
pub fn split_for(id: &str) -> &'static str {
    let digest = Sha256::digest(format!("split:{id}"));
    if u64::from_be_bytes(digest[..8].try_into().expect("8 bytes")) % 100 < 70 {
        "dev"
    } else {
        "test"
    }
}

pub fn load_sentences(path: &Path) -> Result<Vec<Sentence>> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut lines = text.lines();
    if lines.next() != Some("id\tsurface\treading\tsplit") {
        return Err(format!("{}: unexpected header", path.display()).into());
    }
    let mut ids = HashSet::new();
    lines
        .filter(|l| !l.is_empty())
        .map(|line| match line.split('\t').collect::<Vec<_>>()[..] {
            [id, surface, reading, split]
                if reading.chars().all(is_kana_char)
                    && READING_LENGTH.contains(&reading.chars().count())
                    && split == split_for(id)
                    && ids.insert(id) =>
            {
                Ok(Sentence {
                    id: id.into(),
                    surface: surface.into(),
                    reading: reading.into(),
                    split: split.into(),
                })
            }
            _ => Err(format!("{}: bad row {line:?}", path.display()).into()),
        })
        .collect()
}

pub struct Generator {
    params: GenParams,
    layout: &'static Layout,
    table: &'static RomajiTable,
    centers: HashMap<char, (f64, f64)>,
    spellings: HashMap<String, Vec<String>>,
    syllables: HashSet<String>,
}

impl Generator {
    pub fn new(params: GenParams) -> Self {
        let layout = iphone_romaji();
        let table = default_table();
        let spellings: HashMap<String, Vec<String>> = table.kana_spellings().into_iter().collect();
        let syllables = spellings
            .keys()
            .filter(|k| !k.starts_with(['っ', 'ん']))
            .cloned()
            .collect();
        Generator {
            params,
            layout,
            table,
            centers: layout.char_keys().map(|(c, k)| (c, k.center())).collect(),
            spellings,
            syllables,
        }
    }

    pub fn params(&self) -> &GenParams {
        &self.params
    }

    pub fn draw_style(&self, rng: &mut Rng) -> Style {
        let p = &self.params;
        Style {
            kunrei: std::array::from_fn(|_| rng.uniform() < p.kunrei_rate),
            single_n: rng.uniform() < p.single_n_rate,
            final_single_n: rng.uniform() < p.final_single_n_rate,
            sokuon_ch: ['c', 't'][rng.below(2)],
            small: ['x', 'l'][rng.below(2)],
        }
    }

    pub fn draw_kinds(&self, rng: &mut Rng, n: usize) -> Vec<&'static str> {
        let weights = self.params.kinds.as_array();
        (0..n)
            .map(|_| ERROR_KINDS[rng.weighted(&weights)])
            .collect()
    }

    fn compose(&self, keys: &str) -> String {
        self.table.compose(keys, true).display()
    }

    /// The romaji a typist with this style would enter; an error unless it composes back.
    pub fn romanize(&self, reading: &str, style: &Style) -> Result<String> {
        let mut parts: Vec<String> = Vec::new();
        let mut following = String::new();
        for kana in self.split(reading)?.into_iter().rev() {
            let spelling = match kana.as_str() {
                "っ" => sokuon(&following, style),
                "ん" => moraic_n(&following, style),
                _ => self.spell(&kana, style),
            };
            following.insert_str(0, &spelling);
            parts.push(spelling);
        }
        parts.reverse();
        let romaji = parts.concat();
        let composed = self.compose(&romaji);
        if composed != reading {
            return Err(format!("{reading} romanized as {romaji} composes to {composed}").into());
        }
        Ok(romaji)
    }

    fn split(&self, reading: &str) -> Result<Vec<String>> {
        let chars: Vec<char> = reading.chars().collect();
        let mut tokens = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            let piece = [2, 1]
                .into_iter()
                .filter(|n| i + n <= chars.len())
                .map(|n| chars[i..i + n].iter().collect::<String>())
                .find(|p| self.syllables.contains(p) || p == "っ" || p == "ん")
                .ok_or_else(|| format!("no romaji for {:?} in {reading}", chars[i]))?;
            i += piece.chars().count();
            tokens.push(piece);
        }
        Ok(tokens)
    }

    fn spell(&self, kana: &str, style: &Style) -> String {
        if let Some((family, hepburn, kunrei)) = family_of(kana) {
            return if style.kunrei[family] {
                kunrei
            } else {
                hepburn
            }
            .to_string();
        }
        let options = &self.spellings[kana];
        if options.iter().all(|s| s.starts_with(['x', 'l'])) {
            return options
                .iter()
                .find(|s| s.starts_with(style.small))
                .unwrap_or(&options[0])
                .clone();
        }
        options
            .iter()
            .find(|s| ordinary(s))
            .unwrap_or(&options[0])
            .clone()
    }

    /// A typed sample with exactly the requested errors, whose composition differs from reading.
    pub fn generate(&self, reading: &str, kinds: &[&'static str], rng: &mut Rng) -> Result<Typed> {
        let intended = self.romanize(reading, &self.draw_style(rng))?;
        let taps: Vec<Tap> = intended
            .chars()
            .map(|key| self.tap(rng, key, false))
            .collect();
        if kinds.is_empty() {
            return Ok(Typed {
                typed: intended.clone(),
                intended,
                keys: taps,
                errors: Vec::new(),
            });
        }
        for _ in 0..self.params.max_attempts {
            let Some((keys, errors)) = self.corrupt(&intended, &taps, kinds, rng) else {
                break;
            };
            let typed: String = keys.iter().map(|t| t.key).collect();
            if edit_distance(&intended, &typed) == kinds.len() && self.compose(&typed) != reading {
                return Ok(Typed {
                    intended,
                    typed,
                    keys,
                    errors,
                });
            }
        }
        Err(format!("could not inject {kinds:?} into {intended}").into())
    }

    /// A tap aimed at key that lands on it, or with off_target on a different letter key.
    pub fn tap(&self, rng: &mut Rng, key: char, off_target: bool) -> Tap {
        let (cx, cy) = self.centers[&key];
        let spread = self.params.spread(key);
        let mut scale = 1.0;
        loop {
            for _ in 0..TAP_TRIES {
                let (sx, sy) = self.draw_sigma(rng, &spread);
                let x = py::round(cx + spread.bias_x + rng.gauss() * sx * scale, 3);
                let y = py::round(cy + spread.bias_y + rng.gauss() * sy * scale, 3);
                let hit = self.hit(x, y);
                let ok = if off_target {
                    hit.is_some_and(|h| h != key && h.is_ascii_lowercase())
                } else {
                    hit == Some(key)
                };
                if ok {
                    return Tap {
                        key: hit.unwrap_or(key),
                        x,
                        y,
                    };
                }
            }
            scale *= 1.5;
        }
    }

    /// Where a tap aimed at `key` lands before any hit test, as `tap` draws it.
    pub fn aim(&self, rng: &mut Rng, key: char) -> (f64, f64) {
        let (cx, cy) = self.centers[&key];
        let spread = self.params.spread(key);
        let (sx, sy) = self.draw_sigma(rng, &spread);
        (
            cx + spread.bias_x + rng.gauss() * sx,
            cy + spread.bias_y + rng.gauss() * sy,
        )
    }

    fn draw_sigma(&self, rng: &mut Rng, spread: &Spread) -> (f64, f64) {
        let p = &self.params;
        if p.tail_weight > 0.0 && rng.uniform() < p.tail_weight {
            (p.tail_sigma_x, p.tail_sigma_y)
        } else {
            (spread.sigma_x, spread.sigma_y)
        }
    }

    /// The character key a point falls on, if any.
    pub fn hit(&self, x: f64, y: f64) -> Option<char> {
        let mut chars = self.layout.hit(x, y).id.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) if self.centers.contains_key(&c) => Some(c),
            _ => None,
        }
    }

    pub fn center(&self, key: char) -> Option<(f64, f64)> {
        self.centers.get(&key).copied()
    }

    fn place(
        &self,
        intended: &[char],
        kinds: &[&'static str],
        rng: &mut Rng,
    ) -> Option<HashMap<usize, &'static str>> {
        let mut free: Vec<bool> = vec![true; intended.len()];
        let mut plan = HashMap::new();
        let mut ordered = kinds.to_vec();
        ordered.sort_by_key(|k| *k != "transposition");
        for kind in ordered {
            let mut options: Vec<usize> = (0..intended.len()).filter(|&i| free[i]).collect();
            if kind == "transposition" {
                options.retain(|&i| {
                    i + 1 < intended.len() && free[i + 1] && intended[i] != intended[i + 1]
                });
            }
            if options.is_empty() {
                return None;
            }
            let pos = if kind == "omission" {
                let weights: Vec<f64> = options
                    .iter()
                    .map(|&i| {
                        if VOWELS.contains(intended[i]) {
                            self.params.vowel_omission_weight
                        } else {
                            1.0
                        }
                    })
                    .collect();
                options[rng.weighted(&weights)]
            } else {
                options[rng.below(options.len())]
            };
            plan.insert(pos, kind);
            free[pos] = false;
            if kind == "transposition" {
                free[pos + 1] = false;
            }
        }
        Some(plan)
    }

    fn corrupt(
        &self,
        intended: &str,
        taps: &[Tap],
        kinds: &[&'static str],
        rng: &mut Rng,
    ) -> Option<(Vec<Tap>, Vec<Edit>)> {
        let chars: Vec<char> = intended.chars().collect();
        let plan = self.place(&chars, kinds, rng)?;
        let mut keys = Vec::new();
        let mut errors = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            let kind = plan.get(&i).copied();
            let emitted: Vec<Tap> = match kind {
                None => vec![taps[i]],
                Some("substitution") => vec![self.tap(rng, chars[i], true)],
                Some("omission") => Vec::new(),
                Some("insertion") => {
                    let extra = self.tap(rng, chars[i], true);
                    if rng.uniform() < 0.5 {
                        vec![extra, taps[i]]
                    } else {
                        vec![taps[i], extra]
                    }
                }
                Some(_) => vec![taps[i + 1], taps[i]],
            };
            let span = if kind == Some("transposition") { 2 } else { 1 };
            if let Some(kind) = kind {
                errors.push(Edit {
                    kind: kind.into(),
                    pos: i,
                    intended: chars[i..i + span].iter().collect(),
                    typed: emitted.iter().map(|t| t.key).collect(),
                });
            }
            keys.extend(emitted);
            i += span;
        }
        Some((keys, errors))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tap {
    pub key: char,
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Debug)]
pub struct Typed {
    pub intended: String,
    pub typed: String,
    pub keys: Vec<Tap>,
    pub errors: Vec<Edit>,
}

/// False for spellings real typists rarely use, such as ca for か or whu for う.
fn ordinary(spelling: &str) -> bool {
    if !spelling.chars().all(|c| c.is_ascii_lowercase()) {
        return false;
    }
    if spelling.starts_with('c') {
        return spelling.starts_with("ch");
    }
    !spelling.starts_with(['q', 'x', 'l'])
        && !["wh", "hw", "wu"].iter().any(|p| spelling.starts_with(p))
}

fn sokuon(following: &str, style: &Style) -> String {
    if following.starts_with("ch") {
        return style.sokuon_ch.to_string();
    }
    match following.chars().next() {
        Some(c) if c.is_ascii_lowercase() && !VOWELS.contains(c) && c != 'n' => c.to_string(),
        _ => format!("{}tu", style.small),
    }
}

fn moraic_n(following: &str, style: &Style) -> String {
    let single = match following.chars().next() {
        None => style.final_single_n,
        Some(c) if N_CONTINUATIONS.contains(c) || !c.is_ascii_lowercase() => false,
        Some(_) => style.single_n,
    };
    if single { "n" } else { "nn" }.into()
}

/// Optimal string alignment distance: substitution, insertion, deletion, adjacent swap.
pub fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut rows: Vec<Vec<usize>> = vec![(0..=b.len()).collect()];
    for i in 1..=a.len() {
        let mut row = vec![0; b.len() + 1];
        row[0] = i;
        for j in 1..=b.len() {
            row[j] = (rows[i - 1][j] + 1)
                .min(row[j - 1] + 1)
                .min(rows[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]));
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                row[j] = row[j].min(rows[i - 2][j - 2] + 1);
            }
        }
        rows.push(row);
    }
    rows[a.len()][b.len()]
}

pub fn sample_seed(seed: &str, sentence: &str, index: usize) -> u64 {
    let digest = Sha256::digest(format!("{seed}:{sentence}:{index}"));
    u64::from_be_bytes(digest[..8].try_into().expect("8 bytes"))
}

/// Per sentence, 3 clean samples and 6 typo samples, two each with 1, 2 and 3 errors. Seeds come
/// from the sentence id, so adding a sentence leaves every other sample unchanged.
pub fn build(generator: &Generator, sentences: &[Sentence], seed: &str) -> Result<Vec<Record>> {
    let plan: Vec<usize> = std::iter::repeat_n(0, CLEAN_SAMPLES)
        .chain(TYPO_ERRORS)
        .collect();
    let mut records = Vec::new();
    for s in sentences {
        let (mut clean, mut typo) = (0, 0);
        for (index, &n_errors) in plan.iter().enumerate() {
            let mut rng = Rng::new(sample_seed(seed, &s.id, index));
            let kinds = generator.draw_kinds(&mut rng, n_errors);
            let sample = generator
                .generate(&s.reading, &kinds, &mut rng)
                .map_err(|e| format!("{}: {e}", s.id))?;
            let id = if n_errors == 0 {
                clean += 1;
                format!("{}-c{}", s.id, clean - 1)
            } else {
                typo += 1;
                format!("{}-t{}", s.id, typo - 1)
            };
            records.push(Record {
                id,
                sentence: s.id.clone(),
                split: s.split.clone(),
                kind: if n_errors == 0 { "clean" } else { "typo" },
                surface: s.surface.clone(),
                n_errors,
                reading: s.reading.clone(),
                intended: sample.intended,
                typed: sample.typed,
                errors: sample.errors,
                keys: sample
                    .keys
                    .iter()
                    .map(|t| (t.key.to_string(), t.x, t.y))
                    .collect(),
            });
        }
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn style(kunrei: bool, single_n: bool) -> Style {
        Style {
            kunrei: [kunrei; FAMILIES.len()],
            single_n,
            final_single_n: false,
            sokuon_ch: 't',
            small: 'x',
        }
    }

    #[test]
    fn spells_as_the_style_says() {
        let g = Generator::new(GenParams::default());
        let spell = |reading: &str, s: &Style| g.romanize(reading, s).unwrap();
        assert_eq!(spell("しんぶん", &style(false, true)), "shinbunn");
        assert_eq!(spell("しんぶん", &style(true, false)), "sinnbunn");
        assert_eq!(spell("まっちゃ", &style(false, true)), "matcha");
        assert_eq!(spell("まっちゃ", &style(true, true)), "mattya");
        assert_eq!(spell("こんにちは", &style(false, true)), "konnnichiha");
        assert_eq!(spell("こーひー", &style(false, true)), "ko-hi-");
        assert_eq!(spell("ふぁいる", &style(false, true)), "fairu");
    }

    #[test]
    fn injects_exactly_the_errors_asked_for() {
        let g = Generator::new(GenParams::default());
        for seed in 0..200 {
            let mut rng = Rng::new(seed);
            let kinds = g.draw_kinds(&mut rng, 1 + seed as usize % 3);
            let t = g
                .generate("きょうはあめがふるみたい", &kinds, &mut rng)
                .unwrap();
            assert_eq!(edit_distance(&t.intended, &t.typed), kinds.len());
            assert_eq!(t.errors.len(), kinds.len());
            assert_eq!(t.keys.len(), t.typed.chars().count());
            for tap in &t.keys {
                assert_eq!(g.hit(tap.x, tap.y), Some(tap.key));
            }
        }
    }

    #[test]
    fn substitutions_land_on_another_letter() {
        let g = Generator::new(GenParams::default());
        let mut rng = Rng::new(7);
        for key in ['l', 'a', 'p', 'm', '-'] {
            for _ in 0..200 {
                let tap = g.tap(&mut rng, key, true);
                assert!(
                    tap.key != key && tap.key.is_ascii_lowercase(),
                    "{key}: {tap:?}"
                );
            }
        }
    }

    #[test]
    fn edit_distance_counts_a_swap_once() {
        assert_eq!(edit_distance("arigatou", "arigaotu"), 1);
        assert_eq!(edit_distance("arigatou", "arigtou"), 1);
        assert_eq!(edit_distance("abc", "ca"), 3);
    }

    #[test]
    fn loading_rejects_a_moved_split_a_repeated_id_and_an_odd_length() {
        let load = |name: &str, rows: &[String]| {
            let path =
                std::env::temp_dir().join(format!("sentences-{}-{name}.tsv", std::process::id()));
            let body = ["id\tsurface\treading\tsplit".to_string()]
                .iter()
                .chain(rows)
                .map(|r| format!("{r}\n"))
                .collect::<String>();
            fs::write(&path, body).unwrap();
            let loaded = load_sentences(&path);
            fs::remove_file(&path).unwrap();
            loaded
        };
        let row = |id: &str, reading: &str, split: &str| format!("{id}\t雨\t{reading}\t{split}");
        let split = split_for("x1");
        let moved = if split == "dev" { "test" } else { "dev" };
        assert!(load("ok", &[row("x1", "あめがふる", split)]).is_ok());
        assert!(load("moved", &[row("x1", "あめがふる", moved)]).is_err());
        assert!(
            load(
                "repeated",
                &[
                    row("x1", "あめがふる", split),
                    row("x1", "あめがふる", split)
                ]
            )
            .is_err()
        );
        assert!(load("short", &[row("x1", "あめ", split)]).is_err());
        assert!(load("long", &[row("x1", &"あ".repeat(23), split)]).is_err());
    }
}
