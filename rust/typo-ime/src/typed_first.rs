//! Reading and edit boundaries for the opt-in live conversion rules.

use crate::romaji::{Composition, is_kana_char};

/// Start of the kana whose vowel is repeated at the end, in observed key indices.
pub fn drawn_out_start(composed: &Composition) -> Option<usize> {
    if !composed.pending.is_empty()
        || !composed
            .chunks
            .iter()
            .all(|c| c.text.chars().all(is_kana_char))
    {
        return None;
    }
    let chunks = &composed.chunks;
    let mut at = chunks.len().checked_sub(1)?;
    let [vowel @ (b'a' | b'i' | b'u' | b'e' | b'o')] = chunks[at].romaji.as_bytes() else {
        return None;
    };
    let final_chunk = at;
    while at > 0
        && chunks[at].end - chunks[at].start == 1
        && chunks[at - 1].romaji.as_bytes().last() == Some(vowel)
    {
        at -= 1;
    }
    (at != final_chunk).then_some(chunks[at].start)
}

/// The kana of the final syllable and all repeated vowels after it.
pub fn drawn_out_syllable(composed: &Composition) -> Option<String> {
    let start = drawn_out_start(composed)?;
    Some(
        composed
            .chunks
            .iter()
            .skip_while(|chunk| chunk.start < start)
            .map(|chunk| chunk.text.as_str())
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::romaji::default_table;

    #[test]
    fn a_drawn_out_syllable_requires_kana_and_no_pending_keys() {
        let table = default_table();
        for (onset, vowel) in [("k", "a"), ("sh", "u"), ("n", "e"), ("m", "i"), ("t", "o")] {
            let long = format!("{onset}{vowel}{vowel}");
            let ready = table.compose(&long, false);
            assert_eq!(drawn_out_syllable(&ready), Some(ready.display()));
            for pending in ["r", "k", "sh", "n"] {
                let open = table.compose(&format!("{long}{pending}"), false);
                assert!(!open.pending.is_empty());
                assert_eq!(drawn_out_syllable(&open), None, "{long}{pending}");
            }
            for literal in ["f", "q", "1", "K", "?"] {
                let mixed = table.compose(&format!("{literal}{long}"), true);
                assert!(
                    mixed
                        .chunks
                        .iter()
                        .any(|chunk| !chunk.text.chars().all(is_kana_char)),
                    "{literal}{long}"
                );
                assert_eq!(drawn_out_syllable(&mixed), None, "{literal}{long}");
            }
        }
    }
}
