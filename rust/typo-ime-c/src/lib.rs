//! The decoder behind a C interface for the iPhone keyboard; see ios/TypoIMEFFI/typo_ime.h.

mod complete;
#[cfg(test)]
#[path = "../tests/support/front_policy_bench.rs"]
mod front_policy_bench;
#[cfg(test)]
mod reuse_equivalence;

use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char};
use std::panic::{UnwindSafe, catch_unwind};
use std::path::Path;
use std::ptr;
#[cfg(any(test, target_os = "macos"))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use typo_ime::english::English;
use typo_ime::front::{self, FrontPart};
use typo_ime::learning::{self, Memory, Pick};
use typo_ime::list::Kaomoji;
use typo_ime::literal;
use typo_ime::ngram::NGram;
use typo_ime::romaji::default_table;
use typo_ime::{
    Candidate, DecodeError, DecodeResult, Decoder, DecoderParams, Keystroke, Lexicon, Segment,
};

/// A TypoDecoder: the decoder and what it has learned.
pub struct Session {
    #[cfg(any(test, target_os = "macos"))]
    independent_searches: AtomicBool,
    /// Replaced rather than changed when learning changes, so a decode keeps the one it began
    /// with.
    decoder: RwLock<Arc<Decoder>>,
    memory: Mutex<Memory>,
    fronts: Mutex<Fronts>,
    typed: Mutex<Typed>,
    enter_gate: Mutex<complete::EnterGate>,
    kaomoji: Arc<OnceLock<Kaomoji>>,
}

/// The last decode of keys still being typed. A symbol typed after letters offers the
/// completion of the letters as they were being typed, which the key before it decoded.
#[derive(Default)]
struct Typed {
    last: Option<Decoded>,
    #[cfg(test)]
    reused: usize,
}

/// A decode with what it was decoded with. The decoder is held so that no other decoder can take
/// its address.
struct Decoded {
    decoder: Arc<Decoder>,
    left: Vec<u16>,
    taps: Vec<Tap>,
    limit: usize,
    result: DecodeResult,
}

impl Typed {
    fn decode(
        &mut self,
        decoder: &Arc<Decoder>,
        left: &[u16],
        keys: &[Keystroke],
        limit: usize,
    ) -> Result<DecodeResult, DecodeError> {
        if let Some(last) = &self.last
            && Arc::ptr_eq(&last.decoder, decoder)
            && last.left == left
            && last.taps == taps(keys)
            && last.limit == limit
        {
            #[cfg(test)]
            {
                self.reused += 1;
            }
            return Ok(last.result.clone());
        }
        decoder.decode_after(left, keys, false, limit)
    }

    fn keep(
        &mut self,
        decoder: &Arc<Decoder>,
        left: &[u16],
        keys: &[Keystroke],
        limit: usize,
        result: &DecodeResult,
    ) {
        self.last = Some(Decoded {
            decoder: decoder.clone(),
            left: left.to_vec(),
            taps: taps(keys),
            limit,
            result: result.clone(),
        });
    }
}

/// Decodes of the leading keys that front parts come from. The front of a long input stays put
/// while the user types on, so most keys find them here.
#[derive(Default)]
struct Fronts {
    /// The decoder they were decoded with; a new one, after learning, decodes otherwise. Held so
    /// that no other decoder can take its address.
    decoder: Option<Arc<Decoder>>,
    recent: VecDeque<(Vec<u16>, Vec<Tap>, DecodeResult)>,
    #[cfg(test)]
    misses: usize,
}

/// A key and the bits of its tap point, so decodes of the same taps are found again.
type Tap = (char, Option<u64>, Option<u64>);

fn taps(keys: &[Keystroke]) -> Vec<Tap> {
    keys.iter()
        .map(|k| (k.key, k.x.map(f64::to_bits), k.y.map(f64::to_bits)))
        .collect()
}

const FRONT_DECODES: usize = 32;

impl Fronts {
    fn decode(
        &mut self,
        decoder: &Arc<Decoder>,
        left: &[u16],
        keys: &[Keystroke],
    ) -> Result<DecodeResult, DecodeError> {
        if !self
            .decoder
            .as_ref()
            .is_some_and(|d| Arc::ptr_eq(d, decoder))
        {
            self.decoder = Some(decoder.clone());
            self.recent.clear();
        }
        let taps = taps(keys);
        if let Some(at) = self
            .recent
            .iter()
            .position(|(l, t, _)| l.as_slice() == left && *t == taps)
        {
            let hit = self.recent.remove(at).expect("found above");
            let result = hit.2.clone();
            self.recent.push_back(hit);
            return Ok(result);
        }
        let result = decoder.decode_after(left, keys, true, LIMIT)?;
        #[cfg(test)]
        {
            self.misses += 1;
        }
        if self.recent.len() == FRONT_DECODES {
            self.recent.pop_front();
        }
        self.recent.push_back((left.to_vec(), taps, result.clone()));
        Ok(result)
    }
}

/// How many candidates a decode of leading keys keeps, as the keyboard's strip asks for.
const LIMIT: usize = 8;

impl Session {
    fn new(decoder: Decoder, memory: Memory, kaomoji: Arc<OnceLock<Kaomoji>>) -> Self {
        Self {
            #[cfg(any(test, target_os = "macos"))]
            independent_searches: AtomicBool::new(false),
            decoder: RwLock::new(Arc::new(decoder)),
            memory: Mutex::new(memory),
            fronts: Mutex::default(),
            typed: Mutex::default(),
            enter_gate: Mutex::default(),
            kaomoji,
        }
    }

    fn decoder(&self) -> Arc<Decoder> {
        self.decoder
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn fronts(&self) -> MutexGuard<'_, Fronts> {
        self.fronts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn typed(&self) -> MutexGuard<'_, Typed> {
        self.typed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn replace(&self, decoder: Decoder) {
        *self.decoder.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(decoder);
    }

    fn relearn(&self, memory: &Memory) {
        self.replace(self.decoder().with_learned(memory.learned()));
    }

    fn learn(&self, pick: &Pick, picked: bool) -> bool {
        let lexicon = self.decoder().lexicon().clone();
        let mut memory = self.memory();
        let changed = memory.learn(pick, picked, lexicon.as_ref(), today());
        if changed {
            self.relearn(&memory);
        }
        changed
    }
}

fn today() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| (d.as_secs() / 86_400) as u32)
}

/// # Safety
/// `text` must be a NUL-terminated string or null.
unsafe fn string<'a>(text: *const c_char) -> Option<&'a str> {
    if text.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(text) }.to_str().ok()
}

#[repr(C)]
pub struct TypoTap {
    key: u32,
    x: f64,
    y: f64,
}

/// A panic unwinding out of an extern "C" function aborts the process, which would take the
/// keyboard down with it; a failed call returns null instead.
fn guard<T>(fallback: T, body: impl FnOnce() -> T + UnwindSafe) -> T {
    catch_unwind(body).unwrap_or(fallback)
}

/// # Safety
/// `path` must be a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typo_decoder_open(path: *const c_char) -> *mut Session {
    let Some(path) = (unsafe { string(path) }) else {
        return ptr::null_mut();
    };
    guard(ptr::null_mut(), || match Lexicon::open(Path::new(path)) {
        Ok(lexicon) => Box::into_raw(Box::new(Session::new(
            Decoder::new(
                Arc::new(lexicon),
                DecoderParams {
                    left_context: true,
                    ..DecoderParams::default()
                },
            ),
            Memory::new(),
            Arc::default(),
        ))),
        Err(_) => ptr::null_mut(),
    })
}

/// # Safety
/// `decoder` must be live. This setting is available to the macOS host tests.
#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typo_decoder_use_independent_searches(decoder: *const Session) -> bool {
    let Some(session) = (unsafe { decoder.as_ref() }) else {
        return false;
    };
    session.independent_searches.store(true, Ordering::Relaxed);
    true
}

/// # Safety
/// `decoder` must come from `typo_decoder_open` and not be used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typo_decoder_free(decoder: *mut Session) {
    if !decoder.is_null() {
        drop(unsafe { Box::from_raw(decoder) });
    }
}

/// # Safety
/// `decoder` must come from `typo_decoder_open`, and `words` and `letters` must be
/// NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typo_decoder_open_english(
    decoder: *const Session,
    words: *const c_char,
    letters: *const c_char,
) -> bool {
    let (Some(session), Some(words), Some(letters)) = (
        unsafe { decoder.as_ref() },
        unsafe { string(words) },
        unsafe { string(letters) },
    ) else {
        return false;
    };
    guard(false, || {
        let Ok(english) = English::open(Path::new(words), Path::new(letters)) else {
            return false;
        };
        let decoder = session.decoder().with_english(Some(Arc::new(english)));
        *session
            .decoder
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Arc::new(decoder);
        true
    })
}

/// # Safety
/// `decoder` must come from `typo_decoder_open`, and `path` must be a NUL-terminated
/// path to an immutable resource.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typo_decoder_open_kaomoji(
    decoder: *const Session,
    path: *const c_char,
) -> bool {
    let (Some(session), Some(path)) = (unsafe { decoder.as_ref() }, unsafe { string(path) }) else {
        return false;
    };
    guard(false, || {
        session.kaomoji.get().is_some()
            || Kaomoji::open(Path::new(path)).is_ok_and(|table| {
                session.kaomoji.set(table).is_ok() || session.kaomoji.get().is_some()
            })
    })
}

/// # Safety
/// `decoder` must come from `typo_decoder_open`, and `dir` must be a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typo_decoder_open_memory(
    decoder: *const Session,
    dir: *const c_char,
) -> bool {
    let (Some(session), Some(dir)) = (unsafe { decoder.as_ref() }, unsafe { string(dir) }) else {
        return false;
    };
    guard(false, || {
        let lexicon = session.decoder().lexicon().clone();
        let memory = Memory::open(Path::new(dir), lexicon.as_ref(), today());
        let on = !memory.is_paused();
        session.relearn(&memory);
        *session.memory() = memory;
        on
    })
}

/// Returns `decoder` when reused, a new owned session when changed, or null on failure.
///
/// # Safety
/// `decoder` must be live, and `dir` and `request` must be NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typo_decoder_prepare_reset(
    decoder: *mut Session,
    dir: *const c_char,
    request: *const c_char,
) -> *mut Session {
    let (Some(session), Some(dir), Some(request)) = (
        unsafe { decoder.as_ref() },
        unsafe { string(dir) },
        unsafe { string(request) },
    ) else {
        return ptr::null_mut();
    };
    guard(ptr::null_mut(), || {
        let configured = session.decoder();
        match session.memory().prepare_reset(
            Path::new(dir),
            request,
            configured.lexicon().as_ref(),
            today(),
        ) {
            Ok(None) => decoder,
            Ok(Some(memory)) => Box::into_raw(Box::new(Session::new(
                configured.with_learned(memory.learned()),
                memory,
                session.kaomoji.clone(),
            ))),
            Err(_) => ptr::null_mut(),
        }
    })
}

/// # Safety
/// `decoder` must come from `typo_decoder_open` or `typo_decoder_prepare_reset`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typo_decoder_reset_notice(decoder: *const Session, shown: bool) -> bool {
    let Some(session) = (unsafe { decoder.as_ref() }) else {
        return false;
    };
    guard(false, || {
        let mut memory = session.memory();
        if shown {
            memory.notice_shown();
        }
        memory.notice_owed()
    })
}

/// # Safety
/// `decoder` must come from `typo_decoder_open`, and `path` must be a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typo_decoder_open_ngram(
    decoder: *const Session,
    path: *const c_char,
) -> bool {
    let (Some(session), Some(path)) = (unsafe { decoder.as_ref() }, unsafe { string(path) }) else {
        return false;
    };
    guard(false, || match NGram::open(Path::new(path)) {
        Ok(ngram) => {
            session.replace(session.decoder().with_ngram(Some(Arc::new(ngram))));
            true
        }
        Err(_) => false,
    })
}

/// # Safety
/// `decoder` must come from `typo_decoder_open`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typo_decoder_set_rerank(decoder: *const Session, on: bool) -> bool {
    let Some(session) = (unsafe { decoder.as_ref() }) else {
        return false;
    };
    guard(false, || {
        let current = session.decoder();
        let mut params = current.params().clone();
        params.rerank = on;
        session.replace(current.with_params(params));
        true
    })
}

/// # Safety
/// `decoder` must come from `typo_decoder_open`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typo_decoder_set_typed_first(decoder: *const Session, steps: u8) -> bool {
    let Some(session) = (unsafe { decoder.as_ref() }) else {
        return false;
    };
    guard(false, || {
        let current = session.decoder();
        let mut params = current.params().clone();
        params.extended_completion = steps & 1 != 0;
        params.protect_drawn_out = steps & 2 != 0;
        params.hiragana_display = steps & 4 != 0;
        params.drawn_out_display = steps & 8 != 0;
        params.cross_unit_transposition = steps & 16 != 0;
        session.replace(current.with_params(params));
        true
    })
}

/// # Safety
/// `decoder` must come from `typo_decoder_open`, and `token` must be a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typo_decoder_learn(
    decoder: *const Session,
    token: *const c_char,
    picked: bool,
) -> bool {
    let (Some(session), Some(token)) = (unsafe { decoder.as_ref() }, unsafe { string(token) })
    else {
        return false;
    };
    guard(false, || {
        serde_json::from_str::<Pick>(token).is_ok_and(|pick| session.learn(&pick, picked))
    })
}

/// # Safety
/// `decoder` must come from `typo_decoder_open`; `reading` and `surface` must be NUL-terminated
/// strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typo_decoder_learn_text(
    decoder: *const Session,
    reading: *const c_char,
    surface: *const c_char,
    gap: i64,
) -> bool {
    let (Some(session), Some(reading), Some(surface)) = (
        unsafe { decoder.as_ref() },
        unsafe { string(reading) },
        unsafe { string(surface) },
    ) else {
        return false;
    };
    guard(false, || {
        let pick = learning::text_pick(&session.decoder(), reading, surface, gap);
        session.learn(&pick, true)
    })
}

/// # Safety
/// `decoder` must come from `typo_decoder_open`; `tokens` must be a NUL-terminated string,
/// `reading` and `surface` NUL-terminated strings or null, and `taps` must point to `count` taps.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typo_decoder_learn_sentence(
    decoder: *const Session,
    reading: *const c_char,
    surface: *const c_char,
    taps: *const TypoTap,
    count: usize,
    tokens: *const c_char,
) -> bool {
    let (Some(session), Some(tokens)) = (unsafe { decoder.as_ref() }, unsafe { string(tokens) })
    else {
        return false;
    };
    let after = unsafe { string(reading) }.zip(unsafe { string(surface) });
    let Some(keys) = (unsafe { keystrokes(taps, count) }) else {
        return false;
    };
    guard(false, || {
        let Ok(tokens) = serde_json::from_str::<Vec<String>>(tokens) else {
            return false;
        };
        let Ok(picks) = tokens
            .iter()
            .map(|t| serde_json::from_str::<Pick>(t))
            .collect::<Result<Vec<_>, _>>()
        else {
            return false;
        };
        let decoder = session.decoder();
        let left = after.map_or(Vec::new(), |(r, s)| decoder.left_ids(r, s));
        front::sentence_pick(&decoder, &left, &keys, &picks)
            .is_ok_and(|(pick, picked)| session.learn(&pick, picked))
    })
}

/// # Safety
/// `decoder` must come from `typo_decoder_open`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typo_decoder_save(decoder: *const Session) -> bool {
    let Some(session) = (unsafe { decoder.as_ref() }) else {
        return false;
    };
    guard(false, || session.memory().save(today()).is_ok())
}

/// The word a candidate ends with, which keys typed after its commit are decoded after. A
/// learned segment can hold several words, so it comes from the pick's words.
fn last_word(pick: &Pick) -> Value {
    pick.words.last().map_or(
        Value::Null,
        |w| json!({"reading": w.reading, "surface": w.surface}),
    )
}

/// The word the keys typed after `c` convert after: a symbol typed after its letters, which
/// its pick leaves out, as 。 starts the next sentence; otherwise the last word it teaches.
fn last_word_of(c: &Candidate, pick: &Pick) -> Value {
    match literal::symbols_after_letters(c).last() {
        Some(s) => json!({"reading": s.reading, "surface": s.surface}),
        None => last_word(pick),
    }
}

fn candidate(c: &Candidate, pick: Option<&Pick>) -> Value {
    let mut value = json!({
        "surface": c.surface,
        "reading": c.reading,
        "romaji": c.romaji,
        "cost": c.cost,
        "channel": c.channel,
        "corrected": c.corrected,
        "english": c.english,
    });
    if let Some(pick) = pick {
        if !pick.has_explicit_latin() {
            value["learn"] = json!(serde_json::to_string(pick).expect("a pick serializes"));
        }
        value["last_word"] = last_word_of(c, pick);
    }
    value
}

/// Select a surface after the lattice, gate, front parts and learning costs have been decided.
fn hiragana_lead(
    decoder: &Decoder,
    result: &DecodeResult,
    keys: &[Keystroke],
    final_: bool,
) -> Option<Value> {
    if !(decoder.params().hiragana_display || decoder.params().drawn_out_display)
        || !result.pending.is_empty()
    {
        return None;
    }
    if let Some((letters, symbols)) = literal::split_symbols(result) {
        let keys = &keys[..keys.len() - symbols.len()];
        let mut choice = hiragana_for_letters(decoder, &letters, keys, true)?;
        with_symbols(&mut choice, &symbols);
        return Some(choice);
    }
    hiragana_for_letters(decoder, result, keys, final_)
}

fn hiragana_for_letters(
    decoder: &Decoder,
    result: &DecodeResult,
    keys: &[Keystroke],
    final_: bool,
) -> Option<Value> {
    let head = result.top().filter(|c| !c.corrected && !c.english)?;
    let keys: String = keys.iter().map(|k| k.key).collect();
    let composed = typo_ime::romaji::default_table().compose(&keys, final_);
    let units = composed.chunks.len();
    if !(1..=4).contains(&units)
        || !head.reading.chars().all(typo_ime::romaji::is_kana_char)
        || composed.display() != head.reading
    {
        return None;
    }
    if decoder.params().drawn_out_display {
        let surface = drawn_out_surface(decoder, result, &composed)?;
        let picks = learning::picks(decoder, result);
        let mut choice = candidate(head, picks.first());
        // Keep the learning token, connection word and costs of the ranked head.
        choice["surface"] = json!(surface);
        return Some(choice);
    }
    let reading = &head.reading;
    let price = 4_000 + 1_000 * units as i64;
    if let Some(learned) = decoder.learned() {
        if let Some(index) = result.candidates.iter().position(|c| {
            !c.corrected
                && !c.english
                && c.reading == *reading
                && learned.picked(reading, &c.surface)
        }) {
            return (index != 0).then(|| {
                let picks = learning::picks(decoder, result);
                candidate(&result.candidates[index], Some(&picks[index]))
            });
        }
        // A pick can leave the priced strip when the left context changes. It still takes
        // precedence over a display literal of the same reading.
        if (head.surface == *reading || head.cost > price)
            && let Some(entry) = learned.forms(reading).min_by_key(|e| e.cost)
        {
            let pick = Pick {
                gap: 0,
                words: entry.words.to_vec(),
                letters: false,
            };
            return Some(typed_display_candidate(
                &entry.surface,
                reading,
                &keys,
                entry.cost,
                &pick,
            ));
        }
    }
    if head.surface == *reading || head.cost <= price {
        return None;
    }
    if let Some(index) = result
        .candidates
        .iter()
        .position(|c| !c.corrected && c.reading == *reading && c.surface == *reading)
    {
        let picks = learning::picks(decoder, result);
        return Some(candidate(&result.candidates[index], Some(&picks[index])));
    }
    // An explicit pick of a new literal learns at the usual unknown-word cost, not its
    // display price. The latter is never used in either the decoder gate or a learning token.
    let gap = learning::text_gap(decoder, result).unwrap_or(0);
    let pick = learning::text_pick(decoder, reading, reading, gap);
    Some(typed_display_candidate(
        reading, reading, &keys, price, &pick,
    ))
}

fn drawn_out_surface(
    decoder: &Decoder,
    result: &DecodeResult,
    composed: &typo_ime::romaji::Composition,
) -> Option<String> {
    let head = result.top()?;
    let syllable = typo_ime::typed_first::drawn_out_syllable(composed)?;
    let reading = head.reading.as_str();
    if let Some(learned) = decoder.learned().and_then(|learned| {
        result
            .candidates
            .iter()
            .find(|c| {
                !c.corrected
                    && !c.english
                    && c.reading == reading
                    && learned.picked(reading, &c.surface)
            })
            .map(|c| c.surface.as_str())
            .or_else(|| {
                learned
                    .forms(reading)
                    .min_by_key(|e| e.cost)
                    .map(|e| e.surface.as_ref())
            })
    }) {
        return (learned != head.surface).then(|| learned.to_owned());
    }
    if head.surface.ends_with(&syllable) {
        return None;
    }
    let pick = Pick::of(head, 0, decoder);
    rewrite_drawn_out_words(&pick.words, &syllable)
}

// Mozc's number and counter classes in id.def. The number separator is 2045.
const NUMBER_IDS: &[u16] = &[
    2043, 2044, 2046, 2047, 2048, 2049, 2050, 2051, 2052, 2053, 2054, 2055,
];
const COUNTER_IDS: std::ops::RangeInclusive<u16> = 2011..=2018;

fn rewrite_drawn_out_words(words: &[learning::Word], syllable: &str) -> Option<String> {
    let mut start = words.len();
    let mut remaining = syllable.len();
    while remaining > 0 {
        start = start.checked_sub(1)?;
        let word = &words[start];
        let number = words[..start]
            .last()
            .filter(|number| NUMBER_IDS.contains(&number.rid) && COUNTER_IDS.contains(&word.lid));
        let width = word.reading.len() + number.map_or(0, |w| w.reading.len());
        if remaining == syllable.len()
            && width >= remaining
            && (number.is_some()
                || word.reading != syllable
                || !word
                    .surface
                    .chars()
                    .all(|c| matches!(c, 'ァ'..='ヶ' | 'ー')))
        {
            return None;
        }
        start -= usize::from(number.is_some());
        remaining = remaining.saturating_sub(width);
    }

    let prefix = words[..start].iter().map(|word| word.surface.as_str());
    let replacement = words[start..].iter().map(|word| word.reading.as_str());
    Some(prefix.chain(replacement).collect())
}

fn typed_display_candidate(
    surface: &str,
    reading: &str,
    keys: &str,
    cost: i64,
    pick: &Pick,
) -> Value {
    json!({
        "surface": surface, "reading": reading, "romaji": keys, "cost": cost,
        "channel": 0.0, "corrected": false, "english": false,
        "learn": serde_json::to_string(pick).expect("a pick serializes"),
        "last_word": last_word(pick),
    })
}

fn front_json(part: &FrontPart) -> Value {
    let mut value = json!({
        "surface": part.surface,
        "reading": part.reading,
        "corrected": part.corrected,
        "keys": part.keys,
        "picked": part.picked,
        "learn": serde_json::to_string(&part.pick).expect("a pick serializes"),
        "last_word": last_word(&part.pick),
    });
    if part.list_only {
        value["list_only"] = json!(true);
    }
    value
}

fn result_json(
    decoder: &Decoder,
    result: &DecodeResult,
    fronts: &[FrontPart],
    commit: Option<(&str, Option<&Candidate>, Option<&Pick>)>,
) -> Value {
    let picks = learning::picks(decoder, result);
    let mut value = json!({
        "preedit": result.preedit,
        "pending": result.pending,
        "baseline": result.baseline.as_ref().map(|c| candidate(c, None)),
        "candidates": result.candidates.iter().zip(&picks).map(|(c, p)| candidate(c, Some(p))).collect::<Vec<_>>(),
        "auto_apply": result.auto_apply,
        "text_gap": learning::text_gap(decoder, result),
        "front": fronts.iter().map(front_json).collect::<Vec<_>>(),
    });
    if let Some((text, first, pick)) = commit {
        value["commit"] = json!(text);
        if let (Some(first), Some(pick)) = (first, pick) {
            if !pick.has_explicit_latin() {
                value["commit_learn"] =
                    json!(serde_json::to_string(pick).expect("a pick serializes"));
            }
            value["commit_last_word"] = last_word_of(first, pick);
        }
    }
    value
}

fn decode(
    session: &Session,
    after: Option<(&str, &str)>,
    rest: bool,
    keys: &[Keystroke],
    final_: bool,
    commit: bool,
    limit: usize,
) -> Option<String> {
    let decoder = session.decoder();
    let left = after.map_or(Vec::new(), |(reading, surface)| {
        decoder.left_ids(reading, surface)
    });
    let paired_request = commit && !final_;
    #[cfg(any(test, target_os = "macos"))]
    let paired_request = paired_request && !session.independent_searches.load(Ordering::Relaxed);
    let (result, paired) = if paired_request {
        let (typed, committed) = decoder.decode_pair(&left, keys, limit).ok()?;
        (typed, Some(committed))
    } else {
        (decoder.decode_after(&left, keys, final_, limit).ok()?, None)
    };
    // A lone n at the end reads ん, as the built-in keyboard's space key converts kikan as
    // きかん, so the candidates are those of the keys read in full and nothing waits after them.
    // A key typed next can still make the n な or に, and the next decode reads it so.
    let waiting_n = !final_ && result.pending == "n";
    let committed = match (commit || waiting_n, final_) {
        (false, _) => None,
        (true, true) => Some(result.clone()),
        (true, false) => Some(match paired {
            Some(committed) => committed,
            None => decoder.decode_after(&left, keys, true, limit).ok()?,
        }),
    };
    let full_preview = committed
        .as_ref()
        .filter(|_| waiting_n)
        .and_then(|r| decoder.preview_full(r));
    let strip_full = full_preview
        .as_ref()
        .or(committed.as_ref().filter(|_| waiting_n));
    // Only the strip shows them; a commit has no use for them.
    let fronts = if final_ {
        Vec::new()
    } else {
        let mut cache = session.fronts();
        // Front parts are extra; a failure leaves the whole candidates to show.
        let mut parts = front::front_parts(&decoder, keys, &result, rest, |keys| {
            cache.decode(&decoder, &left, keys)
        })
        .unwrap_or_default();
        let displayed = strip_full.unwrap_or(&result);
        front::protect_words(&decoder, keys, displayed, &mut parts, |left, rest| {
            cache.decode(&decoder, left, rest)
        });
        parts
    };
    let committed_picks = committed
        .as_ref()
        .map_or(Vec::new(), |r| learning::picks(&decoder, r));
    let commit = committed.as_ref().filter(|_| commit).map(|r| {
        (
            r.commit_text(),
            r.candidates.first(),
            committed_picks.first(),
        )
    });
    let mut json = result_json(&decoder, &result, &fronts, commit);
    let final_result = if final_ {
        Some(&result)
    } else {
        committed.as_ref()
    };
    if let Some((whole, lead)) = final_result.and_then(|r| r.top().map(|lead| (r, lead))) {
        json["final_reading"] = json!({
            "reading": lead.reading,
            "tail_completion": lead.tail_completion,
            "rival_gap": whole.tail_rival_gap,
        });
    }
    if let Some(whole) = strip_full {
        let picks = full_preview.as_ref().map(|r| learning::picks(&decoder, r));
        json["strip_baseline"] = whole.baseline.as_ref().map_or(Value::Null, |c| {
            let mut value = candidate(c, None);
            value["pending"] = json!("");
            value
        });
        json["candidates"] = whole
            .candidates
            .iter()
            .zip(picks.as_ref().unwrap_or(&committed_picks))
            .map(|(c, p)| {
                let mut value = candidate(c, Some(p));
                value["pending"] = json!("");
                value
            })
            .collect();
    }
    if !final_ && !rest && !keys.iter().any(|k| k.key.is_ascii_uppercase()) {
        let mut gate = session
            .enter_gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // Symbols typed after the letters change nothing of what the letters offer: their
        // completion, as the letters still being typed offer it, with the symbols after it.
        let ended = literal::split_symbols(&result);
        let mut last = session.typed();
        let letters_typed = ended.as_ref().and_then(|(_, symbols)| {
            let letters = &keys[..keys.len() - symbols.len()];
            let typed = last.decode(&decoder, &left, letters, limit).ok()?;
            Some((letters, typed))
        });
        last.keep(&decoder, &left, keys, limit, &result);
        drop(last);
        let suggested = match (&letters_typed, &ended) {
            (Some((letters, typed)), Some((read, _))) => {
                complete::suggestion(&mut gate, &decoder, letters, typed, read.top())
            }
            _ => complete::suggestion(
                &mut gate,
                &decoder,
                keys,
                &result,
                committed.as_ref().and_then(DecodeResult::top),
            ),
        };
        if let Some((mut guess, mut extra)) = suggested {
            if let Some((_, symbols)) = &ended {
                for value in std::iter::once(&mut guess).chain(extra.as_mut()) {
                    with_symbols(value, symbols);
                }
            }
            json["completion"] = guess;
            if let Some(extra) = extra {
                json["extra_completion"] = extra;
            }
        }
    }
    let full_display = final_result.and_then(|r| hiragana_lead(&decoder, r, keys, true));
    if commit.is_some()
        && let Some(choice) = &full_display
    {
        json["commit"] = choice["surface"].clone();
        json["commit_learn"] = choice["learn"].clone();
        json["commit_last_word"] = choice["last_word"].clone();
    }
    let strip_display = if final_ {
        full_display
    } else if let Some(full) = strip_full {
        hiragana_lead(&decoder, full, keys, true)
    } else {
        hiragana_lead(&decoder, &result, keys, false)
    };
    if let Some(mut choice) = strip_display {
        if waiting_n {
            choice["pending"] = json!("");
        }
        let strip = json["candidates"]
            .as_array_mut()
            .expect("the strip is an array");
        strip.retain(|c| c["surface"] != choice["surface"]);
        strip.insert(0, choice);
    }
    Some(json.to_string())
}

/// A completion of the letters with the symbols typed after them, which it teaches nothing of:
/// its `learn` stays that of the letters, and the keys typed next convert after the last symbol.
fn with_symbols(value: &mut Value, symbols: &[Segment]) {
    for (field, part) in [("surface", 0), ("reading", 1), ("romaji", 2)] {
        if let Some(text) = value[field].as_str() {
            let added: String = symbols
                .iter()
                .map(|s| [&s.surface, &s.reading, &s.romaji][part].as_str())
                .collect();
            value[field] = json!(format!("{text}{added}"));
        }
    }
    if let Some(last) = symbols.last() {
        value["last_word"] = json!({"reading": last.reading, "surface": last.surface});
    }
}

/// # Safety
/// `taps` must point to `count` taps.
unsafe fn keystrokes(taps: *const TypoTap, count: usize) -> Option<Vec<Keystroke>> {
    let taps = if count == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(taps, count) }
    };
    taps.iter()
        .map(|t| {
            char::from_u32(t.key).map(|key| Keystroke {
                key,
                x: (!t.x.is_nan()).then_some(t.x),
                y: (!t.y.is_nan()).then_some(t.y),
            })
        })
        .collect()
}

/// # Safety
/// `decoder` must come from `typo_decoder_open`, and `taps` must point to `count` taps.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typo_decoder_decode(
    decoder: *const Session,
    taps: *const TypoTap,
    count: usize,
    final_: bool,
    commit: bool,
    limit: usize,
) -> *mut c_char {
    unsafe {
        typo_decoder_decode_after(
            decoder,
            ptr::null(),
            ptr::null(),
            false,
            taps,
            count,
            final_,
            commit,
            limit,
        )
    }
}

/// # Safety
/// As `typo_decoder_decode`; `reading` and `surface` must be NUL-terminated strings or null.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn typo_decoder_decode_after(
    decoder: *const Session,
    reading: *const c_char,
    surface: *const c_char,
    rest: bool,
    taps: *const TypoTap,
    count: usize,
    final_: bool,
    commit: bool,
    limit: usize,
) -> *mut c_char {
    let Some(session) = (unsafe { decoder.as_ref() }) else {
        return ptr::null_mut();
    };
    let after = unsafe { string(reading) }.zip(unsafe { string(surface) });
    let Some(keys) = (unsafe { keystrokes(taps, count) }) else {
        return ptr::null_mut();
    };
    guard(ptr::null_mut(), || {
        decode(session, after, rest, &keys, final_, commit, limit)
            .and_then(|json| CString::new(json).ok())
            .map_or(ptr::null_mut(), CString::into_raw)
    })
}

/// The candidates the open list adds after those of the same decode, each with what learning
/// takes. A pick of one is weighed against every candidate before it, as a pick from the strip is
/// against the strip, while the strip's own picks stay as the decode gave them.
fn more(
    decoder: &Decoder,
    after: Option<(&str, &str)>,
    keys: &[Keystroke],
    final_: bool,
    limit: usize,
    more: usize,
    kaomoji: Option<&Kaomoji>,
) -> Option<String> {
    let left = after.map_or(Vec::new(), |(reading, surface)| {
        decoder.left_ids(reading, surface)
    });
    let result = decoder.decode_after(&left, keys, final_, limit).ok()?;
    // With an n waiting, the strip is the keys read in full, so the list goes on from there and
    // a pick takes the n, as the strip's do.
    let mut candidates = match decoder.read_in_full(&left, keys, &result, limit) {
        Some(whole) => {
            let shown = whole.candidates.len();
            let mut added = listed(decoder, &left, whole, more, shown);
            for value in &mut added {
                value["pending"] = json!("");
            }
            added
        }
        None => {
            let shown = result.candidates.len();
            listed(decoder, &left, result, more, shown)
        }
    };
    if let Some(kaomoji) = kaomoji {
        let romaji: String = keys.iter().map(|key| key.key).collect();
        let reading = default_table().compose(&romaji, true).display();
        candidates.extend(kaomoji.forms(&reading).map(|(form, suffix)| {
            json!({
                "surface": format!("{form}{suffix}"),
                "reading": reading,
                "corrected": false,
                "english": false,
                "pending": "",
                "kaomoji": true,
            })
        }));
    }
    Some(json!({ "candidates": candidates }).to_string())
}

/// The strip of `result` and what the open list adds after it, from `from` on, each with what
/// teaches the decoder it.
fn listed(
    decoder: &Decoder,
    left: &[u16],
    result: DecodeResult,
    more: usize,
    from: usize,
) -> Vec<Value> {
    let added = decoder.more(left, &result, more);
    let all = DecodeResult {
        candidates: result.candidates.into_iter().chain(added).collect(),
        ..result
    };
    let picks = learning::picks(decoder, &all);
    all.candidates[from..]
        .iter()
        .zip(&picks[from..])
        .map(|(c, p)| candidate(c, Some(p)))
        .collect()
}

/// # Safety
/// As `typo_decoder_decode_after`.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn typo_decoder_more(
    decoder: *const Session,
    reading: *const c_char,
    surface: *const c_char,
    taps: *const TypoTap,
    count: usize,
    final_: bool,
    limit: usize,
    more_limit: usize,
) -> *mut c_char {
    let Some(session) = (unsafe { decoder.as_ref() }) else {
        return ptr::null_mut();
    };
    let after = unsafe { string(reading) }.zip(unsafe { string(surface) });
    let Some(keys) = (unsafe { keystrokes(taps, count) }) else {
        return ptr::null_mut();
    };
    guard(ptr::null_mut(), || {
        more(
            &session.decoder(),
            after,
            &keys,
            final_,
            limit,
            more_limit,
            session.kaomoji.get(),
        )
        .and_then(|json| CString::new(json).ok())
        .map_or(ptr::null_mut(), CString::into_raw)
    })
}

/// # Safety
/// `string` must come from `typo_decoder_decode` and not be used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn typo_string_free(string: *mut c_char) {
    if !string.is_null() {
        drop(unsafe { CString::from_raw(string) });
    }
}

/// A TypoMemory: the process's memory in bytes against the limit iOS ends an extension at.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TypoMemory {
    pub phys_footprint: u64,
    pub peak: u64,
    pub limit_remaining: u64,
}

/// All 0 where the platform gives none.
#[unsafe(no_mangle)]
pub extern "C" fn typo_memory() -> TypoMemory {
    guard(TypoMemory::default(), || {
        typo_ime::memory::footprint().map_or(TypoMemory::default(), |f| TypoMemory {
            phys_footprint: f.phys_footprint,
            peak: f.peak,
            limit_remaining: f.limit_remaining,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open() -> *mut Session {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/lexicon/mozc.tlex");
        let path = CString::new(path.to_str().unwrap()).unwrap();
        let session = unsafe { typo_decoder_open(path.as_ptr()) };
        assert!(!session.is_null(), "run `just lexicon`");
        session
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn memory_reports_the_footprint_and_its_peak() {
        let memory = typo_memory();
        assert!(memory.phys_footprint > 0);
        assert!(memory.peak >= memory.phys_footprint);
    }

    fn taps(keys: &str) -> Vec<TypoTap> {
        keys.chars()
            .map(|c| TypoTap {
                key: c as u32,
                x: f64::NAN,
                y: f64::NAN,
            })
            .collect()
    }

    fn decode(session: *const Session, keys: &str) -> Value {
        let taps = taps(keys);
        let json =
            unsafe { typo_decoder_decode(session, taps.as_ptr(), taps.len(), false, true, 8) };
        assert!(!json.is_null());
        let value =
            serde_json::from_str(unsafe { CStr::from_ptr(json) }.to_str().unwrap()).unwrap();
        unsafe { typo_string_free(json) };
        value
    }

    #[test]
    fn cross_unit_step_is_independent_and_does_not_complete_the_tail() {
        let session = open();
        assert!(unsafe { typo_decoder_set_typed_first(session, 15) });
        let without = decode(session, "kraa");
        assert_ne!(without["commit"], "から");
        assert!(unsafe { typo_decoder_set_typed_first(session, 31) });
        let with = decode(session, "kraa");
        assert_eq!(with["candidates"][0]["surface"], "から");
        assert_eq!(with["commit"], "から");
        assert_eq!(with["final_reading"]["tail_completion"], false);
        assert!(unsafe { typo_decoder_set_typed_first(session, 15) });
        assert_eq!(decode(session, "kraa"), without);
        unsafe { typo_decoder_free(session) }
    }

    #[test]
    fn cross_unit_transposition_does_not_change_enter_using_a_final_n() {
        let session = open();
        for keys in ["mataashitne", "kiwptsuketeakettne"] {
            for after in [None, Some(("の", "の"))] {
                let taps = typo_ime::keystrokes(keys);
                let enter = |steps| {
                    assert!(unsafe { typo_decoder_set_typed_first(session, steps) });
                    let output =
                        super::decode(unsafe { &*session }, after, false, &taps, false, true, 8)
                            .unwrap();
                    serde_json::from_str::<Value>(&output).unwrap()["commit"].clone()
                };
                assert_eq!(enter(15), enter(31), "{keys} {after:?}");
            }
        }
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn a_swap_using_mid_typing_units_can_still_correct_enter() {
        // The fitted dev sample s074-t3 still has a correction without the final-only n.
        let keys = "znannendatatne";
        let points = [
            (1.832, 4.578),
            (7.210, 4.270),
            (0.647, 3.332),
            (7.381, 4.070),
            (7.481, 4.473),
            (2.743, 2.104),
            (7.241, 4.960),
            (2.761, 3.267),
            (0.549, 3.533),
            (4.516, 2.035),
            (0.114, 3.515),
            (4.229, 1.814),
            (7.162, 4.832),
            (2.510, 1.963),
        ];
        let taps: Vec<_> = keys
            .chars()
            .zip(points)
            .map(|(key, (x, y))| Keystroke::at(key, x, y))
            .collect();
        let session = open();
        assert!(unsafe { typo_decoder_set_typed_first(session, 31) });
        let output =
            super::decode(unsafe { &*session }, None, false, &taps, false, true, 8).unwrap();
        let shown: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(shown["candidates"][0]["surface"], "残念だったね");
        assert_eq!(shown["commit"], shown["candidates"][0]["surface"]);
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn a_cross_unit_correction_cannot_change_the_kana_of_a_drawn_out_syllable() {
        let session = open();
        for (keys, reading, surface) in [
            ("tiayuu", "きょう", "今日"),
            ("tiayuu", "を", "を"),
            ("rujii", "", ""),
            ("rujii", "の", "の"),
            ("rujii", "いえ", "家"),
            ("rashuu", "を", "を"),
        ] {
            let keys = typo_ime::keystrokes(keys);
            let data = unsafe { &*session };
            let context = (!reading.is_empty()).then_some((reading, surface));
            let reply = |steps| {
                assert!(unsafe { typo_decoder_set_typed_first(session, steps) });
                let output = super::decode(data, context, false, &keys, false, true, 8).unwrap();
                serde_json::from_str::<Value>(&output).unwrap()
            };
            let unprotected = reply(29);
            let protected = reply(31);
            let shown = &protected["candidates"][0];
            let final_ = &protected["final_reading"]["reading"];
            let raw: String = keys.iter().map(|tap| tap.key).collect();
            match raw.as_str() {
                "tiayuu" => {
                    assert_eq!(unprotected["commit"], "耐久");
                    assert_eq!(shown["reading"], "ちあゆう");
                    assert_eq!(final_, "ちあゆう");
                }
                "rujii" => {
                    assert_eq!(shown["reading"], "るじい");
                    assert_eq!(final_, "るじい");
                    let expected = if context.is_none() {
                        "る爺"
                    } else {
                        "るじい"
                    };
                    assert_eq!(shown["surface"], expected);
                    assert_eq!(protected["commit"], expected);
                }
                _ => {
                    assert_eq!(shown["surface"], "来週");
                    assert_eq!(protected["commit"], "来週");
                }
            }
        }
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn live_preview_never_leads_with_a_kana_extension() {
        let session = open();
        assert!(unsafe { typo_decoder_set_typed_first(session, 1) });
        for start in [
            "ohayou",
            "taiouarigatou",
            "akemashiteomedetou",
            "itsumoarigatou",
        ] {
            let words = format!("{start}gozaimasu");
            for end in 3..=words.len() {
                let keys = &words[..end];
                let shown = decode(session, keys);
                let lead = &shown["candidates"][0];
                let preedit = shown["preedit"].as_str().unwrap();
                let pending = shown["pending"].as_str().unwrap();
                let typed = if pending == "n" {
                    typo_ime::romaji::default_table()
                        .compose(keys, true)
                        .display()
                } else {
                    preedit.strip_suffix(pending).unwrap().to_owned()
                };
                let extension = lead["reading"]
                    .as_str()
                    .and_then(|r| r.strip_prefix(&typed));
                assert!(
                    lead["corrected"] != true
                        || !extension.is_some_and(
                            |s| !s.is_empty() && s.chars().all(typo_ime::romaji::is_kana_char)
                        ),
                    "{keys}: {lead}"
                );
            }
        }
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn pending_keys_are_part_of_the_observed_completion_boundary() {
        let session = open();
        let mut controls = 0;
        for ending in ["k", "t", "y", "s"] {
            let keys = format!("denwaniderarena{ending}");
            assert!(unsafe { typo_decoder_set_typed_first(session, 0) });
            let before = decode(session, &keys);
            let lead = &before["candidates"][0];
            let observed = before["preedit"]
                .as_str()
                .unwrap()
                .strip_suffix(ending)
                .unwrap();
            if before["pending"] != ending
                || lead["corrected"] != true
                || lead["reading"].as_str().unwrap().starts_with(observed)
            {
                continue;
            }
            controls += 1;
            assert!(unsafe { typo_decoder_set_typed_first(session, 1) });
            assert_eq!(
                decode(session, &keys)["candidates"][0]["reading"],
                lead["reading"],
                "{keys}"
            );
        }
        assert!(controls > 0);
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn live_protects_only_a_drawn_out_ending_the_correction_would_edit() {
        let session = open();
        let baseline = unsafe { &*session }.decoder();
        assert!(unsafe { typo_decoder_set_typed_first(session, 2) });
        let protected = unsafe { &*session }.decoder();
        let mut blocked = 0;
        for prefix in ["", "ima", "kyou", "doko"] {
            for ending in ["kaa", "kaaa", "taa", "nee", "kara", "made", "desu"] {
                let keys = format!("{prefix}{ending}");
                for word in [
                    None,
                    Some(("きょう", "今日")),
                    Some(("は", "は")),
                    Some(("いえ", "家")),
                ] {
                    let left = word.map_or(vec![], |(reading, surface)| {
                        baseline.left_ids(reading, surface)
                    });
                    for offset in [0.0, -0.35, 0.35] {
                        let mut taps = typo_ime::keystrokes(&keys);
                        if offset != 0.0 {
                            let last = taps.last_mut().unwrap();
                            let key = typo_ime::keyboard::iphone_romaji()
                                .keys
                                .iter()
                                .find(|key| key.id == last.key.to_string())
                                .unwrap();
                            last.x = Some(key.cap.x + key.cap.w / 2.0 + offset);
                            last.y = Some(key.cap.y + key.cap.h / 2.0);
                        }
                        for final_ in [false, true] {
                            let before = baseline.decode_after(&left, &taps, final_, 8).unwrap();
                            let after = protected.decode_after(&left, &taps, final_, 8).unwrap();
                            let old = before.top().unwrap();
                            let repeated = ending.ends_with("aa") || ending.ends_with("ee");
                            let suffix = typo_ime::romaji::default_table()
                                .compose(ending, true)
                                .display();
                            if !repeated || !old.corrected || old.reading.ends_with(&suffix) {
                                assert_eq!(
                                    after.top(),
                                    before.top(),
                                    "{keys} {word:?} {offset} {final_}"
                                );
                            } else {
                                blocked += 1;
                                assert_eq!(
                                    after.top(),
                                    before.baseline.as_ref(),
                                    "{keys} {word:?} {offset} {final_}"
                                );
                                assert!(after.candidates.iter().any(|c| c.surface == old.surface));
                                assert!(
                                    after
                                        .candidates
                                        .iter()
                                        .filter(|c| c.corrected)
                                        .map(|c| c.cost)
                                        .is_sorted()
                                );
                            }
                        }
                    }
                }
            }
        }
        assert!(blocked > 0);
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn live_trailing_symbols_preserve_the_leading_reading_and_surface() {
        let session = open();
        assert!(unsafe { typo_decoder_set_typed_first(session, 7) });
        let decoder = unsafe { &*session }.decoder();
        let words = "kaa naa maa saa yaa waa haa nee ee uu oo kyaa jaa daa gaa taa raa \
                     kaaa naaa yaaa eee uwaa iyaa sokaa sokkaa soukaa nanikaa yattaa yadaa \
                     majikaa iina iinaa dayonee sounee soudanee desuyonee nemuii samuii atsuii \
                     sugoii yabaa uun uuun hee hoo fuun maane kanaa dakaraa demosaa ashitakaa \
                     kyoukaa imakaa dokokaa darekaa itsukaa nandakaa";
        let layout: Value =
            serde_json::from_str(include_str!("../../../ios/Keyboard/layout.json")).unwrap();
        let mut marks: Vec<char> = ["ja-numbers", "ja-symbols"]
            .into_iter()
            .flat_map(|layer| layout["layers"][layer].as_array().unwrap())
            .filter(|key| key["kind"] == "char")
            .filter_map(|key| {
                let mut id = key["id"].as_str()?.chars();
                let mark = id.next()?;
                (id.next().is_none() && !literal::is_digit(mark)).then_some(mark)
            })
            .chain(['！', '？'])
            .collect();
        marks
            .iter_mut()
            .filter(|mark| **mark == '-')
            .for_each(|mark| *mark = literal::HYPHEN);
        marks.sort_unstable();
        marks.dedup();
        for left in [
            None,
            Some(("きょう", "今日")),
            Some(("は", "は")),
            Some(("いえ", "家")),
        ] {
            let context = left.map_or_else(Vec::new, |(r, s)| decoder.left_ids(r, s));
            for keys in words.split_whitespace() {
                let taps = typo_ime::keystrokes(keys);
                let final_ = decoder.decode_after(&context, &taps, true, 8).unwrap();
                let lead = final_.top().unwrap();
                let display = hiragana_lead(&decoder, &final_, &taps, true);
                let surface = display
                    .as_ref()
                    .map_or(lead.surface.as_str(), |c| c["surface"].as_str().unwrap());
                for &mark in &marks {
                    let marked = decode_after(session, left, &format!("{keys}{mark}"));
                    let suffix = literal::text(mark);
                    let expected = format!("{surface}{suffix}");
                    assert_eq!(
                        marked["candidates"][0]["reading"],
                        format!("{}{suffix}", lead.reading),
                        "{keys}{mark} {left:?}"
                    );
                    assert_eq!(
                        marked["candidates"][0]["corrected"], lead.corrected,
                        "{keys}{mark} {left:?}"
                    );
                    assert_eq!(
                        marked["candidates"][0]["surface"], expected,
                        "{keys}{mark} {left:?}"
                    );
                    assert_eq!(marked["commit"], expected, "{keys}{mark} {left:?}");
                }
            }
        }
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn middle_slips_still_lead_before_a_drawn_out_ending() {
        let session = open();
        let base = unsafe { &*session }.decoder();
        assert!(unsafe { typo_decoder_set_typed_first(session, 2) });
        let protected = unsafe { &*session }.decoder();
        let mut checked = 0;
        for prefix in ["", "kyouha", "asaha", "ashitaha", "kokoha"] {
            for slip in ["samyi", "samii", "samuu", "atsyi", "atum", "umaii"] {
                for ending in ["na", "ne", "yo"] {
                    let vowel = ending.chars().last().unwrap();
                    let plain = format!("{prefix}{slip}{ending}");
                    let elongated = format!("{plain}{vowel}");
                    for final_ in [false, true] {
                        let decode = |d: &Decoder, keys: &str| {
                            d.decode(&typo_ime::keystrokes(keys), final_, 12).unwrap()
                        };
                        let before = decode(&base, &plain);
                        let lead = before.top().unwrap();
                        if !lead.corrected || !lead.romaji.ends_with(ending) {
                            continue;
                        }
                        let extended = decode(&base, &elongated);
                        let lead_extended = extended.top().unwrap();
                        if !lead_extended.corrected
                            || lead_extended.romaji != format!("{}{vowel}", lead.romaji)
                        {
                            continue;
                        }
                        checked += 1;
                        assert_eq!(
                            decode(&protected, &elongated).top(),
                            Some(lead_extended),
                            "{elongated} final={final_}"
                        );
                    }
                }
            }
        }
        assert!(checked > 0);
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn an_omission_before_the_drawn_out_syllable_can_keep_its_reading() {
        let session = open();
        for final_ in [false, true] {
            let after = |steps| {
                assert!(unsafe { typo_decoder_set_typed_first(session, steps) });
                let decoder = unsafe { &*session }.decoder();
                decoder
                    .decode_after(
                        &decoder.left_ids("を", "を"),
                        &typo_ime::keystrokes("rashuu"),
                        final_,
                        8,
                    )
                    .unwrap()
            };
            let unprotected = after(1);
            let protected = after(3);
            assert_eq!(protected.top(), unprotected.top());
            let head = protected.top().unwrap();
            assert_eq!(head.surface, "来週");
            assert!(head.corrected && head.reading.ends_with("しゅう"));
        }
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn live_hiragana_leaves_clean_five_and_six_unit_sentences_alone() {
        let session = open();
        // At six units a flat literal price would replace these dev sentences.
        for keys in [
            "onakasuita",
            "mounechatta",
            "shashinmitayo",
            "syasinnmitayo",
        ] {
            let units = typo_ime::romaji::default_table()
                .compose(keys, true)
                .chunks
                .len();
            assert!((5..=6).contains(&units), "{keys}");
            for word in [None, Some(("きょう", "今日"))] {
                assert!(unsafe { typo_decoder_set_typed_first(session, 3) });
                let ranked = decode_after(session, word, keys);
                assert!(unsafe { typo_decoder_set_typed_first(session, 7) });
                let shown = decode_after(session, word, keys);
                assert_eq!(
                    shown["candidates"][0], ranked["candidates"][0],
                    "{keys} {word:?}"
                );
                assert_eq!(shown["commit"], ranked["commit"], "{keys} {word:?}");
            }
        }
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn rebuilt_hiragana_shows_kaa_without_changing_the_heads_metadata() {
        let session = open();
        for context in [
            None,
            Some(("きょう", "今日")),
            Some(("は", "は")),
            Some(("いえ", "家")),
        ] {
            for (keys, expected) in [
                ("kaa", "かあ"),
                ("kaa。", "かあ。"),
                ("soukaa！", "そうかあ！"),
            ] {
                assert!(unsafe { typo_decoder_set_typed_first(session, 3) });
                let plain = decode_after(session, context, keys);
                assert!(unsafe { typo_decoder_set_typed_first(session, 11) });
                let rebuilt = decode_after(session, context, keys);
                assert_eq!(rebuilt["commit"], expected, "{keys} {context:?}");
                assert_eq!(
                    rebuilt["candidates"][0]["surface"], expected,
                    "{keys} {context:?}"
                );
                let mut head = plain["candidates"][0].clone();
                head["surface"] = json!(expected);
                assert_eq!(rebuilt["candidates"][0], head);
                for metadata in [
                    "commit_learn",
                    "commit_last_word",
                    "final_reading",
                    "text_gap",
                    "auto_apply",
                    "baseline",
                ] {
                    assert_eq!(
                        rebuilt[metadata], plain[metadata],
                        "{keys} {context:?} {metadata}"
                    );
                }
            }
        }
        unsafe { typo_decoder_free(session) };
    }

    fn rebuilt_keeps_off_head(inputs: &[&str]) {
        let session = open();
        for context in [None, Some(("きょう", "今日")), Some(("いえ", "家"))] {
            for keys in inputs {
                assert!(unsafe { typo_decoder_set_typed_first(session, 3) });
                let off = decode_after(session, context, keys);
                assert!(unsafe { typo_decoder_set_typed_first(session, 15) });
                let rebuilt = decode_after(session, context, keys);
                assert_eq!(off, rebuilt, "{keys} {context:?}");
            }
        }
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn rebuilt_hiragana_keeps_long_or_corrected_readings() {
        rebuilt_keeps_off_head(&[
            "honntoukaa",
            "ashitakaa",
            "kyouhasamyinaa",
            "kraa",
            "Amazon",
        ]);
    }

    #[test]
    fn rebuilt_hiragana_requires_a_drawn_out_syllable() {
        rebuilt_keeps_off_head(&["osokuna", "kasawo", "kasa", "netsu", "ocha"]);
    }

    #[test]
    fn rebuilt_hiragana_keeps_a_syllable_already_spelled_in_hiragana() {
        rebuilt_keeps_off_head(&["imakaa", "darekaa", "samuii", "nemuii"]);
    }

    #[test]
    fn rebuilt_hiragana_preserves_kanji_dictionary_heads() {
        rebuilt_keeps_off_head(&["hannkyuu", "bokujuu", "gyuu", "nee"]);
    }

    #[test]
    fn rebuilt_hiragana_preserves_katakana_words_longer_than_the_final_syllable() {
        rebuilt_keeps_off_head(&["baree", "karee"]);
    }

    #[test]
    fn rebuilt_hiragana_rewrites_a_syllable_split_across_words() {
        let session = open();
        assert!(unsafe { typo_decoder_set_typed_first(session, 3) });
        let bare = decode(session, "soukaa");
        let head = &bare["candidates"][0];
        let pick: Pick = serde_json::from_str(head["learn"].as_str().unwrap()).unwrap();
        assert_ne!(head["surface"], "そうかあ");
        assert!(pick.words.len() >= 2);
        assert!(!pick.words.last().unwrap().reading.ends_with("かあ"));
        assert!(unsafe { typo_decoder_set_typed_first(session, 15) });
        let revised = decode(session, "soukaa");
        assert_eq!(revised["candidates"][0]["surface"], "そうかあ");
        assert_eq!(revised["commit"], "そうかあ");
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn rebuilt_hiragana_preserves_a_number_with_its_counter() {
        let session = open();
        for context in [
            None,
            Some(("きょう", "今日")),
            Some(("は", "は")),
            Some(("を", "を")),
            Some(("いえ", "家")),
            Some(("の", "の")),
        ] {
            for mark in ["", "。", "!"] {
                let keys = format!("ichii{mark}");
                assert!(unsafe { typo_decoder_set_typed_first(session, 3) });
                let bare = decode_after(session, context, &keys);
                let pick: Pick =
                    serde_json::from_str(bare["commit_learn"].as_str().unwrap()).unwrap();
                assert_eq!(
                    (pick.words[0].surface.as_str(), pick.words[0].rid),
                    ("1", 2044)
                );
                assert_eq!(
                    (pick.words[1].surface.as_str(), pick.words[1].lid),
                    ("位", 2011)
                );
                assert!(unsafe { typo_decoder_set_typed_first(session, 15) });
                let shown = decode_after(session, context, &keys);
                assert_eq!(
                    shown["candidates"][0], bare["candidates"][0],
                    "{keys} {context:?}"
                );
                assert_eq!(shown["commit"], bare["commit"], "{keys} {context:?}");
            }
        }
        unsafe { typo_decoder_free(session) };
    }

    fn check_counter_boundary(keys: &str, original: &str, expected: &str) {
        let session = open();
        let mut covered = 0;
        for context in [
            None,
            Some(("きょう", "今日")),
            Some(("は", "は")),
            Some(("を", "を")),
            Some(("いえ", "家")),
            Some(("の", "の")),
        ] {
            for mark in ["", "。", "!"] {
                let marked = format!("{keys}{mark}");
                assert!(unsafe { typo_decoder_set_typed_first(session, 3) });
                let bare = decode_after(session, context, &marked);
                if bare["candidates"][0]["surface"] != format!("{original}{mark}") {
                    continue;
                }
                covered += 1;
                assert!(unsafe { typo_decoder_set_typed_first(session, 15) });
                let shown = decode_after(session, context, &marked);
                let expected = format!("{expected}{mark}");
                assert_eq!(
                    shown["candidates"][0]["surface"], expected,
                    "{marked}, {context:?}"
                );
                assert_eq!(shown["commit"], expected, "{marked}, {context:?}");
            }
        }
        assert!(
            covered > 0,
            "dictionary no longer offers {original} for {keys}"
        );
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn rebuilt_hiragana_does_not_join_a_name_and_counter() {
        check_counter_boundary("dobacii", "土橋位", "どばしい");
    }

    #[test]
    fn rebuilt_hiragana_includes_the_whole_group_when_s_touches_a_counter() {
        check_counter_boundary("godooo", "5度おお", "ごどおお");
    }

    #[test]
    fn rebuilt_hiragana_does_not_join_a_number_and_an_ordinary_suffix() {
        check_counter_boundary("byacuu", "百雨", "びゃくう");
    }

    #[test]
    fn rebuilt_hiragana_keeps_an_ordinal_before_the_whole_number_counter_group() {
        check_counter_boundary("dainii", "第2位", "第2位");
    }

    #[test]
    fn rebuilt_hiragana_preserves_words_before_the_final_syllable() {
        let session = open();
        assert!(unsafe { typo_decoder_set_typed_first(session, 15) });
        for (keys, surface) in [("amekaa", "雨かあ"), ("imadee", "今でえ")] {
            let shown = decode(session, keys);
            assert_eq!(shown["candidates"][0]["surface"], surface, "{keys}");
            assert_eq!(shown["commit"], surface, "{keys}");
        }
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn rebuilt_hiragana_protects_a_long_syllable_inside_a_non_katakana_word() {
        rebuilt_keeps_off_head(&["ikkyuu", "gokinyuu", "nichuu"]);
    }

    #[test]
    fn rebuilt_hiragana_requires_entirely_katakana() {
        let word = learning::Word {
            surface: "ちゃー".to_owned(),
            reading: "ちゃあ".to_owned(),
            lid: 1851,
            rid: 1851,
            cost: 0,
        };
        assert_eq!(rewrite_drawn_out_words(&[word], "ちゃあ"), None);
    }

    #[test]
    fn rebuilt_hiragana_uses_the_words_inside_a_learned_segment() {
        let session = open();
        let answer = decode_after(session, Some(("いえ", "家")), "kaa");
        let candidate = answer["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["surface"] == "家あ")
            .unwrap();
        let token = candidate["learn"].as_str().unwrap();
        let pick: Pick = serde_json::from_str(token).unwrap();
        assert_eq!(pick.words.len(), 2);
        let token = CString::new(token).unwrap();
        assert!(unsafe { typo_decoder_learn(session, token.as_ptr(), true) });
        let decoder = unsafe { &*session }.decoder();
        let keys = typo_ime::keystrokes("amekaa");
        let mut result = decoder.decode(&keys, true, 8).unwrap();
        let rain = &mut result.candidates[0];
        let lid = pick.words[0].lid;
        let rid = pick.words[1].rid;
        assert!(
            decoder
                .learned()
                .unwrap()
                .entry("かあ", "家あ", lid, rid)
                .is_some()
        );
        use typo_ime::Segment;
        rain.surface = "雨家あ".into();
        rain.reading = "あめかあ".into();
        rain.segments = vec![
            Segment {
                surface: "雨".into(),
                reading: "あめ".into(),
                romaji: "ame".into(),
                observed: "ame".into(),
                edited: false,
                lid: 1851,
                rid: 1851,
            },
            Segment {
                surface: "家あ".into(),
                reading: "かあ".into(),
                romaji: "kaa".into(),
                observed: "kaa".into(),
                edited: false,
                lid,
                rid,
            },
        ];
        let composed = typo_ime::romaji::default_table().compose("amekaa", true);
        assert_eq!(
            drawn_out_surface(&decoder, &result, &composed).as_deref(),
            Some("雨かあ")
        );
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn drawn_out_word_classes_match_mozc_id_def() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/mozc/id.def");
        let ids = std::fs::read_to_string(path).unwrap();
        let select = |prefix: &str| -> Vec<u16> {
            ids.lines()
                .filter_map(|line| {
                    let (id, class) = line.split_once(' ')?;
                    (class.starts_with(prefix) && !class.starts_with("名詞,数,区切り文字"))
                        .then(|| id.parse().unwrap())
                })
                .collect()
        };
        assert_eq!(select("名詞,数,"), NUMBER_IDS);
        assert_eq!(select("名詞,接尾,助数詞,"), COUNTER_IDS.collect::<Vec<_>>());
    }

    #[test]
    fn rebuilt_hiragana_defers_to_a_learned_spelling() {
        let session = open();
        assert!(unsafe { typo_decoder_set_typed_first(session, 15) });
        let after_house = decode_after(session, Some(("いえ", "家")), "kaa");
        let pick = after_house["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["surface"] == "家あ")
            .unwrap();
        let token = CString::new(pick["learn"].as_str().unwrap()).unwrap();
        assert!(unsafe { typo_decoder_learn(session, token.as_ptr(), true) });
        for (keys, expected) in [("kaa", "家あ"), ("kaa。", "家あ。")] {
            let answer = decode(session, keys);
            assert_eq!(answer["candidates"][0]["surface"], expected);
            assert_eq!(answer["commit"], expected);
        }
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn live_hiragana_changes_only_the_surface_and_respects_a_pick() {
        let session = open();
        for initial in ["", "i", "nen", "yo", "ashi"] {
            for end in ["kaa", "kraa", "kaar", "nee", "ii", "yattaa", "sokaa"] {
                let keys = format!("{initial}{end}");
                assert!(unsafe { typo_decoder_set_typed_first(session, 3) });
                let before = decode(session, &keys);
                assert!(unsafe { typo_decoder_set_typed_first(session, 7) });
                let after = decode(session, &keys);
                for key in ["reading", "corrected"] {
                    assert_eq!(
                        after["candidates"][0][key], before["candidates"][0][key],
                        "{keys}"
                    );
                }
                assert_eq!(after["final_reading"], before["final_reading"], "{keys}");
                if before["candidates"][0]["corrected"] == true {
                    assert_eq!(
                        after["candidates"][0]["surface"], before["candidates"][0]["surface"],
                        "{keys}"
                    );
                }
            }
        }
        let view = decode(session, "kaa");
        assert_eq!(view["candidates"][0]["surface"], "かあ");
        assert_eq!(view["commit"], "かあ");
        let invalid = decode(session, "kraa");
        assert!(unsafe { typo_decoder_set_typed_first(session, 0) });
        assert_eq!(invalid["commit"], decode(session, "kraa")["commit"]);
        assert!(unsafe { typo_decoder_set_typed_first(session, 7) });
        assert_eq!(decode(session, "kaar")["commit"], "から");

        let choices = decode_after(session, Some(("いえ", "家")), "kaa");
        let pick = choices["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["surface"] == "家あ")
            .expect("家あ is offered after 家");
        let token = CString::new(pick["learn"].as_str().unwrap()).unwrap();
        assert!(unsafe { typo_decoder_learn(session, token.as_ptr(), true) });
        let learned = decode(session, "kaa");
        assert_eq!(learned["candidates"][0]["surface"], "家あ");
        assert_eq!(learned["commit"], "家あ");
        for mark in ['。', '.', '!'] {
            let marked = decode(session, &format!("kaa{mark}"));
            assert_eq!(marked["candidates"][0]["surface"], format!("家あ{mark}"));
            assert_eq!(marked["commit"], format!("家あ{mark}"));
            assert_eq!(marked["commit_learn"], learned["commit_learn"]);
            assert_eq!(
                marked["commit_last_word"],
                json!({"reading": mark, "surface": mark})
            );
        }
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn final_reply_marks_tail_completions_and_prices_different_readings() {
        let session = open();
        let decoder = unsafe { &*session };
        for (keys, completes) in [
            ("j", true),
            ("ohay", true),
            ("shimas", true),
            ("yoroshikuonegaishimas", true),
            ("kaar", false),
            ("desj", false),
            ("amegaf", false),
        ] {
            let shown = decode(session, keys);
            let metadata = &shown["final_reading"];
            assert_eq!(metadata["tail_completion"], completes, "{keys}: {metadata}");
            let full = decoder
                .decoder()
                .decode(&typo_ime::keystrokes(keys), true, 400)
                .unwrap();
            let lead = full.top().unwrap();
            assert_eq!(metadata["reading"], lead.reading, "{keys}");
            if completes {
                let rival = full
                    .candidates
                    .iter()
                    .chain(&full.baseline)
                    .filter(|c| c.reading != lead.reading)
                    .map(|c| c.cost)
                    .min()
                    .unwrap();
                assert_eq!(metadata["rival_gap"], rival - lead.cost, "{keys}");
            }
        }
        unsafe { typo_decoder_free(session) };
    }

    fn decode_after(session: *const Session, word: Option<(&str, &str)>, keys: &str) -> Value {
        decode_rest(session, word, false, keys)
    }

    /// With `rest`, the keys are what is left of a composition a front part was committed from.
    fn decode_rest(
        session: *const Session,
        word: Option<(&str, &str)>,
        rest: bool,
        keys: &str,
    ) -> Value {
        let taps = taps(keys);
        let word = word.map(|(r, s)| (CString::new(r).unwrap(), CString::new(s).unwrap()));
        let (reading, surface) = word.as_ref().map_or((ptr::null(), ptr::null()), |(r, s)| {
            (r.as_ptr(), s.as_ptr())
        });
        let json = unsafe {
            typo_decoder_decode_after(
                session,
                reading,
                surface,
                rest,
                taps.as_ptr(),
                taps.len(),
                false,
                true,
                8,
            )
        };
        assert!(!json.is_null());
        let value =
            serde_json::from_str(unsafe { CStr::from_ptr(json) }.to_str().unwrap()).unwrap();
        unsafe { typo_string_free(json) };
        value
    }

    fn first(value: &Value) -> &str {
        value["candidates"][0]["surface"].as_str().unwrap()
    }

    #[test]
    fn generated_explicit_latin_runs_keep_case_in_every_candidate() {
        let session = open();
        for capital in 'A'..='Z' {
            for tail in ["", "us", "ka", "i-Fi", "i‐Fi"] {
                let run = format!("{capital}{tail}");
                let exact = run.replace('‐', "-");
                for (left, right) in [("", ""), ("ne", "、ne")] {
                    let keys = format!("{left}{run}{right}");
                    let shown = decode(session, &keys);
                    assert!(shown["commit"].as_str().unwrap().contains(&exact), "{keys}");
                    assert!(shown["commit_learn"].is_null(), "{keys}");
                    assert!(shown["front"].as_array().unwrap().is_empty(), "{keys}");
                    assert!(shown["completion"].is_null(), "{keys}");
                    for c in shown["candidates"].as_array().unwrap() {
                        assert!(c["surface"].as_str().unwrap().contains(&exact), "{keys}");
                        assert!(c["learn"].is_null(), "{keys}");
                    }
                    for c in more(session, &keys)["candidates"].as_array().unwrap() {
                        assert!(c["surface"].as_str().unwrap().contains(&exact), "{keys}");
                    }
                    if left.is_empty() {
                        assert_eq!(first(&shown), exact, "{keys}");
                        assert_eq!(shown["commit"], exact, "{keys}");
                    } else {
                        assert_eq!(shown["preedit"], format!("ね{exact}、ね"), "{keys}");
                    }
                }
            }
        }
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn varied_explicit_latin_runs_survive_every_decoder_reply() {
        fn run(seed: &mut u64, len: usize, caps_lock: bool) -> String {
            (0..len)
                .map(|i| {
                    *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    let draw = (*seed >> 32) as u32;
                    match (i, draw % 8) {
                        (0, _) => char::from(b'A' + (draw % 26) as u8),
                        (_, 0) => '-',
                        (_, 1) => '‐',
                        _ => char::from(if caps_lock { b'A' } else { b'a' } + (draw % 26) as u8),
                    }
                })
                .collect()
        }

        let session = open();
        let open_session = unsafe { &*session };
        let mut seed = 47;
        let mut listed = [0; 2];
        for len in 1..=35 {
            for (case, prefix) in ["", "k", "n", "tt", "kanji"].into_iter().enumerate() {
                let mut keys = prefix.to_owned();
                let mut runs = vec![run(&mut seed, len, (len + case) % 2 == 0)];
                keys.push_str(&runs[0]);
                if (len + case) % 3 == 0 {
                    let second = run(&mut seed, 1 + ((len + case) * 17) % 35, case % 2 == 0);
                    keys.push_str("。ne");
                    keys.push_str(&second);
                    runs.push(second);
                }
                keys.push_str(["", "、", "2", "、kanji"][(len + case) % 4]);
                let taps = typo_ime::keystrokes(&keys);
                let expected: Vec<_> = runs.iter().map(|run| run.replace('‐', "-")).collect();
                let check_runs = |mut text: &str| {
                    for run in &expected {
                        let (_, rest) = text
                            .split_once(run)
                            .unwrap_or_else(|| panic!("{keys}: missing {run:?} from {text:?}"));
                        assert!(
                            !rest.starts_with(|c: char| c.is_ascii_alphabetic() || c == '-'),
                            "{keys}: {run:?} was extended in {text:?}"
                        );
                        text = rest;
                    }
                };
                let check_candidate = |candidate: &Value| {
                    check_runs(candidate["surface"].as_str().unwrap());
                    assert!(candidate["learn"].is_null(), "{keys}: {candidate}");
                };
                for final_ in [false, true] {
                    let shown: Value = serde_json::from_str(
                        &super::decode(open_session, None, false, &taps, final_, true, 8).unwrap(),
                    )
                    .unwrap();
                    check_runs(shown["preedit"].as_str().unwrap());
                    check_runs(shown["commit"].as_str().unwrap());
                    assert!(shown["commit_learn"].is_null(), "{keys}");
                    assert!(shown["front"].as_array().unwrap().is_empty(), "{keys}");
                    assert!(shown["completion"].is_null(), "{keys}");
                    assert!(shown["extra_completion"].is_null(), "{keys}");
                    let candidates = shown["candidates"].as_array().unwrap();
                    assert!(!candidates.is_empty(), "{keys}");
                    candidates.iter().for_each(check_candidate);
                    let more: Value = serde_json::from_str(
                        &super::more(&open_session.decoder(), None, &taps, final_, 8, 40, None)
                            .unwrap(),
                    )
                    .unwrap();
                    let added = more["candidates"].as_array().unwrap();
                    listed[usize::from(final_)] += added.len();
                    added.iter().for_each(check_candidate);
                }
            }
        }
        assert!(listed.iter().all(|&count| count > 0), "{listed:?}");
        println!("extra candidate counts (partial, final): {listed:?}");
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn a_pick_comes_first_now_and_after_the_keyboard_reopens() {
        let dir = std::env::temp_dir().join(format!("typo-ime-c-learning-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dir_c = CString::new(dir.to_str().unwrap()).unwrap();

        let session = open();
        assert!(unsafe { typo_decoder_open_memory(session, dir_c.as_ptr()) });
        let shown = decode(session, "kanji");
        assert_ne!(first(&shown), "漢字");
        let kanji = shown["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["surface"] == "漢字")
            .unwrap();
        let token = CString::new(kanji["learn"].as_str().unwrap()).unwrap();
        assert!(unsafe { typo_decoder_learn(session, token.as_ptr(), true) });
        let again = decode(session, "kanji");
        assert_eq!(first(&again), "漢字");
        assert_eq!(again["commit"], "漢字");
        let commit = CString::new(again["commit_learn"].as_str().unwrap()).unwrap();
        assert!(unsafe { typo_decoder_learn(session, commit.as_ptr(), false) });
        assert!(unsafe { typo_decoder_save(session) });
        unsafe { typo_decoder_free(session) };

        let reopened = open();
        assert_ne!(
            first(&decode(reopened, "kanji")),
            "漢字",
            "nothing learned before the memory opens"
        );
        assert!(unsafe { typo_decoder_open_memory(reopened, dir_c.as_ptr()) });
        let after = decode(reopened, "kanji");
        assert_eq!(first(&after), "漢字");

        let gap = after["text_gap"].as_i64().unwrap();
        let (reading, surface) = (
            CString::new("かんじ").unwrap(),
            CString::new("カンジ").unwrap(),
        );
        assert!(unsafe {
            typo_decoder_learn_text(reopened, reading.as_ptr(), surface.as_ptr(), gap)
        });
        assert_eq!(first(&decode(reopened, "kanji")), "カンジ");
        let bad = CString::new("{\"gap\":0,\"words\":[[\"x\",\"か\",65535,0,0]]}").unwrap();
        assert!(!unsafe { typo_decoder_learn(reopened, bad.as_ptr(), true) });
        let junk = CString::new("not a token").unwrap();
        assert!(!unsafe { typo_decoder_learn(reopened, junk.as_ptr(), true) });
        unsafe { typo_decoder_free(reopened) };
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn more(session: *const Session, keys: &str) -> Value {
        let taps: Vec<TypoTap> = keys
            .chars()
            .map(|c| TypoTap {
                key: c as u32,
                x: f64::NAN,
                y: f64::NAN,
            })
            .collect();
        let json = unsafe {
            typo_decoder_more(
                session,
                ptr::null(),
                ptr::null(),
                taps.as_ptr(),
                taps.len(),
                false,
                8,
                40,
            )
        };
        assert!(!json.is_null());
        let value =
            serde_json::from_str(unsafe { CStr::from_ptr(json) }.to_str().unwrap()).unwrap();
        unsafe { typo_string_free(json) };
        value
    }

    #[test]
    fn keys_that_end_on_a_waiting_n_offer_what_they_read_in_full() {
        let session = open();
        for (keys, enter) in [("kikan", "期間"), ("ra-men", "ラーメン"), ("kan", "感")] {
            for rest in [false, true] {
                let shown = decode_rest(session, None, rest, keys);
                assert_eq!(shown["pending"], "n", "{keys}");
                assert_eq!(first(&shown), enter, "{keys}");
                assert_eq!(shown["commit"], enter, "{keys}");
                let strip = shown["candidates"].as_array().unwrap();
                assert!(strip.iter().all(|c| c["pending"] == ""), "{keys}");
                if !rest {
                    assert_eq!(strip[0]["learn"], shown["commit_learn"], "{keys}");
                }
            }
        }
        let strip = decode(session, "kikan");
        let strip: Vec<_> = strip["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| &c["surface"])
            .collect();
        for word in ["期間", "機関", "帰還"] {
            assert!(strip.contains(&&json!(word)), "{word}");
        }
        let added = more(session, "kikan");
        let added = added["candidates"].as_array().unwrap();
        assert!(added.iter().any(|c| c["surface"] == "基幹"));
        assert!(
            added
                .iter()
                .all(|c| c["pending"] == "" && !strip.contains(&&c["surface"]))
        );
        let added = more(session, "kik");
        let added = added["candidates"].as_array().unwrap();
        assert!(added.iter().all(|c| c.get("pending").is_none()));
    }

    /// A candidate with symbols after its letters teaches what the same candidate of the letters
    /// does, and the keys typed after it convert after the symbol.
    #[test]
    fn a_symbol_key_takes_the_letters_from_the_key_before() {
        let reused = |session: *mut Session| unsafe { &*session }.typed().reused;
        let learn = |session: *mut Session| {
            let (reading, surface) = (
                CString::new("しんぶ").unwrap(),
                CString::new("シンブ").unwrap(),
            );
            assert!(unsafe {
                typo_decoder_learn_text(session, reading.as_ptr(), surface.as_ptr(), 0)
            });
        };
        for letters in ["sumimase", "shinb", "konny", "kikan"] {
            for symbols in ["。", "！？"] {
                let keys = format!("{letters}{symbols}");
                let fresh = open();
                let once = decode(fresh, &keys);
                assert_eq!(reused(fresh), 0);

                let typed = open();
                decode(typed, letters);
                assert_eq!(decode(typed, &keys), once, "{keys}");
                assert_eq!(reused(typed), 1, "{keys}");

                // Other keys, another word before them or another decoder decode the letters
                // again.
                let edited = open();
                decode(edited, "kon");
                assert_eq!(decode(edited, &keys), once, "{keys}");
                assert_eq!(reused(edited), 0, "{keys}");
                let shorter = open();
                decode(shorter, letters);
                let tapped = taps(&keys);
                let json = unsafe {
                    typo_decoder_decode(shorter, tapped.as_ptr(), tapped.len(), false, true, 4)
                };
                unsafe { typo_string_free(json) };
                assert_eq!(reused(shorter), 0, "{keys}");
                let after = open();
                decode(after, letters);
                let word = decode_after(after, Some(("きょう", "今日")), &keys);
                assert_eq!(reused(after), 0, "{keys}");
                let other = open();
                assert_eq!(
                    word,
                    decode_after(other, Some(("きょう", "今日")), &keys),
                    "{keys}"
                );
                let relearned = open();
                decode(relearned, letters);
                learn(relearned);
                let learned = open();
                learn(learned);
                assert_eq!(decode(relearned, &keys), decode(learned, &keys), "{keys}");
                assert_eq!(reused(relearned), 0, "{keys}");
                for session in [
                    fresh, typed, edited, shorter, after, other, relearned, learned,
                ] {
                    unsafe { typo_decoder_free(session) };
                }
            }
        }
    }

    #[test]
    fn symbols_after_the_letters_teach_what_the_letters_do() {
        let session = open();
        let ended = decode(session, "kikan。");
        let alone = decode(session, "kikan");
        let count = alone["candidates"].as_array().unwrap().len();
        assert_eq!(ended["candidates"].as_array().unwrap().len(), count);
        for i in 0..count {
            assert_eq!(
                ended["candidates"][i]["learn"],
                alone["candidates"][i]["learn"]
            );
            assert_eq!(ended["candidates"][i]["last_word"]["surface"], "。");
        }
        assert_eq!(ended["commit_learn"], alone["commit_learn"]);
        assert_eq!(ended["commit_last_word"]["surface"], "。");
        assert_eq!(alone["commit_last_word"]["surface"], "期間");

        // The letters' completion, as they offer it still typed, with the symbols after it.
        for (letters, word) in [
            ("sumimase", "すみません"),
            ("shinb", "新聞"),
            ("konny", "今夜"),
        ] {
            let alone = decode(session, letters)["completion"].clone();
            assert_eq!(alone["surface"], word);
            for symbols in ["。", "！？"] {
                let ended = decode(session, &format!("{letters}{symbols}"))["completion"].clone();
                for field in ["surface", "reading", "romaji"] {
                    assert_eq!(
                        ended[field],
                        json!(format!("{}{symbols}", alone[field].as_str().unwrap())),
                        "{letters}{symbols} {field}"
                    );
                }
                assert_eq!(ended["learn"], alone["learn"], "{letters}{symbols}");
                let last = symbols.chars().last().unwrap().to_string();
                assert_eq!(ended["last_word"]["surface"], json!(last));
            }
        }
        // The kana of a waiting n are learned only once the n is read, as a symbol reads it.
        assert_eq!(
            decode(session, "sugoi！")["text_gap"],
            decode(session, "sugoi")["text_gap"]
        );
        // Text is learned as given: which symbols the keyboard leaves out only its keys tell, as
        // the letter page types → for zl, which a pick of ヤジルシ→ keeps.
        let typed = decode(session, "yazirusizl");
        let gap = typed["text_gap"].as_i64().unwrap();
        let (reading, surface) = (
            CString::new("やじるし→").unwrap(),
            CString::new("ヤジルシ→").unwrap(),
        );
        assert!(unsafe {
            typo_decoder_learn_text(session, reading.as_ptr(), surface.as_ptr(), gap)
        });
        assert_eq!(first(&decode(session, "yazirusizl")), "ヤジルシ→");
        assert_ne!(first(&decode(session, "yazirusi")), "ヤジルシ");
        unsafe { typo_decoder_free(session) };
    }

    /// Typed a key at a time as the keyboard asks, a sentence with digits and a comma in it
    /// offers itself whole, commits what the strip leads with, and its list, its front parts and
    /// its learning go through; digits alone add their other forms in the list.
    #[test]
    fn digits_and_symbols_go_through_every_call() {
        let session = open();
        let keys = "goukeide5tenn、6500enndesu";
        let chars: Vec<char> = keys.chars().collect();
        let mut last = Value::Null;
        for n in 1..=chars.len() {
            let typed: String = chars[..n].iter().collect();
            last = decode(session, &typed);
            if !chars[n - 1].is_ascii_lowercase() {
                assert!(
                    last["candidates"].as_array().is_some_and(|c| !c.is_empty()),
                    "{typed}"
                );
            }
            more(session, &typed);
        }
        assert_eq!(first(&last), "合計で5点、6500円です");
        assert_eq!(last["commit"], "合計で5点、6500円です");
        for token in [&last["commit_learn"], &last["candidates"][1]["learn"]] {
            if let Some(token) = token.as_str() {
                let token = CString::new(token).unwrap();
                unsafe { typo_decoder_learn(session, token.as_ptr(), true) };
            }
        }
        assert_eq!(first(&decode(session, keys)), "合計で5点、6500円です");
        let after = decode_after(session, Some(("ごうけいで", "合計で")), "5tenn");
        assert_eq!(first(&after), "5点");
        let digits = decode(session, "1230");
        assert_eq!(first(&digits), "1230");
        let added = more(session, "1230");
        let added: Vec<_> = added["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| &c["surface"])
            .collect();
        assert_eq!(added, [&json!("一二三〇"), &json!("千二百三十")]);
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn a_pick_from_the_open_list_comes_first_and_leaves_the_strip_alone() {
        let session = open();
        let strip = decode(session, "hashi");
        let added = more(session, "hashi");
        assert_eq!(decode(session, "hashi"), strip);
        let added = added["candidates"].as_array().unwrap();
        assert!(added.len() > 8, "{added:?}");
        let pick = added.iter().find(|c| c["surface"] == "觜").unwrap();
        assert_eq!(pick["last_word"]["surface"], "觜");
        let token = CString::new(pick["learn"].as_str().unwrap()).unwrap();
        assert!(unsafe { typo_decoder_learn(session, token.as_ptr(), true) });
        let again = decode(session, "hashi");
        assert_eq!(first(&again), "觜");
        assert_eq!(again["commit"], "觜");
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn keys_typed_after_a_committed_word_are_decoded_after_it() {
        let session = open();
        let kasa = decode(session, "kasawo");
        assert_eq!(first(&kasa), "傘を");
        let word = &kasa["commit_last_word"];
        assert_eq!(word["reading"], "を");
        assert_eq!(word["surface"], "を");
        assert_eq!(kasa["candidates"][0]["last_word"], *word);

        let alone = decode(session, "kashitekurenai");
        assert_eq!(first(&alone), "化してくれない");
        let after = decode_after(session, Some(("を", "を")), "kashitekurenai");
        assert_eq!(first(&after), "貸してくれない");
        assert_eq!(after["commit"], "貸してくれない");
        assert_eq!(decode_after(session, None, "kashitekurenai"), alone);
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn counter_after_a_committed_number_uses_the_numeric_context() {
        let session = open();
        for (typed, surface, literal_tail) in [
            ("3000", "3000", "3000"),
            ("3000", "３０００", "3000"),
            ("3000", "三〇〇〇", "3000"),
            ("3000", "三千", "3000"),
            ("3000", "3,000", "3000"),
            ("3,000", "3,000", "000"),
            ("1.5", "1.5", "5"),
        ] {
            let number = decode(session, typed);
            let chosen = number["candidates"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["surface"] == surface)
                .unwrap_or_else(|| panic!("{typed} → {surface}: {number}"));
            let last = &chosen["last_word"];
            let reading = last["reading"].as_str().unwrap();
            let word = last["surface"].as_str().unwrap();
            assert_eq!(reading, literal_tail, "{typed} → {surface}");
            assert_eq!(
                decode_after(session, Some((reading, word)), "enn")["commit"],
                "円",
                "{typed} → {surface}"
            );
        }
        assert_eq!(decode(session, "2ko")["commit"], "2個");
        assert_eq!(
            decode_after(session, Some(("2", "2")), "ko")["commit"],
            "個"
        );
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn learned_conversions_still_lead_after_a_committed_word() {
        let session = open();
        let shown = decode_after(session, Some(("を", "を")), "kashitekurenai");
        let pick = shown["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["surface"] == "化してくれない")
            .unwrap();
        let token = CString::new(pick["learn"].as_str().unwrap()).unwrap();
        assert!(unsafe { typo_decoder_learn(session, token.as_ptr(), true) });
        let again = decode_after(session, Some(("を", "を")), "kashitekurenai");
        assert_eq!(first(&again), "化してくれない");
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn set_rerank_puts_the_ngrams_choice_first_only_with_a_table() {
        let path =
            std::env::temp_dir().join(format!("typo-ime-c-rerank-{}.tng", std::process::id()));
        let sentences = [
            "クマが森にいる",
            "クマを見た",
            "クマが歩く",
            "山でクマに会った",
            "クマ",
        ];
        typo_ime::ngram::build(&sentences, 5, 1, [0; 32], &path).unwrap();
        let path_c = CString::new(path.to_str().unwrap()).unwrap();

        let session = open();
        assert_eq!(first(&decode(session, "kuma")), "くま");
        assert!(unsafe { typo_decoder_set_rerank(session, true) });
        assert_eq!(first(&decode(session, "kuma")), "くま", "no table attached");
        assert!(unsafe { typo_decoder_open_ngram(session, path_c.as_ptr()) });
        assert_eq!(first(&decode(session, "kuma")), "クマ");
        assert!(unsafe { typo_decoder_set_rerank(session, false) });
        assert_eq!(first(&decode(session, "kuma")), "くま");
        unsafe { typo_decoder_free(session) };
        std::fs::remove_file(&path).unwrap();
    }

    /// Commits `surfaces` as front parts of `keys` in turn, as the keyboard does when they are
    /// tapped, then the first candidate of the keys left, and gives the tokens the keyboard
    /// learns the sentence by.
    fn fix_part_by_part(session: *const Session, keys: &str, surfaces: &[&str]) -> Vec<String> {
        let mut keys = keys.to_owned();
        let mut after: Option<(String, String)> = None;
        let mut tokens = Vec::new();
        for surface in surfaces {
            let word = after.as_ref().map(|(r, s)| (&**r, &**s));
            let shown = decode_rest(session, word, word.is_some(), &keys);
            let part = shown["front"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["surface"] == *surface)
                .unwrap_or_else(|| panic!("{surface} not among {}", shown["front"]));
            tokens.push(part["learn"].as_str().unwrap().to_owned());
            keys.drain(..part["keys"].as_u64().unwrap() as usize);
            let last = &part["last_word"];
            after = Some((
                last["reading"].as_str().unwrap().to_owned(),
                last["surface"].as_str().unwrap().to_owned(),
            ));
        }
        let word = after.as_ref().map(|(r, s)| (&**r, &**s));
        let rest = decode_rest(session, word, word.is_some(), &keys);
        tokens.push(rest["candidates"][0]["learn"].as_str().unwrap().to_owned());
        tokens
    }

    fn learn_sentence(session: *const Session, keys: &str, tokens: &[String]) -> bool {
        let taps = taps(keys);
        let tokens = CString::new(serde_json::to_string(tokens).unwrap()).unwrap();
        unsafe {
            typo_decoder_learn_sentence(
                session,
                ptr::null(),
                ptr::null(),
                taps.as_ptr(),
                taps.len(),
                tokens.as_ptr(),
            )
        }
    }

    #[test]
    fn a_sentence_fixed_part_by_part_comes_first_and_teaches_its_parts_no_more() {
        let session = open();
        let sentence = "kyouhaamegafurunodekasawomotteiku";
        let whole = decode(session, sentence);
        assert_eq!(first(&whole), "今日は雨がフルのでかさを持っていく");
        assert_eq!(whole["front"][0]["surface"], "今日は");
        assert_eq!(whole["front"][0]["keys"], 6);
        assert_eq!(whole["front"][0]["picked"], false);
        assert_eq!(whole["front"][0]["last_word"]["surface"], "は");
        // Inputs that share a part with the sentence and that a pick of the whole sentence leaves
        // as they were. It does turn 雨がフル into 雨が降る, by the use it gives 降る.
        let others = [
            "hatawofurunode",
            "tewofurunode",
            "saikorowofurunode",
            "yukigafurunode",
            "furunode",
            "kubiwoyokonifurunode",
            "furunodesu",
            "kyouhaharedesu",
        ];
        let before: Vec<String> = others
            .iter()
            .map(|k| first(&decode(session, k)).to_owned())
            .collect();
        assert_eq!(before[0], "旗を振るので");

        let tokens = fix_part_by_part(session, sentence, &["今日は", "雨が", "降るので"]);
        assert!(learn_sentence(session, sentence, &tokens));
        assert_eq!(
            first(&decode(session, sentence)),
            "今日は雨が降るので傘を持っていく"
        );
        let after: Vec<String> = others
            .iter()
            .map(|k| first(&decode(session, k)).to_owned())
            .collect();
        assert_eq!(after, before);
        assert_eq!(decode(session, "kasa")["front"], json!([]));
        unsafe { typo_decoder_free(session) };
    }

    const OTHERS: [&str; 8] = [
        "hatawofurunode",
        "tewofurunode",
        "saikorowofurunode",
        "yukigafurunode",
        "furunode",
        "kubiwoyokonifurunode",
        "furunodesu",
        "kyouhaharedesu",
    ];

    fn surfaces(value: &Value, field: &str) -> Vec<String> {
        value[field]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["surface"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn a_learned_sentence_still_offers_its_parts() {
        let session = open();
        let sentence = "kyouhaamegafurunodekasawomotteiku";
        let tokens = fix_part_by_part(session, sentence, &["今日は", "雨が", "降るので"]);
        assert!(learn_sentence(session, sentence, &tokens));
        let again = decode(session, sentence);
        assert_eq!(first(&again), "今日は雨が降るので傘を持っていく");
        let fronts = surfaces(&again, "front");
        for part in ["今日は", "今日", "きょうは", "鏡は"] {
            assert!(
                fronts.iter().any(|f| f == part),
                "{part} not among {fronts:?}"
            );
        }
        // Each phrase of it can still be taken apart and changed.
        fix_part_by_part(session, sentence, &["今日は", "雨が", "降るので"]);
        fix_part_by_part(session, sentence, &["きょうは", "雨が"]);
        let longer = decode(session, "kyouhaamegafurunodekasawomotteikukotoninatta");
        assert!(surfaces(&longer, "front").iter().any(|f| f == "今日は"));
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn a_sentence_learned_wrong_is_put_right_by_its_parts() {
        let sentence = "kyouhaamegafurunodekasawomotteiku";
        let right = "今日は雨が降るので傘を持っていく";
        // The mistake can come before the sentence is ever fixed, or after, when it overtakes
        // the sentence learned right.
        for learned_right in [false, true] {
            let session = open();
            let before: Vec<String> = OTHERS
                .iter()
                .map(|k| first(&decode(session, k)).to_owned())
                .collect();
            if learned_right {
                let tokens = fix_part_by_part(session, sentence, &["今日は", "雨が", "降るので"]);
                assert!(learn_sentence(session, sentence, &tokens));
            }
            let tokens = fix_part_by_part(session, sentence, &["鏡は"]);
            assert!(learn_sentence(session, sentence, &tokens));
            let wrong = decode(session, sentence);
            assert!(first(&wrong).starts_with("鏡は雨が"), "{}", first(&wrong));
            assert!(surfaces(&wrong, "front").iter().any(|f| f == "今日は"));

            let tokens = fix_part_by_part(session, sentence, &["今日は", "雨が", "降るので"]);
            assert!(learn_sentence(session, sentence, &tokens));
            let fixed = decode(session, sentence);
            assert_eq!(first(&fixed), right, "learned right first: {learned_right}");
            assert!(surfaces(&fixed, "front").iter().any(|f| f == "鏡は"));
            let longer = decode(session, "kyouhaamegafurunodekasawomotteikukotoninatta");
            assert!(first(&longer).starts_with(right));
            let after: Vec<String> = OTHERS
                .iter()
                .map(|k| first(&decode(session, k)).to_owned())
                .collect();
            assert_eq!(after, before);
            // Committed again with Enter, it stays first.
            let token = CString::new(fixed["candidates"][0]["learn"].as_str().unwrap()).unwrap();
            unsafe { typo_decoder_learn(session, token.as_ptr(), false) };
            assert_eq!(first(&decode(session, sentence)), right);
            unsafe { typo_decoder_free(session) };
        }
    }

    #[test]
    fn a_sentence_left_as_the_decoder_put_it_first_is_only_strengthened() {
        let session = open();
        let sentence = "kyouhaamegafurunodekasawomotteiku";
        let tokens = fix_part_by_part(session, sentence, &["今日は"]);
        // Nothing was learned before, so strengthening changes nothing.
        assert!(!learn_sentence(session, sentence, &tokens));
        unsafe { typo_decoder_free(session) };
    }

    /// The time each key of a long input waits for its decode, as the keyboard asks for it, the
    /// input typed once per round on a decoder just opened, and how many front parts it offers:
    /// `cargo test --release -p typo-ime-c per_key -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn per_key() {
        time_each_key(false, "kyouhaamegafurunodekasawomotteiku");
    }

    /// As `per_key`, once the sentence has been fixed part by part and learned.
    #[test]
    #[ignore]
    fn per_key_learned() {
        time_each_key(true, "kyouhaamegafurunodekasawomotteiku");
    }

    /// As `per_key`, for a sentence with digits and a comma among its keys.
    #[test]
    #[ignore]
    fn per_key_digits() {
        time_each_key(false, "goukeide5tenn、6500enndesu");
    }

    /// As `per_key`, for the sentence ended by a period, which follows the letters' decode.
    #[test]
    #[ignore]
    fn per_key_period() {
        time_each_key(false, "kyouhaamegafurunodekasawomotteiku。");
    }

    /// As `per_key`, for the sentence with a comma between its clauses.
    #[test]
    #[ignore]
    fn per_key_comma() {
        time_each_key(false, "kyouhaamegafurunode、kasawomotteiku");
    }

    fn time_each_key(learned: bool, keys: &str) {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/english");
        let (words, letters) = (
            CString::new(dir.join("words.tew").to_str().unwrap()).unwrap(),
            CString::new(dir.join("letters-within.tng").to_str().unwrap()).unwrap(),
        );
        let sentence = keys;
        let keys: Vec<char> = keys.chars().collect();
        let rounds = 21;
        let mut times = vec![Vec::new(); keys.len()];
        let mut bytes = vec![0; keys.len()];
        let mut fronts = vec![0; keys.len()];
        for _ in 0..rounds {
            let session = open();
            assert!(unsafe {
                typo_decoder_open_english(session, words.as_ptr(), letters.as_ptr())
            });
            if learned {
                let tokens = fix_part_by_part(session, sentence, &["今日は", "雨が", "降るので"]);
                assert!(learn_sentence(session, sentence, &tokens));
                assert_eq!(
                    first(&decode(session, sentence)),
                    "今日は雨が降るので傘を持っていく"
                );
                // As typed afresh, with no decode of its leading keys kept.
                unsafe { &*session }.fronts().recent.clear();
            }
            decode(session, "a");
            for n in 1..=keys.len() {
                let start = std::time::Instant::now();
                let value = decode(session, &keys[..n].iter().collect::<String>());
                times[n - 1].push(start.elapsed().as_secs_f64() * 1000.0);
                bytes[n - 1] = value.to_string().len();
                fronts[n - 1] = value["front"].as_array().unwrap().len();
            }
            unsafe { typo_decoder_free(session) };
        }
        let mut medians = Vec::new();
        for (n, t) in times.iter_mut().enumerate() {
            t.sort_by(f64::total_cmp);
            medians.push(t[rounds / 2]);
            println!(
                "keys={:2} median_ms={:6.2} max_ms={:6.2} json_bytes={} fronts={}",
                n + 1,
                t[rounds / 2],
                t[rounds - 1],
                bytes[n],
                fronts[n]
            );
        }
        let sum: f64 = medians.iter().sum();
        medians.sort_by(f64::total_cmp);
        println!(
            "over keys: median of medians {:.2} ms, largest median {:.2} ms, sum of medians {:.1} ms",
            medians[medians.len() / 2],
            medians[medians.len() - 1],
            sum
        );
    }

    /// The time a tap on a front part waits for the strip of the rest, the decode of the keys
    /// after it, as the keyboard asks for them; then the time the commit of the last of them
    /// spends learning the sentence, which the first key of the next composition waits behind.
    /// On a decoder just opened that has decoded the whole input once:
    /// `cargo test --release -p typo-ime-c front_tap -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn front_tap() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/english");
        let (words, letters) = (
            CString::new(dir.join("words.tew").to_str().unwrap()).unwrap(),
            CString::new(dir.join("letters-within.tng").to_str().unwrap()).unwrap(),
        );
        let sentence = "kyouhaamegafurunodekasawomotteiku";
        let steps = ["今日は", "雨が", "降るので"];
        let rounds = 21;
        let mut times = vec![Vec::new(); steps.len()];
        let mut learns = Vec::new();
        for _ in 0..rounds {
            let session = open();
            assert!(unsafe {
                typo_decoder_open_english(session, words.as_ptr(), letters.as_ptr())
            });
            let mut keys = sentence.to_owned();
            let mut shown = decode(session, &keys);
            let mut tokens = Vec::new();
            for (step, surface) in steps.iter().enumerate() {
                let part = shown["front"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|f| f["surface"] == *surface)
                    .unwrap_or_else(|| panic!("{surface} not offered"))
                    .clone();
                tokens.push(part["learn"].as_str().unwrap().to_owned());
                let start = std::time::Instant::now();
                keys.drain(..part["keys"].as_u64().unwrap() as usize);
                let last = &part["last_word"];
                let word = (
                    last["reading"].as_str().unwrap(),
                    last["surface"].as_str().unwrap(),
                );
                shown = decode_rest(session, Some(word), true, &keys);
                times[step].push(start.elapsed().as_secs_f64() * 1000.0);
            }
            tokens.push(shown["candidates"][0]["learn"].as_str().unwrap().to_owned());
            let start = std::time::Instant::now();
            assert!(learn_sentence(session, sentence, &tokens));
            learns.push(start.elapsed().as_secs_f64() * 1000.0);
            unsafe { typo_decoder_free(session) };
        }
        for (step, total) in times.iter_mut().enumerate() {
            total.sort_by(f64::total_cmp);
            println!(
                "tap {} (rest {} keys): rest median_ms={:.2} max_ms={:.2}",
                steps[step],
                [
                    "amegafurunodekasawomotteiku",
                    "furunodekasawomotteiku",
                    "kasawomotteiku"
                ][step]
                    .len(),
                total[rounds / 2],
                total[rounds - 1]
            );
        }
        learns.sort_by(f64::total_cmp);
        println!(
            "learn the sentence at the last commit: median_ms={:.2} max_ms={:.2}",
            learns[rounds / 2],
            learns[rounds - 1]
        );
    }

    #[test]
    fn a_word_the_dictionary_lacks_still_decodes() {
        let session = open();
        let after = decode_after(session, Some(("ぬぬぬぬ", "ヌヌヌヌ")), "kashitekurenai");
        assert!(!first(&after).is_empty());
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn completion_does_not_start_on_a_single_kana() {
        let session = open();
        for keys in ["wa", "no", "ka", "ne", "shi"] {
            assert!(decode(session, keys)["completion"].is_null(), "{keys}");
        }
        for (keys, word) in [("gohan", "ご飯"), ("hon", "本"), ("kikan", "期間")] {
            let shown = decode(session, keys);
            assert_eq!(shown["completion"]["surface"], word, "{keys}");
        }
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn completions_keep_enter_and_corrections_in_place() {
        let session = open();
        for (keys, expected) in [
            ("arigat", Some("ありがとう")),
            ("kikan", Some("期間")),
            ("nek", Some("猫")),
            ("hashi", None),
            ("mekoga", None),
        ] {
            let shown = decode(session, keys);
            let decoder = unsafe { &*session }.decoder();
            let taps = typo_ime::keystrokes(keys);
            let result = decoder.decode_after(&[], &taps, false, 8).unwrap();
            let final_result = decoder.decode_after(&[], &taps, true, 8).unwrap();
            assert_eq!(shown["commit"], final_result.commit_text(), "{keys}");
            assert_eq!(shown["auto_apply"], result.auto_apply, "{keys}");
            let actual = shown["candidates"].as_array().unwrap();
            let strip = if result.pending == "n" {
                &final_result
            } else {
                &result
            };
            assert_eq!(actual.len(), strip.candidates.len(), "{keys}");
            for (actual, original) in actual.iter().zip(&strip.candidates) {
                assert_eq!(actual["surface"], original.surface, "{keys}");
                assert_eq!(actual["corrected"], original.corrected, "{keys}");
            }
            assert_eq!(shown["completion"]["surface"].as_str(), expected, "{keys}");
            if expected.is_some() {
                assert_eq!(shown["completion"]["pending"], "", "{keys}");
            }
        }
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn a_waiting_n_prefers_the_standalone_enter_word() {
        let session = open();
        let english = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/english");
        let words = CString::new(english.join("words.tew").to_str().unwrap()).unwrap();
        let letters = CString::new(english.join("letters-within.tng").to_str().unwrap()).unwrap();
        assert!(unsafe { typo_decoder_open_english(session, words.as_ptr(), letters.as_ptr()) });
        for (keys, surface) in [
            ("kan", "感"),
            ("kin", "金"),
            ("min", "民"),
            ("gohan", "ご飯"),
            ("hon", "本"),
            ("kikan", "期間"),
        ] {
            let shown = decode(session, keys);
            assert_eq!(shown["commit"], surface, "{keys}");
            assert_eq!(shown["completion"]["surface"], surface, "{keys}");
            let learned: learning::Pick =
                serde_json::from_str(shown["completion"]["learn"].as_str().unwrap()).unwrap();
            assert_eq!(learned.words.len(), 1, "{keys}");
            assert_eq!(learned.words[0].surface, surface, "{keys}");
            if keys == "kan" {
                assert_eq!(learned.words[0].rid, 1851, "感 is picked as a noun");
                assert_ne!(shown["completion"]["learn"], shown["commit_learn"]);
            }
        }
        for (keys, enter, word) in [("den", "でん", "電話"), ("kon", "今", "今回")] {
            let shown = decode(session, keys);
            assert_eq!(shown["commit"], enter, "{keys}");
            assert_eq!(shown["completion"]["surface"], word, "{keys}");
        }
        for (keys, fragment) in [("okin", "起きん"), ("ton", "飛ん")] {
            let shown = decode(session, keys);
            assert_eq!(shown["commit"], fragment, "{keys}");
            assert_ne!(shown["completion"]["surface"], fragment, "{keys}");
        }
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn completions_rank_whole_words_before_inflection_fragments() {
        let session = open();
        for (keys, word) in [("yoroshik", "よろしく"), ("kaim", "買い物")] {
            let shown = decode(session, keys);
            assert_eq!(shown["completion"]["surface"], word, "{keys}: {shown}");
        }
        let hashi = decode(session, "hashi");
        assert_eq!(hashi["commit"], "はし");
        assert!(
            hashi["candidates"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["surface"] == "橋")
        );
        assert_ne!(decode(session, "hash")["completion"]["surface"], "橋");
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn an_additional_completion_uses_the_checked_readings_own_conversion() {
        let session = open();
        let decoder = unsafe { &*session }.decoder();
        for (typed, expected, same_reading) in
            [("arigat", "ありがたい", false), ("kikan", "機関", true)]
        {
            let shown = decode(session, typed);
            let extra = &shown["extra_completion"];
            assert_eq!(extra["surface"], expected);
            assert_eq!(
                extra["reading"] == shown["completion"]["reading"],
                same_reading
            );
            let keys = typo_ime::keystrokes(extra["romaji"].as_str().unwrap());
            let full = decoder.decode_after(&[], &keys, true, LIMIT).unwrap();
            assert_eq!(full.preedit, extra["reading"].as_str().unwrap());
            if same_reading {
                assert_eq!(
                    full.commit_text(),
                    shown["completion"]["surface"].as_str().unwrap()
                );
                assert!(
                    full.candidates
                        .iter()
                        .skip(1)
                        .any(|c| c.surface == expected && c.reading == full.preedit)
                );
            } else {
                assert_eq!(full.commit_text(), expected);
            }
        }
        assert!(decode(session, "ka")["extra_completion"].is_null());
        assert!(decode(session, "hashi")["extra_completion"].is_null());
        unsafe { typo_decoder_free(session) };
    }

    #[test]
    fn a_spelling_learned_from_the_list_becomes_the_waiting_n_completion() {
        let session = open();
        let main = open();
        let main_result = || {
            let decoder = unsafe { &*main }.decoder();
            let taps = typo_ime::keystrokes("kikan");
            let partial = decoder.decode_after(&[], &taps, false, 8).unwrap();
            let final_result = decoder.decode_after(&[], &taps, true, 8).unwrap();
            let picks = learning::picks(&decoder, &final_result);
            let mut value = result_json(
                &decoder,
                &partial,
                &[],
                Some((
                    final_result.commit_text(),
                    final_result.candidates.first(),
                    picks.first(),
                )),
            );
            value["candidates"][0] = candidate(&final_result.candidates[0], picks.first());
            value["candidates"][0]["pending"] = json!("");
            value
        };
        let same_as_main = |shown: &Value, expected_commit: &str| {
            let baseline = main_result();
            assert_eq!(shown["commit"], expected_commit);
            for field in ["commit", "commit_learn", "commit_last_word", "auto_apply"] {
                assert_eq!(shown[field], baseline[field], "{field}");
            }
            assert_eq!(shown["candidates"][0], baseline["candidates"][0]);
        };
        let shown = decode(session, "kikan");
        same_as_main(&shown, "期間");
        assert_eq!(shown["completion"]["surface"], "期間");
        let list = more(session, "kikan");
        let spelling = list["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["surface"] == "基幹")
            .unwrap();
        let token = CString::new(spelling["learn"].as_str().unwrap()).unwrap();
        assert_eq!(spelling["last_word"]["reading"], "きかん");
        assert!(unsafe { typo_decoder_learn(session, token.as_ptr(), true) });
        assert!(unsafe { typo_decoder_learn(main, token.as_ptr(), true) });
        let again = decode(session, "kikan");
        assert_eq!(again["completion"]["surface"], "基幹");
        same_as_main(&again, "基幹");
        unsafe { typo_decoder_free(main) };
        unsafe { typo_decoder_free(session) };
    }
}
