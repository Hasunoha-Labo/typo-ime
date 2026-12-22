use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, Write};

use serde_json::json;
use typo_ime::english::English;
use typo_ime::front::{self, FrontPart};
use typo_ime::learning::{self, Memory, Pick};
use typo_ime::lexicon::Entry;
use typo_ime::romaji::default_table;
use typo_ime::{Candidate, DecodeResult, Decoder, DecoderParams, Lexicon, Segment, keystrokes};
use typo_ime_cli::data::{self, Edit, Result, Sample};
use typo_ime_cli::synth::{GenParams, Generator, Style};

const STRIP: usize = 8;
const DAY: u32 = 20_000;
const WORDS: usize = 3_000;
const PHRASES: &[(&str, &str)] = &[
    ("ありがとう", "ありがとう"),
    ("ありがとうございます", "ありがとうございます"),
    ("ありがとうございました", "ありがとうございました"),
    ("よろしく", "よろしく"),
    ("よろしくおねがいします", "よろしくお願いします"),
    ("よろしくおねがいいたします", "よろしくお願いいたします"),
    ("おつかれさま", "お疲れ様"),
    ("おつかれさまです", "お疲れ様です"),
    ("おつかれさまでした", "お疲れ様でした"),
    ("おはよう", "おはよう"),
    ("おはようございます", "おはようございます"),
    ("こんにちは", "こんにちは"),
    ("こんばんは", "こんばんは"),
    ("おやすみ", "おやすみ"),
    ("おやすみなさい", "おやすみなさい"),
    ("さようなら", "さようなら"),
    ("ただいま", "ただいま"),
    ("おかえり", "おかえり"),
    ("おかえりなさい", "おかえりなさい"),
    ("いただきます", "いただきます"),
    ("ごちそうさま", "ごちそうさま"),
    ("ごちそうさまでした", "ごちそうさまでした"),
    ("いってきます", "行ってきます"),
    ("いってらっしゃい", "行ってらっしゃい"),
    ("すみません", "すみません"),
    ("もうしわけありません", "申し訳ありません"),
    ("しつれいします", "失礼します"),
    ("おせわになっております", "お世話になっております"),
];

fn kana(ch: char) -> bool {
    ('ぁ'..='ゖ').contains(&ch) || ch == 'ー'
}

fn kanji(ch: char) -> bool {
    ('一'..='鿿').contains(&ch) || ch == '々'
}

struct Item {
    reading: String,
    preferred: String,
    keys: String,
    cost: Option<u16>,
}

fn romanize(generator: &Generator, reading: &str) -> Result<String> {
    generator.romanize(
        reading,
        &Style {
            kunrei: [false; 5],
            single_n: false,
            final_single_n: false,
            sokuon_ch: 't',
            small: 'x',
        },
    )
}

fn items(lexicon: &Lexicon, generator: &Generator, count: usize) -> Vec<Item> {
    let phrases: HashSet<&str> = PHRASES.iter().map(|&(reading, _)| reading).collect();
    let mut eligible = Vec::new();
    lexicon.for_each(
        &mut |reading: &str, entries: &mut dyn Iterator<Item = Entry<'_>>| {
            if !phrases.contains(reading)
                && reading.chars().count() >= 4
                && reading.chars().all(kana)
                && let Some(entry) = entries
                    .filter(|e| {
                        e.surface.chars().any(kana)
                            && e.surface.chars().all(|c| kana(c) || kanji(c))
                    })
                    .min_by_key(|e| (e.cost, e.surface))
            {
                eligible.push((entry.cost, reading.to_owned(), entry.surface.to_owned()));
            }
        },
    );
    eligible.sort_unstable();
    eligible
        .into_iter()
        .filter_map(|(cost, reading, preferred)| {
            let keys = romanize(generator, &reading).ok()?;
            Some(Item {
                reading,
                preferred,
                keys,
                cost: Some(cost),
            })
        })
        .take(count)
        .chain(PHRASES.iter().map(|&(reading, preferred)| Item {
            reading: reading.into(),
            preferred: preferred.into(),
            keys: romanize(generator, reading).expect("spellable set phrase"),
            cost: None,
        }))
        .collect()
}

fn decode(d: &Decoder, left: &[u16], keys: &str, final_: bool) -> DecodeResult {
    d.decode_after(left, &keystrokes(keys), final_, STRIP)
        .unwrap_or_else(|e| panic!("{keys}: {e:?}"))
}

fn learned(d: &Decoder, memory: &mut Memory, pick: &Pick, picked: bool) -> bool {
    memory.learn(pick, picked, d.lexicon().as_ref(), DAY)
}

fn in_memory(d: &Decoder, memory: &Memory, item: &Item) -> DecodeResult {
    decode(&d.with_learned(memory.learned()), &[], &item.keys, true)
}

fn dictionary_surface(d: &Decoder, reading: &str, surface: &str) -> bool {
    d.lexicon().lookup(reading).any(|e| e.surface == surface)
}

fn accepted(d: &Decoder, item: &Item, surface: &str) -> bool {
    dictionary_surface(d, &item.reading, surface)
        || surface == item.preferred
        || surface == item.reading
}

fn wrong_split(d: &Decoder, item: &Item, segments: usize, reading: &str, surface: &str) -> bool {
    segments > 1
        && reading == item.reading
        && surface.chars().any(kanji)
        && !accepted(d, item, surface)
}

fn boundaries(reading: &str) -> impl Iterator<Item = usize> {
    reading.char_indices().skip(1).map(|(i, _)| i)
}

fn break_keys(item: &Item, left: &str, right: &str) -> Option<usize> {
    let table = default_table();
    table
        .compose(&item.keys, true)
        .chunks
        .into_iter()
        .find_map(|c| {
            let (a, b) = item.keys.split_at(c.end);
            (table.compose(a, true).display() == left && table.compose(b, true).display() == right)
                .then_some(c.end)
        })
}

fn last_ids(d: &Decoder, pick: &Pick) -> Vec<u16> {
    pick.words
        .last()
        .map_or_else(Vec::new, |w| d.left_ids(&w.reading, &w.surface))
}

fn names(words: &[Segment]) -> Vec<&str> {
    words.iter().map(|s| s.surface.as_str()).collect()
}

fn emit(out: &mut impl Write, value: serde_json::Value) -> Result<()> {
    writeln!(out, "{value}")?;
    Ok(())
}

fn surface(result: &DecodeResult) -> &str {
    result.commit_text()
}

struct Pair {
    surface: String,
    reading: String,
    picks: Vec<Pick>,
}

fn pair(first: &DecodeResult, second: &DecodeResult, first_pick: Pick, d: &Decoder) -> Pair {
    let mut picks = vec![first_pick];
    if second.top().is_some() {
        picks.push(learning::picks(d, second).swap_remove(0));
    }
    Pair {
        surface: format!("{}{}", surface(first), surface(second)),
        reading: first
            .top()
            .map_or(&first.preedit, |c| &c.reading)
            .to_owned()
            + second.top().map_or(&second.preedit, |c| &c.reading),
        picks,
    }
}

fn fronts(d: &Decoder, item: &Item, full: &DecodeResult) -> Vec<FrontPart> {
    let keys = keystrokes(&item.keys);
    front::front_parts(d, &keys, full, false, |keys| d.decode(keys, true, STRIP))
        .expect("front parts")
}

fn join(
    d: &Decoder,
    item: &Item,
    pair: &Pair,
    out: &mut impl Write,
    at: usize,
    route: &str,
) -> Result<()> {
    let (pick, picked) =
        front::sentence_pick(d, &[], &keystrokes(&item.keys), &pair.picks).expect("join pick");
    let mut memory = Memory::new();
    let changed = learned(d, &mut memory, &pick, picked);
    let after = in_memory(d, &memory, item);
    let mut components = Memory::new();
    for part in &pair.picks {
        learned(d, &mut components, part, true);
    }
    let by_parts = in_memory(d, &components, item);
    let top = surface(&after) == pair.surface;
    let bonus = changed
        .then(|| {
            let d = d.with_learned(memory.learned());
            let left = pick.words.first().unwrap().lid;
            let right = pick.words.last().unwrap().rid;
            d.learned()
                .and_then(|l| l.entry(&item.reading, &pair.surface, left, right))
                .map(|e| {
                    let lexicon = d.lexicon();
                    front::price(&d, &[], &e.words)
                        - i64::from(lexicon.transition(0, e.lid))
                        - i64::from(lexicon.transition(e.rid, 0))
                        - e.cost
                })
        })
        .flatten();
    let mut repair = None;
    if top {
        for attempt in 1..=8 {
            let current = d.with_learned(memory.learned());
            let result = decode(&current, &[], &item.keys, true);
            if accepted(d, item, surface(&result)) {
                repair = Some(attempt - 1);
                break;
            }
            let lesson = result
                .candidates
                .iter()
                .zip(learning::picks(&current, &result))
                .find(|(c, _)| c.reading == item.reading && accepted(d, item, &c.surface))
                .map(|(_, p)| p)
                .or_else(|| {
                    result
                        .top()
                        .and_then(|_| learning::text_gap(&current, &result))
                        .map(|gap| learning::text_pick(&current, &item.reading, &item.reading, gap))
                });
            if !lesson.is_some_and(|p| learned(d, &mut memory, &p, true)) {
                break;
            }
        }
        if repair.is_none() && accepted(d, item, surface(&in_memory(d, &memory, item))) {
            repair = Some(8);
        }
    }
    emit(
        out,
        json!({
            "type": "learn", "route": route, "reading": item.reading, "keys": item.keys,
            "target": item.preferred, "cut": at, "split": pair.surface, "after": surface(&after),
            "picked": picked, "changed": changed, "top": top, "gap": pick.gap, "bonus": bonus,
            "components_top": surface(&by_parts) == pair.surface, "components_after": surface(&by_parts),
            "repair": repair,
            "protected": after.candidates.iter().any(|c| dictionary_surface(d, &item.reading, &c.surface)
                && c.reading == item.reading),
            "part_surfaces": pick.words.iter().map(|w| &w.surface).collect::<Vec<_>>(),
        }),
    )
}

fn measure_words(d: &Decoder, count: usize, out: &mut impl Write) -> Result<()> {
    let generator = Generator::new(GenParams::default());
    let mut unscoped = HashMap::new();
    for (index, item) in items(d.lexicon(), &generator, count)
        .into_iter()
        .enumerate()
    {
        if index.is_multiple_of(250) {
            eprintln!("words {index}");
        }
        let full = decode(d, &[], &item.keys, true);
        let partial = decode(d, &[], &item.keys, false);
        let parts = fronts(d, &item, &partial);
        let partial = if partial.pending == "n" {
            &full
        } else {
            &partial
        };
        for (mode, result) in [("enter", &full), ("strip", partial)] {
            let Some(top) = result.top() else { continue };
            let exact = result
                .candidates
                .iter()
                .filter(|c| {
                    c.reading == item.reading && dictionary_surface(d, &item.reading, &c.surface)
                })
                .min_by_key(|c| c.cost);
            emit(
                out,
                json!({
                    "type": "word", "mode": mode, "reading": item.reading, "target": item.preferred,
                    "keys": item.keys, "lex_cost": item.cost, "surface": top.surface,
                    "segments": names(&top.segments), "actual_reading": top.reading,
                    "bad": wrong_split(d, &item, top.segments.len(), &top.reading, &top.surface),
                    "exact": exact.map(|c| &c.surface), "gap": exact.map(|c| c.cost - top.cost),
                    "dictionary": d.lexicon().lookup(&item.reading).next().is_some(),
                    "alternate_split": result.candidates.iter().skip(1).find(|c| {
                        wrong_split(d, &item, c.segments.len(), &c.reading, &c.surface)
                    }).map(|c| &c.surface),
                }),
            )?;
        }
        for byte in boundaries(&item.reading) {
            let (a, b) = item.reading.split_at(byte);
            let at = a.chars().count();
            let cut = break_keys(&item, a, b);
            let (ak, bk) = if let Some(cut) = cut {
                let (ak, bk) = item.keys.split_at(cut);
                (ak.to_owned(), bk.to_owned())
            } else {
                let (Ok(ak), Ok(bk)) = (romanize(&generator, a), romanize(&generator, b)) else {
                    emit(
                        out,
                        json!({"type": "unspellable-cut", "reading": item.reading, "cut": at}),
                    )?;
                    continue;
                };
                (ak, bk)
            };
            let first = unscoped
                .entry(ak.clone())
                .or_insert_with(|| decode(d, &[], &ak, true))
                .clone();
            let raw_tail = unscoped
                .entry(bk.clone())
                .or_insert_with(|| decode(d, &[], &bk, true))
                .clone();
            let first_picks = learning::picks(d, &first);
            let first_pick = first_picks.first().cloned().unwrap_or(Pick {
                gap: 0,
                words: vec![],
                letters: false,
            });
            let left = last_ids(d, &first_pick);
            let tail = decode(d, &left, &bk, true);
            let split = pair(&first, &tail, first_pick.clone(), d);
            let host_mark = default_table().compose(&ak, false).display();
            let host_text = format!("{host_mark}{}", surface(&raw_tail));
            let host_reading =
                host_mark.clone() + raw_tail.top().map_or(&raw_tail.preedit, |c| &c.reading);
            let intervening_text = pair(&first, &raw_tail, first_pick, d);
            // Space selects the first full strip candidate. Complete kana has the final order,
            // but a final pending n also uses the final candidates at the C boundary.
            let space_keys = default_table().compose(&ak, false);
            let space = if space_keys.pending == "n" {
                first.clone()
            } else {
                decode(d, &[], &ak, false)
            };
            let space_pick = learning::picks(d, &space).into_iter().next();
            let space_tail = space_pick
                .as_ref()
                .map(|p| last_ids(d, p))
                .filter(|ids| *ids != left)
                .map(|ids| decode(d, &ids, &bk, true));
            let space =
                space_pick.map(|p| pair(&space, space_tail.as_ref().unwrap_or(&tail), p, d));
            let mut routes = vec![
                (
                    "enter",
                    Some((
                        split.surface.clone(),
                        split.reading.clone(),
                        2,
                        split
                            .picks
                            .iter()
                            .map(|p| {
                                p.words
                                    .iter()
                                    .map(|w| w.surface.as_str())
                                    .collect::<String>()
                            })
                            .collect::<Vec<_>>(),
                    )),
                ),
                (
                    "space-then-key",
                    space.map(|p| (p.surface, p.reading, 2, Vec::new())),
                ),
                (
                    "host-leaves-mark",
                    Some((
                        host_text,
                        host_reading,
                        2,
                        vec![host_mark, surface(&raw_tail).into()],
                    )),
                ),
                (
                    "insert-after-commit",
                    Some((
                        intervening_text.surface,
                        intervening_text.reading,
                        2,
                        vec![surface(&first).into(), surface(&raw_tail).into()],
                    )),
                ),
                (
                    "host-discards-mark",
                    Some((
                        surface(&raw_tail).into(),
                        raw_tail
                            .top()
                            .map_or(raw_tail.preedit.clone(), |c| c.reading.clone()),
                        1,
                        Vec::new(),
                    )),
                ),
            ];
            for (route, separator) in [("symbol", "。"), ("digit", "2")] {
                let result = decode(d, &[], &format!("{ak}{separator}{bk}"), true);
                routes.push((
                    route,
                    result.top().map(|c| {
                        (
                            c.surface.replacen(separator, "", 1),
                            c.reading.replacen(separator, "", 1),
                            c.segments
                                .iter()
                                .filter(|s| s.observed != separator)
                                .count(),
                            names(&c.segments).into_iter().map(str::to_owned).collect(),
                        )
                    }),
                ));
            }
            let chosen = cut.and_then(|cut| parts.iter().find(|p| p.keys == cut));
            let front_pair = chosen.map(|part| {
                let rest = decode(d, &last_ids(d, &part.pick), &bk, true);
                let tail_pick = learning::picks(d, &rest).into_iter().next();
                let combined = Pair {
                    surface: part.surface.clone() + surface(&rest),
                    reading: part.reading.clone()
                        + rest.top().map_or(&rest.preedit, |c| &c.reading),
                    picks: std::iter::once(part.pick.clone())
                        .chain(tail_pick)
                        .collect(),
                };
                let shown = vec![part.surface.clone(), surface(&rest).into()];
                (combined, shown)
            });
            routes.push((
                "front",
                front_pair
                    .as_ref()
                    .map(|(p, names)| (p.surface.clone(), p.reading.clone(), 2, names.clone())),
            ));
            for (route, output) in routes {
                let bad = output.as_ref().is_some_and(|(text, reading, segments, _)| {
                    wrong_split(d, &item, *segments, reading, text)
                });
                emit(
                    out,
                    json!({
                        "type": "cut", "route": route, "reading": item.reading, "keys": item.keys,
                        "target": item.preferred, "cut": at, "head": ak, "tail": bk,
                        "key_boundary": cut, "available": output.is_some(), "bad": bad,
                        "surface": output.as_ref().map(|(s, _, _, _)| s),
                        "actual_reading": output.as_ref().map(|(_, r, _, _)| r),
                        "segments": output.as_ref().map(|(_, _, _, s)| s),
                    }),
                )?;
                if bad
                    && route == "front"
                    && let Some((p, _)) = &front_pair
                {
                    join(d, &item, p, out, at, "front")?;
                }
                if bad && route == "enter" {
                    join(d, &item, &split, out, at, "hypothetical-join")?;
                }
            }
        }
    }
    Ok(())
}

fn measure_routes(d: &Decoder, count: usize, policy: bool, out: &mut impl Write) -> Result<()> {
    let generator = Generator::new(GenParams::default());
    let table = default_table();
    for (index, item) in items(d.lexicon(), &generator, count)
        .into_iter()
        .enumerate()
    {
        if index.is_multiple_of(250) {
            eprintln!("routes {index}");
        }
        if !policy {
            let strip = decode(d, &[], &item.keys, false);
            let strip = if strip.pending == "n" {
                decode(d, &[], &item.keys, true)
            } else {
                strip
            };
            if let Some((candidate, pick)) = strip
                .candidates
                .iter()
                .zip(learning::picks(d, &strip))
                .skip(1)
                .find(|(c, _)| wrong_split(d, &item, c.segments.len(), &c.reading, &c.surface))
            {
                let mut memory = Memory::new();
                let changed = learned(d, &mut memory, &pick, true);
                let result = in_memory(d, &memory, &item);
                emit(
                    out,
                    json!({
                        "type": "strip-pick", "reading": item.reading, "target": item.preferred,
                        "keys": item.keys, "split": candidate.surface, "pre": surface(&strip),
                        "after": surface(&result), "top": surface(&result) == candidate.surface,
                        "changed": changed, "gap": pick.gap,
                    }),
                )?;
            }
            for cut in boundaries(&item.reading) {
                let (a, b) = item.reading.split_at(cut);
                let Some(before) = a.strip_suffix('っ') else {
                    continue;
                };
                let (Ok(old), Ok(tail)) = (romanize(&generator, before), romanize(&generator, b))
                else {
                    continue;
                };
                let extra = if tail.starts_with('t') { "kke" } else { "tte" };
                let first = old + extra;
                let body = table.compose(&first, false);
                let Some(last) = body.chunks.last() else {
                    continue;
                };
                let old_keys = &first[..last.start];
                if body.chunks[..body.chunks.len() - 1]
                    .iter()
                    .map(|c| c.text.as_str())
                    .collect::<String>()
                    != a
                    || table.compose(old_keys, false).display() == a
                    || table
                        .compose(&format!("{old_keys}{}", &tail[..1]), false)
                        .display()
                        .starts_with(a)
                {
                    continue;
                }
                let result = decode(d, &[], &tail, true);
                let reading = a.to_owned() + result.top().map_or(&result.preedit, |c| &c.reading);
                let text = a.to_owned() + surface(&result);
                emit(
                    out,
                    json!({
                        "type": "held-cut", "reading": item.reading, "keys": item.keys,
                        "target": item.preferred, "cut": a.chars().count(),
                        "head": first, "tail": tail, "surface": text,
                        "bad": wrong_split(d, &item, 2, &reading, &text),
                    }),
                )?;
            }
        }

        // To set rest=true as the keyboard does, require both actual front choices before the word.
        let full = format!("kyouhaamega{}", item.keys);
        let mut keys = keystrokes(&full);
        let mut left = Vec::new();
        let mut anchors = Vec::new();
        let mut anchor_on_strip = true;
        for expected in ["今日は", "雨が"] {
            let Ok(result) = d.decode_after(&left, &keys, false, STRIP) else {
                break;
            };
            let mut parts = front::front_parts(d, &keys, &result, !anchors.is_empty(), |keys| {
                d.decode_after(&left, keys, true, STRIP)
            })
            .expect("anchor front parts");
            if policy {
                let finished_n = (result.pending == "n").then(|| {
                    d.decode_after(&left, &keys, true, STRIP)
                        .expect("terminal n of anchor")
                });
                front::protect_words(
                    d,
                    &keys,
                    finished_n.as_ref().unwrap_or(&result),
                    &mut parts,
                    |left, keys| d.decode_after(left, keys, true, STRIP),
                );
            }
            let Some(part) = parts.into_iter().find(|p| p.surface == expected) else {
                break;
            };
            anchor_on_strip &= !part.list_only;
            left = last_ids(d, &part.pick);
            keys.drain(..part.keys);
            anchors.push(part.pick);
        }
        let reached = anchors.len() == 2 && keys.iter().map(|k| k.key).eq(item.keys.chars());
        emit(
            out,
            json!({"type": "rest-reached", "reading": item.reading, "reached": reached,
                "anchor_on_strip": anchor_on_strip}),
        )?;
        if !reached {
            continue;
        }
        let strip = d
            .decode_after(&left, &keys, false, STRIP)
            .expect("remaining word");
        let mut parts = front::front_parts(d, &keys, &strip, true, |keys| {
            d.decode_after(&left, keys, true, STRIP)
        })
        .expect("remaining front parts");
        let finished_n = (policy && strip.pending == "n").then(|| {
            d.decode_after(&left, &keys, true, STRIP)
                .expect("terminal n of remainder")
        });
        let displayed = finished_n.as_ref().unwrap_or(&strip);
        if policy {
            front::protect_words(d, &keys, displayed, &mut parts, |left, keys| {
                d.decode_after(left, keys, true, STRIP)
            });
        }
        let mut seen = HashSet::new();
        let mut shown = HashSet::new();
        for part in parts {
            let (head_keys, tail_keys) = item.keys.split_at(part.keys);
            let a = table.compose(head_keys, true).display();
            let b = table.compose(tail_keys, true).display();
            if format!("{a}{b}") != item.reading {
                continue;
            }
            let old_first = seen.insert(a.chars().count());
            if !policy && !old_first {
                continue;
            }
            let new_first = anchor_on_strip && !part.list_only && shown.insert(a.chars().count());
            let cut_of = displayed
                .top()
                .and_then(|top| {
                    let mut at = 0;
                    top.segments
                        .iter()
                        .find(|s| {
                            let start = at;
                            at += s.observed.chars().count();
                            start < part.keys && part.keys < at
                        })
                        .map(|s| {
                            if top.corrected || part.corrected {
                                "corrected"
                            } else if dictionary_surface(d, &s.reading, &s.surface) {
                                "dictionary_word"
                            } else {
                                "unregistered"
                            }
                        })
                })
                .unwrap_or("boundary");
            let part_surface = part.surface.clone();
            let list_only = part.list_only;
            let final_tail = decode(d, &last_ids(d, &part.pick), tail_keys, true);
            let text = part.surface.clone() + surface(&final_tail);
            let reading =
                part.reading.clone() + final_tail.top().map_or(&final_tail.preedit, |c| &c.reading);
            let bad = wrong_split(d, &item, 2, &reading, &text);
            let (changed, top_alone, top_full, gap) = if bad && (old_first || new_first) {
                let mut lesson = anchors.clone();
                lesson.push(part.pick);
                if let Some(pick) = learning::picks(d, &final_tail).into_iter().next() {
                    lesson.push(pick);
                }
                let (pick, picked) = front::sentence_pick(d, &[], &keystrokes(&full), &lesson)
                    .expect("whole anchored lesson");
                let mut memory = Memory::new();
                let changed = learned(d, &mut memory, &pick, picked);
                let personalized = d.with_learned(memory.learned());
                (
                    changed,
                    surface(&decode(&personalized, &[], &item.keys, true)) == text,
                    surface(&decode(&personalized, &[], &full, true))
                        == format!("今日は雨が{text}"),
                    Some(pick.gap),
                )
            } else {
                (false, false, false, None)
            };
            emit(
                out,
                json!({
                    "type": "rest-cut", "reading": item.reading, "keys": item.keys,
                    "target": item.preferred, "full_keys": full, "cut": a.chars().count(),
                    "head": head_keys, "tail": tail_keys, "surface": text, "bad": bad,
                    "front": part_surface, "list_only": list_only, "old_first": old_first,
                    "new_first": new_first, "anchor_on_strip": anchor_on_strip,
                    "plain": displayed.commit_text(), "tail_surface": final_tail.commit_text(), "cut_of": cut_of,
                    "changed": changed, "top_alone": top_alone, "top_full": top_full,
                    "gap": gap,
                }),
            )?;
        }
    }
    Ok(())
}

/// An edit can make a boundary ambiguous (e.g. the two sides of a deleted key).
/// Keep only observed boundaries that identify one position in the intended keys.
fn intended_offsets(intended: &str, typed: &str, edits: &[Edit]) -> Vec<Option<usize>> {
    let mut map = vec![None; typed.len() + 1];
    let mut old = 0;
    let mut new = 0;
    for edit in edits {
        let unchanged = edit.pos - old;
        for i in 0..=unchanged {
            map[new + i] = Some(old + i);
        }
        old = edit.pos + edit.intended.len();
        new += unchanged + edit.typed.len();
    }
    for i in 0..=intended.len() - old {
        map[new + i] = Some(old + i);
    }
    for edit in edits.iter().filter(|e| e.typed.is_empty()) {
        if let Some(position) = map
            .iter_mut()
            .find(|position| **position == Some(edit.pos + edit.intended.len()))
        {
            *position = None;
        }
    }
    map
}

fn word_splits(
    gold: &Candidate,
    actual: &Candidate,
    intended: &str,
    typed: &str,
    edits: &[Edit],
) -> Vec<(String, String, String, bool)> {
    let same_reading = gold.reading == actual.reading;
    let mapped = intended_offsets(intended, typed, edits);
    let table = default_table();
    let mut kana_to_key = BTreeMap::from([(0, 0)]);
    let mut kana = 0;
    for chunk in table.compose(intended, true).chunks {
        kana += chunk.text.len();
        kana_to_key.insert(kana, chunk.end);
    }
    let mut end = 0;
    let actual: BTreeMap<_, _> = actual
        .segments
        .iter()
        .filter_map(|s| {
            let start = end;
            let (from, to) = if same_reading {
                end += s.reading.len();
                (Some(start), Some(end))
            } else {
                end += s.observed.len();
                (
                    mapped.get(start).copied().flatten(),
                    mapped.get(end).copied().flatten(),
                )
            };
            Some((from?, (to, s.surface.as_str())))
        })
        .collect();
    let mut at = 0;
    let mut errors = Vec::new();
    for word in &gold.segments {
        let from = at;
        at += word.reading.len();
        let span = if same_reading {
            Some((from, at))
        } else {
            kana_to_key
                .get(&from)
                .copied()
                .zip(kana_to_key.get(&at).copied())
        };
        let Some((from, to)) = span else { continue };
        if !actual.contains_key(&from) {
            continue;
        }
        let pieces: Vec<_> = actual
            .range(from..to)
            .map(|(&start, &(end, text))| (start, end, text))
            .collect();
        if pieces.len() < 2
            || pieces.last().is_none_or(|p| p.1 != Some(to))
            || !pieces.windows(2).all(|p| p[0].1 == Some(p[1].0))
        {
            continue;
        }
        let text: String = pieces.into_iter().map(|p| p.2).collect();
        if text != word.surface {
            errors.push((
                word.reading.clone(),
                word.surface.clone(),
                text.clone(),
                text.chars().any(kanji),
            ));
        }
    }
    errors
}

fn measure_sentences(d: &Decoder, out: &mut impl Write) -> Result<()> {
    let root = data::root();
    let mut gold: HashMap<(String, String), Option<Candidate>> = HashMap::new();
    for sample in data::load_samples(&data::synthetic_path(&root), "dev")? {
        let Sample {
            id,
            sentence,
            surface,
            reading,
            intended,
            typed,
            kind,
            keys,
            edits,
            ..
        } = sample;
        let truth = gold
            .entry((sentence.clone(), intended.clone()))
            .or_insert_with(|| {
                let result = d
                    .decode(&keystrokes(&intended), true, 64)
                    .expect("gold search");
                result
                    .candidates
                    .into_iter()
                    .chain(result.baseline)
                    .find(|c| c.reading == reading && c.surface == surface)
            });
        let result = d.decode(&keys, true, STRIP).expect("sample decode");
        let actual = result.top();
        let errors = truth
            .as_ref()
            .zip(actual)
            .map(|(gold, actual)| word_splits(gold, actual, &intended, &typed, &edits));
        emit(
            out,
            json!({
                "type": "sentence", "id": id, "sentence": sentence, "mode": kind,
                "intended": intended, "typed": typed, "target": surface, "reading": reading,
                "gold": truth.as_ref().map(|c| names(&c.segments)), "n_edits": edits.len(),
                "surface": actual.map(|c| &c.surface), "actual_reading": actual.map(|c| &c.reading),
                "segments": actual.map(|c| names(&c.segments)), "errors": errors,
            }),
        )?;
    }
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_else(|| "all".into());
    let count = args.next().map_or(Ok(WORDS), |s| s.parse())?;
    if !["all", "words", "dev", "routes", "front-policy"].contains(&mode.as_str())
        || args.next().is_some()
    {
        return Err(
            "usage: word_splits [all|words|dev|routes|front-policy] [dictionary sample size]"
                .into(),
        );
    }
    let root = data::root();
    let english = data::english_dir(&root);
    let english = English::open(
        &english.join(data::ENGLISH_WORDS),
        &english.join(data::ENGLISH_LETTERS_WITHIN),
    )?;
    let decoder = Decoder::new(
        data::open_lexicon(&root)?.into(),
        DecoderParams {
            left_context: true,
            ..DecoderParams::default()
        },
    )
    .with_english(Some(english.into()));
    let mut out = io::BufWriter::new(io::stdout().lock());
    if mode == "all" || mode == "words" {
        measure_words(&decoder, count, &mut out)?;
    }
    if mode == "all" || mode == "dev" {
        measure_sentences(&decoder, &mut out)?;
    }
    if mode == "routes" || mode == "front-policy" {
        measure_routes(&decoder, count, mode == "front-policy", &mut out)?;
    }
    out.flush()?;
    Ok(())
}
