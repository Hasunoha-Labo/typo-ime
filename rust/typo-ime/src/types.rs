//! Data shapes shared by the decoder, the keyboard's C interface and the evaluation tools.

use serde::{Deserialize, Serialize};

/// One observed key press. x and y are the tap point in key-pitch units (see keyboard.rs).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Keystroke {
    pub key: char,
    pub x: Option<f64>,
    pub y: Option<f64>,
}

impl Keystroke {
    pub fn at(key: char, x: f64, y: f64) -> Self {
        Keystroke {
            key,
            x: Some(x),
            y: Some(y),
        }
    }
}

pub fn keystrokes(text: &str) -> Vec<Keystroke> {
    text.chars()
        .map(|key| Keystroke {
            key,
            x: None,
            y: None,
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Segment {
    pub surface: String,
    pub reading: String,
    pub romaji: String,
    pub observed: String,
    pub edited: bool,
    /// Mozc's left and right part-of-speech ids; the right id of the last segment committed is
    /// what `Decoder::decode_after` takes.
    pub lid: u16,
    pub rid: u16,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Candidate {
    pub surface: String,
    pub reading: String,
    pub romaji: String,
    pub cost: i64,
    pub channel: f64,
    pub segments: Vec<Segment>,
    pub corrected: bool,
    /// The keys spelled in Latin letters, every one of them, pending ones too.
    pub english: bool,
    /// A cheapest spelling path for this conversion supplies a key after the last observed one.
    #[serde(skip)]
    pub tail_completion: bool,
}

/// Tunable decoder settings. Channel costs are nats; scale converts them to Mozc cost units.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DecoderParams {
    pub scale: f64,
    pub sigma_x: f64,
    pub sigma_y: f64,
    /// The share of taps from a broader Gaussian around the same aim point: the misses of two
    /// keys that a Gaussian as tight as most taps cannot explain. 0 scores the core alone.
    pub tail_weight: f64,
    pub tail_sigma_x: f64,
    pub tail_sigma_y: f64,
    /// Per letter row, top to bottom, where taps land from the cap center, in key pitches with y
    /// down. The channel scores a key around that point.
    pub row_aim: [[f64; 2]; 3],
    pub p_delete: f64,
    pub p_insert: f64,
    pub p_insert_far: f64,
    pub p_transpose: f64,
    /// Allow a single transposition across the seam of two units in one word.
    pub cross_unit_transposition: bool,
    pub max_unit_cost: f64,
    pub max_word_edits: u32,
    pub max_word_channel: f64,
    pub core_cost: u16,
    pub unknown_cost: i64,
    pub auto_margin: i64,
    pub rival_margin: i64,
    /// Hold corrections that only extend the typed reading for Enter.
    pub extended_completion: bool,
    /// Keep a kana-valid drawn-out ending if the winning correction does not end in its kana.
    pub protect_drawn_out: bool,
    /// Price a short kana literal only when choosing the surface shown by the keyboard.
    pub hiragana_display: bool,
    /// Show the literal only where the dictionary spells a drawn-out ending poorly.
    pub drawn_out_display: bool,
    pub beam: usize,
    /// Connect the first word to the word committed before the keys, as Mozc does with its
    /// history, instead of to the start of a sentence.
    pub left_context: bool,
    /// Put first the conversion of the first reading that the character n-gram prefers
    /// (`Decoder::with_ngram`), weighing its cost above the first at `rerank_lambda` nats per
    /// `scale` and switching only for more than `rerank_tau` nats.
    pub rerank: bool,
    pub rerank_lambda: f64,
    pub rerank_tau: f64,
    /// Offer the keys spelled in Latin letters when every one is a letter, priced by the English
    /// word list and letter n-gram (`Decoder::with_english`) at `english_cost` plus
    /// `english_scale` per nat.
    pub english: bool,
    pub english_cost: i64,
    pub english_scale: f64,
    /// When no correction applies, a correction stays ahead of a conversion of the keys as typed
    /// only while it costs less than that conversion plus this; None keeps the order the reading
    /// slots give.
    pub typed_margin: Option<i64>,
    /// Where the strip puts the other spellings of the readings it shows corrections of, when
    /// `typed_margin` orders it.
    pub spellings: SpellingOrder,
    /// When the keys spelled in letters are the baseline, a correction's channel cost counts this
    /// much more against `auto_margin`: keys that read as typed in letters need more evidence of
    /// a typo before they are rewritten.
    pub english_edit_weight: f64,
}

impl Default for DecoderParams {
    fn default() -> Self {
        DecoderParams {
            scale: 700.0,
            sigma_x: 0.35,
            sigma_y: 0.45,
            tail_weight: 0.05,
            tail_sigma_x: 0.75,
            tail_sigma_y: 0.75,
            row_aim: [[0.0; 2]; 3],
            p_delete: 0.05,
            p_insert: 0.01,
            p_insert_far: 0.001,
            p_transpose: 0.03,
            cross_unit_transposition: false,
            max_unit_cost: 8.0,
            max_word_edits: 3,
            max_word_channel: 20.0,
            core_cost: 6000,
            unknown_cost: 12000,
            auto_margin: 4000,
            rival_margin: 0,
            extended_completion: false,
            protect_drawn_out: false,
            hiragana_display: false,
            drawn_out_display: false,
            beam: 6,
            left_context: false,
            rerank: false,
            rerank_lambda: 1.0,
            rerank_tau: 1.0,
            english: true,
            english_cost: 7000,
            english_scale: 300.0,
            typed_margin: Some(500),
            spellings: SpellingOrder::InsteadOfTyped,
            english_edit_weight: 0.0,
        }
    }
}

/// The places of a correction's other spellings in a strip that `typed_margin` orders. None of
/// them moves the first candidate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpellingOrder {
    /// Corrections leave in the order the reading slots give, so a costly first candidate of a
    /// later reading holds back the cheaper spellings of an earlier one.
    Queued,
    /// A correction behind the head of the queue that costs less than the head goes ahead of
    /// the conversions as typed that it would go ahead of were it the head.
    ByCost,
    /// The spellings left out of the queued strip take the places of the costliest conversions
    /// as typed that cost more than them, after the first of their reading; no correction moves.
    #[default]
    InsteadOfTyped,
    /// The strip of `InsteadOfTyped`, each correction's spellings right behind the first of its
    /// reading.
    NextTo,
    /// Every spelling of a correction's reading right behind the first of it, as far as the
    /// strip reaches.
    NextToAll,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DecodeResult {
    pub preedit: String,
    pub pending: String,
    pub baseline: Option<Candidate>,
    pub candidates: Vec<Candidate>,
    pub auto_apply: bool,
    /// For a leading tail completion, the cheapest discovered different reading's cost minus its cost.
    #[serde(skip)]
    pub tail_rival_gap: Option<i64>,
}

impl DecodeResult {
    pub fn top(&self) -> Option<&Candidate> {
        self.candidates.first()
    }

    /// What a keyboard inserts on commit: the first candidate, as typed if there is none.
    pub fn commit_text(&self) -> &str {
        match (&self.candidates.first(), &self.baseline) {
            (Some(top), _) => &top.surface,
            (None, Some(baseline)) => &baseline.surface,
            (None, None) => &self.preedit,
        }
    }
}
