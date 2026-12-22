//! Conversions of the front of the keys, so a keyboard can commit the start of a long input and
//! keep converting the rest, as the built-in Japanese keyboard offers 今日 for
//! きょうはあめがふるので… beside the whole sentence.
//!
//! The front is the first bunsetsu of the first candidate, or of a correction that costs less
//! when the first converts the keys as typed, since the keys as typed then likely hold a typo and
//! its pieces would offer nothing the user meant: んこがいる would offer ん and の. The candidate
//! can split the keys wrong exactly where it converts them wrong: it reads ふるのでかさを as フルの
//! and でかさを, while ふるので alone converts to 降るので. So besides that bunsetsu and the other conversions of
//! its keys, the fronts are the first conversion of the keys up to each kana end in the next
//! bunsetsu, when that conversion is one bunsetsu, and up to each word end inside the first; and
//! where a lesson made that first conversion, the one it overtook.

use crate::decoder::{DecodeError, Decoder};
use crate::learning::{self, Pick, Pos, Word, pos};
use crate::literal;
use crate::romaji::default_table;
use crate::types::{Candidate, DecodeResult, Keystroke, Segment};

/// How many front parts a decode offers.
pub const MAX_FRONT_PARTS: usize = 6;
/// The strip a keyboard shows, which the first candidate depends on when the rerank is on.
const STRIP: usize = 8;
/// How many conversions of the first bunsetsu's own keys come after the other lengths.
const MAX_SAME_KEYS: usize = 3;
/// How many conversions no lesson made come after all of those, where lessons stand ahead.
const MAX_UNLEARNED: usize = 2;

#[derive(Clone, Debug, PartialEq)]
pub struct FrontPart {
    /// How many keys it converts, counted from the first.
    pub keys: usize,
    pub surface: String,
    pub reading: String,
    pub corrected: bool,
    /// What learning takes for it alone, as an ordinary pick of it from its own keys.
    pub pick: Pick,
    /// False for the first candidate's own front, whose choice keeps the conversion the decoder
    /// already put first and so only strengthens what was learned, as committing the first
    /// candidate does.
    pub picked: bool,
    /// The strip leaves this cut to the opened list. It commits and learns like any front.
    pub list_only: bool,
}

/// The front parts of `result`, the decode of `keys`. `alone` decodes leading keys on their own,
/// with `final_` true, after the same word as `keys`; the keyboard caches it, since the front of
/// a long input stays put while the user types on. Empty when the candidate the front comes from
/// is fewer than three bunsetsu, whose conversions the whole candidates already vary, as はし
/// read は and し would offer は, unless `rest` tells the keys are what is left of a composition
/// a front part was committed from: the user is putting a long input right part by part, and
/// でかさを持っていく left after 降るの could not otherwise become で傘を持っていく. Empty too
/// when the candidate is spelled in letters, or when its segments do not tell which keys each
/// converts. None converts every key, which a whole candidate does. A keyboard learns none of
/// them when they are chosen, but the sentence they end up in, with `sentence_pick`.
pub fn front_parts(
    decoder: &Decoder,
    keys: &[Keystroke],
    result: &DecodeResult,
    rest: bool,
    mut alone: impl FnMut(&[Keystroke]) -> Result<DecodeResult, DecodeError>,
) -> Result<Vec<FrontPart>, DecodeError> {
    if keys.iter().any(|k| k.key.is_ascii_uppercase()) {
        return Ok(Vec::new());
    }
    // Symbols typed after the letters stay with the rest.
    if let Some((letters, symbols)) = literal::split_symbols(result)
        && let Some(keys) = keys.len().checked_sub(symbols.len()).map(|n| &keys[..n])
    {
        return front_parts(decoder, keys, &letters, rest, alone);
    }
    let Some(first) = base(result) else {
        return Ok(Vec::new());
    };
    // Beside a typed digit, a part read from letters alone shows no number either, as the whole
    // candidates do not.
    let digit = keys.iter().any(|k| literal::is_digit(k.key));
    let mut alone = |keys: &[Keystroke]| {
        alone(keys).map(|mut decoded| {
            if digit {
                decoded
                    .candidates
                    .retain(|c| !literal::letters_show_number(c));
            }
            decoded
        })
    };
    let picked = !std::ptr::eq(first, &result.candidates[0]);
    if first.english {
        return Ok(Vec::new());
    }
    let observed: Vec<char> = first
        .segments
        .iter()
        .flat_map(|s| s.observed.chars())
        .collect();
    if observed.len() > keys.len()
        || !keys[..observed.len()]
            .iter()
            .map(|k| k.key)
            .eq(observed.iter().copied())
    {
        return Ok(Vec::new());
    }
    let segments = &spelled_out(decoder, &first.segments, &observed);
    let mut ends = Vec::new();
    let mut at = 0;
    for (i, s) in segments.iter().enumerate() {
        if i > 0 && starts_bunsetsu(&segments[i - 1], s) {
            ends.push((i, at));
        }
        at += s.observed.chars().count();
    }
    if segments.is_empty() || (!rest && ends.len() < 2) {
        return Ok(Vec::new());
    }
    let (first_end, count) = ends
        .first()
        .copied()
        .unwrap_or((segments.len(), observed.len()));
    let next = ends.get(1).map_or(observed.len(), |&(_, at)| at);

    let front = &segments[..first_end];
    let surface: String = front.iter().map(|s| s.surface.as_str()).collect();
    let corrected = front.iter().any(|s| s.edited);
    let mut parts = Vec::new();
    // Keys the first bunsetsu converts whole are the whole candidates' to vary.
    let same = if count < keys.len() {
        let own = Candidate {
            surface: surface.clone(),
            reading: front.iter().map(|s| s.reading.as_str()).collect(),
            romaji: front.iter().map(|s| s.romaji.as_str()).collect(),
            cost: 0,
            channel: 0.0,
            segments: front.to_vec(),
            corrected,
            english: false,
            tail_completion: false,
        };
        let same = alone(&keys[..count])?;
        let same_picks = learning::picks(decoder, &same);
        let own_pick = same
            .candidates
            .iter()
            .zip(&same_picks)
            .find(|(c, _)| c.surface == own.surface && c.reading == own.reading)
            .map_or_else(|| Pick::of(&own, 0, decoder), |(_, p)| p.clone());
        parts.push(FrontPart {
            keys: count,
            surface: own.surface,
            reading: own.reading,
            corrected,
            pick: own_pick,
            picked,
            list_only: false,
        });
        Some((same, same_picks))
    } else {
        None
    };

    let typed: String = observed[..next].iter().collect();
    // A run of digits is one number, as it is one word in the lattice, so no part ends inside it.
    let kana: Vec<usize> = default_table()
        .compose(&typed, true)
        .chunks
        .iter()
        .map(|c| c.end)
        .filter(|&end| {
            !(literal::is_digit(observed[end - 1])
                && observed.get(end).is_some_and(|&k| literal::is_digit(k)))
        })
        .collect();
    // The last bunsetsu or two of keys left after a part was chosen offered nothing before, and
    // the dictionary's words can split them wrong: でかさを reads でか, さ and を, and で傘を needs
    // で. Longer ones keep the word ends, since the single kana would take the places the other
    // conversions of the front's keys need: あ before 雨が, 不 before フルの.
    let inside: Vec<usize> = if rest && ends.len() < 2 {
        kana.iter().copied().filter(|&end| end < count).collect()
    } else {
        let mut words = Vec::new();
        let mut at = 0;
        for s in &segments[..first_end - 1] {
            at += s.observed.chars().count();
            words.push(at);
        }
        words
    };
    let beyond = kana
        .iter()
        .copied()
        .filter(|&end| end > count && end < observed.len());
    let lengths = inside
        .into_iter()
        .map(|length| (length, false))
        .chain(beyond.map(|length| (length, true)));
    let mut later = Vec::new();
    let mut unlearned = Vec::new();
    for (length, beyond) in lengths {
        if parts.len() >= MAX_FRONT_PARTS - 1 {
            break;
        }
        let other = alone(&keys[..length])?;
        let Some(top) = other.candidates.first() else {
            continue;
        };
        if top.english || !one_bunsetsu(&top.segments) {
            continue;
        }
        let mut picks = learning::picks(decoder, &other);
        if !has(&parts, &top.surface) {
            parts.push(front_part(length, top, picks[0].clone()));
        }
        // A lesson puts its conversion first for these keys wherever they are typed: 振るので
        // learned from 手を振るので comes first for the ふるので of 雨がふるので too. The
        // conversion it overtook stays offered, or no part would make that sentence. Inside the
        // first bunsetsu it waits for the places the rest leave, since a shorter part is the
        // longer way round: フル beside 振る left no room for 降るので. One that goes on from the
        // front, as 降るのでか, overtook only another conversion of the front's own keys, which
        // come after anyway.
        if !learned(decoder, top) || (beyond && top.surface.starts_with(&surface)) {
            continue;
        }
        let offered = |c: &Candidate| {
            c.reading == top.reading && !c.corrected && !c.english && one_bunsetsu(&c.segments)
        };
        let overtaken = other
            .candidates
            .iter()
            .position(|c| offered(c) && !has(&parts, &c.surface));
        // Two lessons can stand ahead of the conversion meant, as ふるので tapped by mistake
        // stands between 振るので and 降るので. The first with no lesson is kept for the end,
        // past the places the parts above fill, so it takes none from them.
        let free = other
            .candidates
            .iter()
            .position(|c| offered(c) && !learned(decoder, c))
            .filter(|&at| Some(at) != overtaken);
        if let Some(at) = free {
            unlearned.push((
                beyond,
                front_part(length, &other.candidates[at], picks[at].clone()),
            ));
        }
        if let Some(at) = overtaken {
            let part = front_part(length, &other.candidates[at], picks.swap_remove(at));
            if !beyond {
                later.push(part);
            } else if parts.len() < MAX_FRONT_PARTS - 1 {
                parts.push(part);
            }
        }
    }
    for part in later {
        if parts.len() < MAX_FRONT_PARTS - 1 && !has(&parts, &part.surface) {
            parts.push(part);
        }
    }

    if let Some((same, same_picks)) = same {
        let mut added = 0;
        for (c, pick) in same.candidates.iter().zip(same_picks) {
            if parts.len() == MAX_FRONT_PARTS || added == MAX_SAME_KEYS {
                break;
            }
            if c.english || has(&parts, &c.surface) {
                continue;
            }
            parts.push(front_part(count, c, pick));
            added += 1;
        }
    }
    // The longer ones first, as above.
    unlearned.sort_by_key(|(beyond, _)| !beyond);
    let mut added = 0;
    for (_, part) in unlearned {
        if added < MAX_UNLEARNED && !has(&parts, &part.surface) {
            parts.push(part);
            added += 1;
        }
    }
    // A front that had to be corrected tells the keys of the front hold the typo, so their
    // conversions as typed are what the user did not mean, as めこが for mekoga.
    if corrected {
        parts.retain(|p| p.corrected);
    }
    Ok(parts)
}

/// Leaves cuts through a word the first conversion already recognizes to the opened list.
/// The cut stays on the strip if a word in the new front or suffix removes an old boundary.
/// Check the suffix's first conversion only where a dictionary word could make that repair.
pub fn protect_words(
    decoder: &Decoder,
    keys: &[Keystroke],
    result: &DecodeResult,
    parts: &mut [FrontPart],
    mut suffix: impl FnMut(&[u16], &[Keystroke]) -> Result<DecodeResult, DecodeError>,
) {
    let Some(first) = result.top().filter(|c| !c.english && !c.corrected) else {
        return;
    };
    if parts.is_empty() {
        return;
    }
    let observed: Vec<char> = first
        .segments
        .iter()
        .flat_map(|s| s.observed.chars())
        .collect();
    let segments = spelled_out(decoder, &first.segments, &observed);
    let mut ends = Vec::with_capacity(segments.len() + 1);
    ends.push(0);
    for segment in &segments {
        ends.push(ends.last().unwrap() + segment.observed.chars().count());
    }
    let mut typed = None;
    for part in parts {
        let word = ends.partition_point(|&end| end <= part.keys) - 1;
        if part.corrected || word == segments.len() || ends[word] == part.keys {
            continue;
        }
        let segment = &segments[word];
        if !has_word(decoder, &segment.reading, &segment.surface) {
            continue;
        }
        let (kana, offsets) = typed.get_or_insert_with(|| {
            let mut offsets = vec![None; observed.len() + 1];
            let mut kana = String::new();
            offsets[0] = Some(0);
            for chunk in default_table()
                .compose(&observed.iter().collect::<String>(), true)
                .chunks
            {
                kana.push_str(&chunk.text);
                offsets[chunk.end] = Some(kana.len());
            }
            (kana, offsets)
        });
        let crosses = offsets[part.keys].is_some_and(|cut| {
            let left = offsets[ends[word]];
            let front_joins = part.pick.words.last().is_some_and(|last| {
                left.is_some_and(|left| left < cut && last.reading.len() > cut - left)
                    && kana[..cut].ends_with(&last.reading)
                    && has_word(decoder, &last.reading, &last.surface)
            });
            let later_ends = &ends[word + 2..];
            front_joins
                || (right_joins(decoder, kana, offsets, cut, later_ends)
                    && part.pick.words.last().is_some_and(|last| {
                        let right = decoder.left_ids(&last.reading, &last.surface);
                        suffix(&right, &keys[part.keys..]).is_ok_and(|result| {
                            result
                                .top()
                                .filter(|c| !c.corrected && !c.english)
                                .and_then(|c| c.segments.first())
                                .is_some_and(|first| {
                                    let end = part.keys + first.observed.chars().count();
                                    later_ends.binary_search(&end).is_ok()
                                        && has_word(decoder, &first.reading, &first.surface)
                                })
                        })
                    }))
        });
        part.list_only = !crosses;
    }
}

fn has_word(decoder: &Decoder, reading: &str, surface: &str) -> bool {
    decoder
        .lexicon()
        .lookup(reading)
        .any(|e| e.surface == surface)
}

/// The new first word of the suffix can consume material on both sides of the old boundary and
/// end at a later word end. A core content word is evidence that the cut repairs a segmentation.
fn right_joins(
    decoder: &Decoder,
    kana: &str,
    offsets: &[Option<usize>],
    cut: usize,
    ends: &[usize],
) -> bool {
    let lexicon = decoder.lexicon();
    let readings = lexicon.all();
    let mut at = readings.root();
    let mut start = cut;
    for end in ends.iter().filter_map(|&end| offsets[end]) {
        let Some(next) = readings.follow(at, &kana[start..end]) else {
            break;
        };
        if lexicon
            .entries_at(next)
            .any(|entry| entry.cost <= decoder.params().core_cost && pos(entry.lid) == Pos::Content)
        {
            return true;
        }
        at = next;
        start = end;
    }
    false
}

/// Whether learning had a hand in `candidate`: one of its segments is a learned entry.
fn learned(decoder: &Decoder, candidate: &Candidate) -> bool {
    decoder.learned().is_some_and(|l| {
        candidate
            .segments
            .iter()
            .any(|s| l.entry(&s.reading, &s.surface, s.lid, s.rid).is_some())
    })
}

/// `segments` with each learned entry among them spelled out into the words it was learned from,
/// over the keys each converts. A sentence once picked is one entry, and one segment, so without
/// this it offers no front, and a sentence learned wrong could not be fixed the way it went wrong.
/// An entry whose words do not each end where the keys compose a kana stays whole.
fn spelled_out(decoder: &Decoder, segments: &[Segment], observed: &[char]) -> Vec<Segment> {
    let Some(learned) = decoder.learned() else {
        return segments.to_vec();
    };
    let typed: String = observed.iter().collect();
    let chunks = default_table().compose(&typed, true).chunks;
    let mut out = Vec::new();
    let mut start = 0;
    for s in segments {
        let end = start + s.observed.chars().count();
        let words = learned
            .entry(&s.reading, &s.surface, s.lid, s.rid)
            .map(|e| &e.words[..])
            .filter(|w| w.len() > 1);
        match words.and_then(|w| split(w, &chunks, observed, start, end)) {
            Some(split) => out.extend(split),
            None => out.push(s.clone()),
        }
        start = end;
    }
    out
}

/// The segments of `words` over keys [start, end), each made of the composed kana it reads.
fn split(
    words: &[Word],
    chunks: &[crate::romaji::Chunk],
    observed: &[char],
    start: usize,
    end: usize,
) -> Option<Vec<Segment>> {
    let mut chunks = chunks
        .iter()
        .skip_while(|c| c.start < start)
        .take_while(|c| c.end <= end)
        .peekable();
    if chunks.peek()?.start != start {
        return None;
    }
    let mut out = Vec::new();
    let mut at = start;
    for w in words {
        let (mut reading, mut romaji, from) = (String::new(), String::new(), at);
        while reading.len() < w.reading.len() {
            let c = chunks.next()?;
            reading += &c.text;
            romaji += &c.romaji;
            at = c.end;
        }
        if reading != w.reading {
            return None;
        }
        out.push(Segment {
            surface: w.surface.clone(),
            reading,
            romaji,
            observed: observed[from..at].iter().collect(),
            edited: false,
            lid: w.lid,
            rid: w.rid,
        });
    }
    (at == end && chunks.next().is_none()).then_some(out)
}

fn front_part(keys: usize, c: &Candidate, pick: Pick) -> FrontPart {
    FrontPart {
        keys,
        surface: c.surface.clone(),
        reading: c.reading.clone(),
        corrected: c.corrected,
        pick,
        picked: true,
        list_only: false,
    }
}

/// The candidate whose first bunsetsu is the front: the first, unless it converts the keys as
/// typed and a correction costs less.
fn base(result: &DecodeResult) -> Option<&Candidate> {
    let first = result.candidates.first()?;
    if first.corrected {
        return Some(first);
    }
    Some(
        result
            .candidates
            .iter()
            .filter(|c| c.corrected && !c.english && c.cost < first.cost)
            .min_by_key(|c| c.cost)
            .unwrap_or(first),
    )
}

/// What to learn of a sentence fixed part by part, with whether it was picked over the first
/// candidate: `picks`, the front parts committed in turn and then the candidate the keys after
/// them were committed as, taken as one candidate of `keys`, typed after `left`.
///
/// It is learned as if it had been offered beside the decoder's candidates and picked there, so
/// its gap is what the whole sentence lacked to come first and sits on the whole sentence only.
/// A front part learned when it is chosen would put that gap on the part, which then takes over
/// every input with its reading: 降るので, picked from the keys after 今日は雨が, turned
/// 旗を振るので into 旗を降るので.
pub fn sentence_pick(
    decoder: &Decoder,
    left: &[u16],
    keys: &[Keystroke],
    picks: &[Pick],
) -> Result<(Pick, bool), DecodeError> {
    let words: Vec<Word> = picks.iter().flat_map(|p| p.words.iter().cloned()).collect();
    // The picks of a candidate with symbols after its letters are those of the letters, whose
    // keys then give the sentence its rivals.
    let symbols = literal::trailing_symbols(keys);
    let keys = if symbols < keys.len() {
        &keys[..keys.len() - symbols]
    } else {
        keys
    };
    let letters = picks.iter().any(|p| p.letters);
    if words.is_empty() {
        return Ok((
            Pick {
                gap: 0,
                words,
                letters,
            },
            false,
        ));
    }
    let mut result = decoder.decode_after(left, keys, true, STRIP)?;
    let surface: String = words.iter().map(|w| w.surface.as_str()).collect();
    let reading: String = words.iter().map(|w| w.reading.as_str()).collect();
    let found = result
        .candidates
        .iter()
        .position(|c| c.surface == surface && c.reading == reading);
    if found == Some(0) {
        return Ok((learning::picks(decoder, &result).swap_remove(0), false));
    }
    // Found further down, the sentence can be one learned before and since overtaken, as by
    // 鏡は雨が降るので… after a mistaken tap: its cost then has that learning taken off, so its
    // gap would be only what it lacks now, and learning keeps the larger of a gap and the one
    // learned before. Priced as its words, its gap is all it lacks to come first.
    let (corrected, channel) = if let Some(at) = found {
        let c = result.candidates.remove(at);
        (c.corrected, c.channel)
    } else {
        let corrected = result
            .baseline
            .as_ref()
            .is_some_and(|b| b.reading != reading);
        // A correction of this reading prices the same edits of the keys as the sentence would.
        let channel = if corrected {
            result
                .candidates
                .iter()
                .filter(|c| c.reading == reading)
                .map(|c| c.channel)
                .min_by(f64::total_cmp)
                .unwrap_or(0.0)
        } else {
            0.0
        };
        (corrected, channel)
    };
    let segments = words
        .iter()
        .map(|w| Segment {
            surface: w.surface.clone(),
            reading: w.reading.clone(),
            romaji: String::new(),
            observed: String::new(),
            edited: false,
            lid: w.lid,
            rid: w.rid,
        })
        .collect();
    result.candidates.push(Candidate {
        surface,
        reading,
        romaji: String::new(),
        cost: price(decoder, left, &words) + (decoder.params().scale * channel).round() as i64,
        channel,
        segments,
        corrected,
        english: false,
        tail_completion: false,
    });
    let mut pick = learning::picks(decoder, &result)
        .pop()
        .expect("a pick for each candidate");
    pick.words = words;
    pick.letters = letters;
    Ok((pick, true))
}

/// What `words` cost in a row as a sentence typed as they read after `left`, as the decoder
/// prices a candidate.
pub fn price(decoder: &Decoder, left: &[u16], words: &[Word]) -> i64 {
    let lexicon = decoder.lexicon();
    let (Some(first), Some(last)) = (words.first(), words.last()) else {
        return 0;
    };
    // BOS and EOS are id 0.
    let start: &[u16] = if decoder.params().left_context && !left.is_empty() {
        left
    } else {
        &[0]
    };
    let opening = start
        .iter()
        .map(|&id| i64::from(lexicon.transition(id, first.lid)))
        .min()
        .expect("at least one start id");
    let joins: i64 = words
        .windows(2)
        .map(|w| i64::from(lexicon.transition(w[0].rid, w[1].lid)))
        .sum();
    opening
        + words.iter().map(|w| w.cost).sum::<i64>()
        + joins
        + i64::from(lexicon.transition(last.rid, 0))
}

fn has(parts: &[FrontPart], surface: &str) -> bool {
    parts.iter().any(|p| p.surface == surface)
}

/// The rule learning splits a pick into bunsetsu by.
fn starts_bunsetsu(before: &Segment, segment: &Segment) -> bool {
    matches!(pos(segment.lid), Pos::Content | Pos::Prefix) && pos(before.rid) != Pos::Prefix
}

fn one_bunsetsu(segments: &[Segment]) -> bool {
    segments.windows(2).all(|w| !starts_bunsetsu(&w[0], &w[1]))
}
