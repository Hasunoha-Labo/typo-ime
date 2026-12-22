//! The learning replay: the dev samples and the cases as the strip shows them while they are
//! typed, each candidate picked in turn into an empty memory and the same keys typed again; a
//! corrected candidate, its reading typed as it should have been. `tests/learning.rs` runs it, and so does check 9 of the
//! English rule in docs/experiments.md, with `english` off and on.

use std::path::Path;
use std::thread;

use serde::Serialize;
use typo_ime::learning::{self, Memory};
use typo_ime::{DecodeResult, Decoder, DecoderParams, keystrokes};

use crate::data::Result;
use crate::parity::{self, Input};

/// The day every pick is learned on, in days since the Unix epoch.
pub const DAY: u32 = 20_380;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Exact,
    Corrected,
    /// An English form of keys the word list lacks, which the letter n-gram prices.
    Unlisted,
}

#[derive(Clone, Debug, Serialize)]
pub struct Replayed {
    pub id: String,
    pub index: usize,
    pub surface: String,
    pub kind: Kind,
    /// What came first when the keys were typed again.
    pub first: String,
    /// What came first when the retyped keys were typed without the learned pick.
    pub before: String,
    /// The shortest reading, in characters, among the learned entries the new first candidate
    /// uses, when learning changed what came first.
    pub fired: Option<usize>,
}

impl Replayed {
    pub fn came_first(&self) -> bool {
        self.first == self.surface
    }

    pub fn describe(&self) -> String {
        format!(
            "{} #{}: {} came before {}",
            self.id, self.index, self.first, self.surface
        )
    }
}

/// Every `step`th of the parity fixture's decodes typed so far (final=false): the dev samples and
/// the cases that are not final.
pub fn inputs(root: &Path, step: usize) -> Result<Vec<Input>> {
    Ok(parity::inputs(root)?
        .into_iter()
        .filter(|input| !input.final_)
        .step_by(step.max(1))
        .collect())
}

/// Each pick the replay makes from `inputs` and what came first after it, on every core. Only an
/// English form is learned whole with letters typed as letters in it, so the other candidates
/// with letters are left out. The first candidate is left out too, unless the rerank moved it
/// there. `decoder` should search on one thread.
pub fn replay(decoder: &Decoder, inputs: &[Input]) -> Result<Vec<Replayed>> {
    let threads = thread::available_parallelism().map_or(1, |n| n.get());
    let chunk = inputs.len().div_ceil(threads).max(1);
    let parts: Vec<Result<Vec<Replayed>>> = thread::scope(|scope| {
        let workers: Vec<_> = inputs
            .chunks(chunk)
            .map(|part| scope.spawn(move || replay_part(decoder, part)))
            .collect();
        workers
            .into_iter()
            .map(|w| w.join().expect("a replay thread panicked"))
            .collect()
    });
    let mut all = Vec::new();
    for part in parts {
        all.extend(part?);
    }
    Ok(all)
}

fn decode(decoder: &Decoder, keys: &[typo_ime::Keystroke]) -> Result<DecodeResult> {
    decoder
        .decode(keys, false, parity::LIMIT)
        .map_err(|e| format!("{e:?}").into())
}

fn replay_part(decoder: &Decoder, inputs: &[Input]) -> Result<Vec<Replayed>> {
    let unranked = decoder.with_params(DecoderParams {
        rerank: false,
        ..decoder.params().clone()
    });
    let first = |r: &DecodeResult| r.candidates.first().map(|c| c.surface.clone());
    let mut out = Vec::new();
    for input in inputs {
        let shown = decode(decoder, &input.keys)?;
        let moved = first(&decode(&unranked, &input.keys)?) != first(&shown);
        let picks = learning::picks(decoder, &shown);
        for (index, pick) in shown.candidates.iter().enumerate() {
            let letters = !pick.english && pick.reading.chars().any(|c| c.is_ascii());
            if (index == 0 && !moved) || letters {
                continue;
            }
            let mut memory = Memory::new();
            if !memory.learn(&picks[index], true, decoder.lexicon().as_ref(), DAY) {
                return Err(format!("{} #{index}: nothing to learn", input.id).into());
            }
            let learned = decoder.with_learned(memory.learned());
            let keys = if pick.corrected {
                keystrokes(&pick.romaji)
            } else {
                input.keys.clone()
            };
            let before = if pick.corrected {
                first(&decode(decoder, &keys)?).unwrap_or_default()
            } else {
                first(&shown).unwrap_or_default()
            };
            let unlisted = pick.english
                && decoder
                    .english()
                    .is_some_and(|e| e.words.forms(&pick.reading).is_none());
            let after = decode(&learned, &keys)?;
            let first_after = first(&after).unwrap_or_default();
            let fired = if first_after == before {
                None
            } else {
                match (after.candidates.first(), memory.learned()) {
                    (Some(top), Some(entries)) => top
                        .segments
                        .iter()
                        .filter(|seg| {
                            entries
                                .entry(&seg.reading, &seg.surface, seg.lid, seg.rid)
                                .is_some()
                        })
                        .map(|seg| seg.reading.chars().count())
                        .min(),
                    _ => None,
                }
            };
            out.push(Replayed {
                id: input.id.clone(),
                index,
                surface: pick.surface.clone(),
                kind: if unlisted {
                    Kind::Unlisted
                } else if pick.corrected {
                    Kind::Corrected
                } else {
                    Kind::Exact
                },
                first: first_after,
                before,
                fired,
            });
        }
    }
    Ok(out)
}

/// Whether `surface`, picked from the strip for `keys`, comes first the next time they are typed.
pub fn picked_first(decoder: &Decoder, keys: &str, surface: &str) -> Result<bool> {
    let keys = keystrokes(keys);
    let shown = decode(decoder, &keys)?;
    let Some(index) = shown.candidates.iter().position(|c| c.surface == surface) else {
        return Ok(false);
    };
    let mut memory = Memory::new();
    memory.learn(
        &learning::picks(decoder, &shown)[index],
        true,
        decoder.lexicon().as_ref(),
        DAY,
    );
    let again = decode(&decoder.with_learned(memory.learned()), &keys)?;
    Ok(again
        .candidates
        .first()
        .is_some_and(|c| c.surface == surface))
}
