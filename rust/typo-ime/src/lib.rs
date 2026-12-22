//! A typo-tolerant romaji IME decoder for the iPhone QWERTY keyboard, built on the Mozc dictionary.

pub mod channel;
pub mod decoder;
pub mod english;
pub mod front;
pub mod keyboard;
pub mod learning;
pub mod lexicon;
pub mod list;
pub mod literal;
pub mod memory;
pub mod ngram;
pub mod num;
pub mod romaji;
pub mod typed_first;
mod types;

pub use decoder::{DecodeError, Decoder};
pub use lexicon::Lexicon;
pub use types::{
    Candidate, DecodeResult, DecoderParams, Keystroke, Segment, SpellingOrder, keystrokes,
};
