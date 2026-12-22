//! What the iOS keyboard bundles, and the compositions its Swift romaji table is tested against.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use typo_ime::keyboard::layout_json;
use typo_ime::romaji::{TABLE_TSV, default_table};

use crate::data::Result;

pub fn romaji_cases_path(root: &Path) -> PathBuf {
    root.join("ios/KeyboardTests/romaji_cases.json")
}

/// Writes ios/Keyboard/layout.json, ios/Keyboard/romaji.tsv, the collection screen's
/// ios/App/prompts.tsv and the typing game's ios/App/game.tsv; tests fail while any is stale.
pub fn export(root: &Path) -> Result<Vec<PathBuf>> {
    let dir = root.join("ios/Keyboard");
    let layout = dir.join("layout.json");
    fs::write(&layout, layout_json())?;
    let table = dir.join("romaji.tsv");
    fs::write(&table, TABLE_TSV)?;
    let prompts = root.join("ios/App/prompts.tsv");
    fs::copy(root.join("eval/corpus/prompts.tsv"), &prompts)?;
    let game = root.join("ios/App/game.tsv");
    fs::copy(root.join("eval/corpus/game.tsv"), &game)?;
    Ok(vec![layout, table, prompts, game])
}

#[derive(Serialize)]
pub struct RomajiCase {
    keys: String,
    #[serde(rename = "final")]
    final_: bool,
    display: String,
    pending: String,
    ends: Vec<usize>,
}

const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz-";
const EDGE_CASES: [&str; 21] = [
    "yoroshikuonehaidmaus",
    "konnnichiha",
    "sanpo",
    "shinbun",
    "kitte",
    "matcha",
    "ra-men",
    "nn",
    "nnn",
    "nnnn",
    "n'",
    "n'a",
    "ttt",
    "xtu",
    "ltsu",
    "-",
    "--",
    "nya",
    "nyn",
    "kya",
    "qqq",
];

/// SplitMix64: the cases only need to be the same on every run, not random.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn between(&mut self, low: usize, high: usize) -> usize {
        low + self.below(high - low + 1)
    }

    fn letter(&mut self) -> char {
        char::from(ALPHABET[self.below(ALPHABET.len())])
    }
}

/// Spellings run together, then up to three letters substituted, deleted or inserted.
fn typo_like(rng: &mut Rng, spellings: &[&str]) -> String {
    let mut chars: Vec<char> = (0..rng.between(1, 8))
        .flat_map(|_| {
            spellings[rng.below(spellings.len())]
                .chars()
                .collect::<Vec<_>>()
        })
        .collect();
    for _ in 0..rng.between(0, 3) {
        let i = rng.below(chars.len());
        match rng.below(3) {
            0 => chars[i] = rng.letter(),
            1 if chars.len() > 1 => {
                chars.remove(i);
            }
            _ => {
                let letter = rng.letter();
                chars.insert(i, letter);
            }
        }
    }
    chars.into_iter().collect()
}

/// Edge cases, every rule, random letters and typo-like romaji, each composed as typed so far
/// and as committed.
pub fn romaji_cases() -> Vec<RomajiCase> {
    let table = default_table();
    let mut rng = Rng(7);
    let spellings: BTreeSet<String> = table
        .kana_spellings()
        .into_iter()
        .flat_map(|(_, list)| list)
        .collect();
    let spellings: Vec<&str> = spellings.iter().map(String::as_str).collect();
    let mut inputs: Vec<String> = EDGE_CASES.iter().map(|s| (*s).to_owned()).collect();
    inputs.extend(table.rules().iter().map(|r| r.romaji.clone()));
    for _ in 0..3000 {
        let len = rng.between(1, 20);
        inputs.push((0..len).map(|_| rng.letter()).collect());
    }
    for _ in 0..3000 {
        inputs.push(typo_like(&mut rng, &spellings));
    }
    // Keys of the number and symbol pages among romaji, the hyphen and the symbols Mozc's table
    // has rules for among them.
    let literals: Vec<char> = "0123456789、。！？-/:@()「」¥&[]{}#%^*+=_\\;|<>\"'$€.,・~\u{2010}"
        .chars()
        .collect();
    for _ in 0..1000 {
        let mut keys: Vec<char> = typo_like(&mut rng, &spellings).chars().collect();
        for _ in 0..rng.between(1, 3) {
            let at = rng.below(keys.len() + 1);
            keys.insert(at, literals[rng.below(literals.len())]);
        }
        inputs.push(keys.into_iter().collect());
    }
    let mut cases = Vec::with_capacity(inputs.len() * 2);
    for keys in inputs {
        for final_ in [false, true] {
            let c = table.compose(&keys, final_);
            cases.push(RomajiCase {
                display: c.display(),
                pending: c.pending.clone(),
                ends: c.chunks.iter().map(|chunk| chunk.end).collect(),
                keys: keys.clone(),
                final_,
            });
        }
    }
    cases
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_bundled_prompts_are_current() {
        assert!(
            include_str!("../../../ios/App/prompts.tsv")
                == include_str!("../../../eval/corpus/prompts.tsv"),
            "ios/App/prompts.tsv is stale; run `just ios-data`"
        );
    }

    #[test]
    fn the_bundled_scenarios_are_current() {
        assert!(
            include_str!("../../../ios/App/game.tsv")
                == include_str!("../../../eval/corpus/game.tsv"),
            "ios/App/game.tsv is stale; run `just ios-data`"
        );
    }
}
