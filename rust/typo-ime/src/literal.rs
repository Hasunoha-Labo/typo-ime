//! Keys from the number and symbol pages. They go into a composition as they are typed, like the
//! built-in Japanese keyboard's, and convert with the kana around them; the channel never reads
//! one as a mistyped letter, and no correction moves, drops or replaces one.

use crate::romaji::is_key_char;
use crate::types::{Candidate, DecodeResult, Keystroke, Segment};

/// The number page's hyphen. The letter page's ー key is `-`, which the romaji table reads as ー,
/// while this one stays a hyphen as the built-in keyboard keeps it.
pub const HYPHEN: char = '\u{2010}';

/// Mozc's 名詞,数,アラビア数字 (data/mozc/id.def), which counters such as 時 and 円 follow.
pub const NUMBER_ID: u16 = 2044;
/// Mozc's 記号,一般.
pub const SYMBOL_ID: u16 = 2644;
const OPENING_ID: u16 = 2656;
const CLOSING_ID: u16 = 2655;
const PERIOD_ID: u16 = 2652;
const COMMA_ID: u16 = 2658;
const EXCLAMATION_ID: u16 = 2645;
const QUESTION_ID: u16 = 2648;

/// What a number or a symbol costs as a word. Every path crosses it, so it only sets how much
/// the forms other than the typed one cost on top.
pub const WORD_COST: i64 = 2000;

/// A key typed as it is: anything that is not a key of the letter layer.
pub fn is_literal(key: char) -> bool {
    !is_key_char(key) && !key.is_whitespace() && !key.is_control()
}

/// The text a literal key puts in the composition.
pub fn text(key: char) -> char {
    if key == HYPHEN { '-' } else { key }
}

/// A deliberately capitalized run keeps subsequent letters and either hyphen literal.
pub fn latin_keys(keys: impl Iterator<Item = char>) -> impl Iterator<Item = bool> {
    keys.scan(false, |latin, key| {
        *latin = key.is_ascii_uppercase() || (*latin && continues_latin(key));
        Some(*latin)
    })
}

pub(crate) fn continues_latin(key: char) -> bool {
    key.is_ascii_alphabetic() || matches!(key, '-' | HYPHEN)
}

pub(crate) fn starts_latin(keys: &str) -> bool {
    keys.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
}

pub fn is_digit(key: char) -> bool {
    key.is_ascii_digit()
}

/// Whether a surface shows a number in any form Unicode counts as one: 2, ２, ②, Ⅱ or 〇.
pub fn shows_number(surface: &str) -> bool {
    surface.chars().any(char::is_numeric)
}

/// Whether a word of `c` read from letters alone shows a number, as 2位 for にい does.
pub fn letters_show_number(c: &Candidate) -> bool {
    c.segments
        .iter()
        .any(|s| !s.observed.chars().any(is_literal) && shows_number(&s.surface))
}

/// Whether `c` holds a typed digit and shows a number none of its digit keys typed: beside a
/// digit the user typed, the numbers shown are exactly the digits typed. A symbol alone changes
/// nothing, so にかい！ still reads 2階！ as にかい reads 2階.
pub fn adds_number(c: &Candidate) -> bool {
    c.segments.iter().any(|s| s.observed.chars().any(is_digit)) && letters_show_number(c)
}

/// The part-of-speech id of a symbol, so 、 and 。 connect as Mozc's punctuation does.
pub fn symbol_id(key: char) -> u16 {
    match text(key) {
        '、' | ',' | '，' => COMMA_ID,
        '。' | '.' | '．' => PERIOD_ID,
        '！' | '!' => EXCLAMATION_ID,
        '？' | '?' => QUESTION_ID,
        '(' | '「' | '[' | '{' | '<' | '『' | '（' | '【' => OPENING_ID,
        ')' | '」' | ']' | '}' | '>' | '』' | '）' | '】' => CLOSING_ID,
        _ => SYMBOL_ID,
    }
}

/// How many of the last keys are symbols, the literals other than digits. Symbols typed after
/// letters stay out of the search and follow every conversion of the letters as typed, as the
/// built-in keyboard converts すごい！ to すごい！, 凄い！ and スゴイ！: through the search, every
/// path would cross the symbol's one node and the beam there would cut the strip short.
pub fn trailing_symbols(keys: &[Keystroke]) -> usize {
    keys.iter()
        .rev()
        .take_while(|k| is_literal(k.key) && !is_digit(k.key) && !k.key.is_ascii_uppercase())
        .count()
}

/// The segments of symbols as typed, each a word of its own.
pub fn symbol_segments(keys: &[Keystroke]) -> Vec<Segment> {
    keys.iter()
        .map(|k| {
            let text = text(k.key).to_string();
            Segment {
                surface: text.clone(),
                reading: text,
                romaji: k.key.to_string(),
                observed: k.key.to_string(),
                edited: false,
                lid: symbol_id(k.key),
                rid: symbol_id(k.key),
            }
        })
        .collect()
}

pub fn append_symbols(c: &mut Candidate, symbols: &[Segment]) {
    for s in symbols {
        c.surface.push_str(&s.surface);
        c.reading.push_str(&s.reading);
        c.romaji.push_str(&s.romaji);
        c.segments.push(s.clone());
    }
}

/// The segments of the symbols typed after the letters of `c`; empty when nothing follows
/// letters.
pub fn symbols_after_letters(c: &Candidate) -> &[Segment] {
    let count = c
        .segments
        .iter()
        .rev()
        .take_while(|s| {
            let mut keys = s.observed.chars();
            keys.next()
                .is_some_and(|k| is_literal(k) && !is_digit(k) && !k.is_ascii_uppercase())
                && keys.next().is_none()
        })
        .count();
    if count == c.segments.len() {
        return &[];
    }
    &c.segments[c.segments.len() - count..]
}

/// `result` as the decode of the letters alone, without the symbols typed after them, and those
/// symbols; None when nothing follows letters.
pub fn split_symbols(result: &DecodeResult) -> Option<(DecodeResult, Vec<Segment>)> {
    let first = result.candidates.first().or(result.baseline.as_ref())?;
    let symbols = symbols_after_letters(first).to_vec();
    if symbols.is_empty() {
        return None;
    }
    let count = symbols.len();
    let strip = |c: &Candidate| -> Option<Candidate> {
        let at = c.segments.len().checked_sub(count)?;
        if c.segments[at..] != symbols[..] {
            return None;
        }
        let text: String = symbols.iter().map(|s| s.surface.as_str()).collect();
        let keys: String = symbols.iter().map(|s| s.romaji.as_str()).collect();
        Some(Candidate {
            surface: c.surface.strip_suffix(&text)?.to_owned(),
            reading: c.reading.strip_suffix(&text)?.to_owned(),
            romaji: c.romaji.strip_suffix(&keys)?.to_owned(),
            segments: c.segments[..at].to_vec(),
            ..c.clone()
        })
    };
    let text: String = symbols.iter().map(|s| s.surface.as_str()).collect();
    let letters = DecodeResult {
        preedit: result.preedit.strip_suffix(&text)?.to_owned(),
        pending: result.pending.clone(),
        baseline: match &result.baseline {
            Some(b) => Some(strip(b)?),
            None => None,
        },
        candidates: result.candidates.iter().map(strip).collect::<Option<_>>()?,
        auto_apply: result.auto_apply,
        tail_rival_gap: result.tail_rival_gap,
    };
    Some((letters, symbols))
}

/// The forms of a run of digits, the typed one first, each with what it costs over the first.
/// Inside a sentence they are those the built-in keyboard offers there: full width and kanji.
/// Alone they add commas, a time, a date and circled numbers.
pub fn number_forms(digits: &str, alone: bool) -> Vec<(String, i64)> {
    let full: String = digits.chars().map(full_width).collect();
    let mut forms = vec![digits.to_owned(), full];
    let value = digits.parse::<u64>().ok();
    let leading_zero = digits.len() > 1 && digits.starts_with('0');
    if alone {
        if digits.len() >= 4 && !leading_zero {
            let grouped = grouped(digits);
            forms.push(grouped.chars().map(full_width).collect());
            forms.insert(2, grouped);
        }
        if let Some((hours, minutes)) = time(digits) {
            forms.push(format!("{hours}:{minutes}"));
            forms.push(format!("{hours}時{minutes}分"));
        }
        if let Some((month, day)) = date(digits) {
            forms.push(format!("{month}/{day}"));
            forms.push(format!("{month}月{day}日"));
        }
    }
    forms.push(digits.chars().map(kanji_digit).collect());
    if !leading_zero && let Some(value) = value {
        forms.push(kanji_number(value));
    }
    if alone && let Some(n @ 1..=20) = value.filter(|_| !leading_zero) {
        let n = n as u32;
        forms.extend(char::from_u32(0x2474 + n - 1).map(String::from));
        forms.extend(char::from_u32(0x2460 + n - 1).map(String::from));
    }
    priced(forms, if alone { ALONE_STEP } else { SENTENCE_STEPS })
}

/// The forms of a symbol: the typed one, and alone its other widths and the symbols it is often
/// meant as, as the built-in keyboard offers them.
pub fn symbol_forms(key: char, alone: bool) -> Vec<(String, i64)> {
    let typed = text(key);
    let mut forms = vec![typed.to_string()];
    if alone {
        let other_width = match typed {
            '!'..='~' => char::from_u32(typed as u32 - 0x21 + 0xFF01),
            '！'..='～' => char::from_u32(typed as u32 - 0xFF01 + 0x21),
            '¥' => Some('￥'),
            _ => None,
        };
        forms.extend(other_width.map(String::from));
        forms.extend(variants(typed).iter().map(|s| s.to_string()));
    }
    priced(forms, ALONE_STEP)
}

const ALONE_STEP: &[i64] = &[10];
/// Full width right after the typed form, kanji well after, so the strip keeps room for the
/// other conversions of the words around a number.
const SENTENCE_STEPS: &[i64] = &[300, 2500, 2600];

fn priced(forms: Vec<String>, steps: &[i64]) -> Vec<(String, i64)> {
    let mut seen = Vec::new();
    for form in forms {
        if !seen.contains(&form) {
            seen.push(form);
        }
    }
    seen.into_iter()
        .enumerate()
        .map(|(i, form)| {
            let cost = match i {
                0 => 0,
                _ if steps.len() == 1 => steps[0] * i as i64,
                _ => steps[(i - 1).min(steps.len() - 1)],
            };
            (form, cost)
        })
        .collect()
}

fn variants(typed: char) -> &'static [&'static str] {
    match typed {
        '、' => &["，", "・", "､"],
        '。' => &["．", ".", "…", "｡"],
        '！' => &["！！", "！？", "❗️", "‼️", "⁉️"],
        '？' => &["？！", "⁇", "❓", "❔", "⁉️"],
        '-' => &["ー", "~", "〜", "－", "➖"],
        '/' => &["\\", "・"],
        ':' => &[";", "；"],
        '(' => &[
            "（）", "()", "【】", "〔〕", "〈〉", "[", "{", "【", "［", "｛", "「」",
        ],
        ')' => &["】", "］", "｝", "〉", "〕", "]", "}"],
        '「' => &["「」", "『", "『』", "（", "【", "［", "〈", "《", "〔"],
        '」' => &["』", "）", "】", "］", "〉", "》", "〕"],
        '[' => &["【", "(", "{", "（", "｛", "〈", "《", "『"],
        ']' => &["】", ")", "}", "）", "｝", "〉", "》", "』"],
        '<' => &["〈", "《", "≦"],
        '>' => &["〉", "》", "≧"],
        '¥' => &["$", "€", "£"],
        '$' => &["￠"],
        '+' => &["±", "➕"],
        '=' => &["≒", "≠", "≡"],
        '・' => &["•", "…", "‥", "／", "･"],
        '_' => &["￣"],
        '"' => &["“", "”"],
        '\'' => &["‘", "’"],
        '#' => &["#️⃣"],
        _ => &[],
    }
}

fn full_width(c: char) -> char {
    match c {
        '!'..='~' => char::from_u32(c as u32 - 0x21 + 0xFF01).unwrap_or(c),
        _ => c,
    }
}

fn grouped(digits: &str) -> String {
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Three or four digits read as a time of day, as 1230 is 12:30.
fn time(digits: &str) -> Option<(u32, &str)> {
    if !(3..=4).contains(&digits.len()) {
        return None;
    }
    let (hours, minutes) = digits.split_at(digits.len() - 2);
    let h: u32 = hours.parse().ok()?;
    let m: u32 = minutes.parse().ok()?;
    (h < 24 && m < 60 && !(hours.len() == 2 && hours.starts_with('0'))).then_some((h, minutes))
}

/// Two to four digits read as a month and a day, as 1230 is 12/30 and 12 is 1/2.
fn date(digits: &str) -> Option<(u32, u32)> {
    let splits: &[usize] = match digits.len() {
        2 => &[1],
        3 => &[1, 2],
        4 => &[2],
        _ => &[],
    };
    splits.iter().find_map(|&at| {
        let (month, day) = digits.split_at(at);
        if month.starts_with('0') || day.starts_with('0') {
            return None;
        }
        let (m, d): (u32, u32) = (month.parse().ok()?, day.parse().ok()?);
        // No year is typed, so February keeps its 29th.
        const DAYS: [u32; 12] = [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        ((1..=12).contains(&m) && (1..=DAYS[m as usize - 1]).contains(&d)).then_some((m, d))
    })
}

const KANJI_DIGITS: [char; 10] = ['〇', '一', '二', '三', '四', '五', '六', '七', '八', '九'];

fn kanji_digit(c: char) -> char {
    c.to_digit(10).map_or(c, |d| KANJI_DIGITS[d as usize])
}

/// The number in kanji with its places, as 6500 is 六千五百.
fn kanji_number(value: u64) -> String {
    if value == 0 {
        return "〇".into();
    }
    const GROUPS: [&str; 5] = ["", "万", "億", "兆", "京"];
    const PLACES: [&str; 4] = ["", "十", "百", "千"];
    let mut out = String::new();
    let mut rest = value;
    let mut groups = Vec::new();
    while rest > 0 {
        groups.push(rest % 10_000);
        rest /= 10_000;
    }
    for (g, &group) in groups.iter().enumerate().rev() {
        if group == 0 {
            continue;
        }
        for place in (0..4).rev() {
            let d = (group / 10u64.pow(place as u32)) % 10;
            if d == 0 {
                continue;
            }
            // A group of its own reads 一万 and 一千万, while 十, 百 and 千 inside a group take no 一.
            if d > 1 || place == 0 || (place == 3 && g > 0) {
                out.push(KANJI_DIGITS[d as usize]);
            }
            out.push_str(PLACES[place]);
        }
        out.push_str(GROUPS.get(g).copied().unwrap_or(""));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn surfaces(forms: Vec<(String, i64)>) -> Vec<String> {
        forms.into_iter().map(|(s, _)| s).collect()
    }

    #[test]
    fn digits_alone_offer_what_the_built_in_keyboard_offers_in_its_order() {
        assert_eq!(
            surfaces(number_forms("1230", true)),
            [
                "1230",
                "１２３０",
                "1,230",
                "１，２３０",
                "12:30",
                "12時30分",
                "12/30",
                "12月30日",
                "一二三〇",
                "千二百三十"
            ]
        );
        assert_eq!(
            surfaces(number_forms("12", true)),
            ["12", "１２", "1/2", "1月2日", "一二", "十二", "⑿", "⑫"]
        );
        assert_eq!(
            surfaces(number_forms("2026", true)),
            [
                "2026",
                "２０２６",
                "2,026",
                "２，０２６",
                "20:26",
                "20時26分",
                "二〇二六",
                "二千二十六"
            ]
        );
        assert_eq!(
            surfaces(number_forms("6500", true)),
            [
                "6500",
                "６５００",
                "6,500",
                "６，５００",
                "六五〇〇",
                "六千五百"
            ]
        );
        assert_eq!(
            surfaces(number_forms("5", true)),
            ["5", "５", "五", "⑸", "⑤"]
        );
        assert_eq!(
            surfaces(number_forms("0312345678", true)),
            ["0312345678", "０３１２３４５６７８", "〇三一二三四五六七八"]
        );
    }

    #[test]
    fn digits_in_a_sentence_offer_their_widths_and_kanji() {
        assert_eq!(
            surfaces(number_forms("12", false)),
            ["12", "１２", "一二", "十二"]
        );
        let costs: Vec<i64> = number_forms("12", false)
            .into_iter()
            .map(|(_, c)| c)
            .collect();
        assert_eq!(costs, [0, 300, 2500, 2600]);
    }

    /// A date only for a day its month has, February's 29th included since no year is typed, and
    /// a time only for an hour of the day and a minute of the hour.
    #[test]
    fn dates_and_times_are_only_those_that_exist() {
        let forms = |digits: &str| surfaces(number_forms(digits, true));
        for (digits, date) in [
            ("231", None),
            ("431", None),
            ("1131", None),
            ("230", None),
            ("229", Some("2月29日")),
            ("430", Some("4月30日")),
            ("1231", Some("12月31日")),
            ("131", Some("1月31日")),
        ] {
            let shown = forms(digits);
            let dates: Vec<&String> = shown.iter().filter(|f| f.ends_with('日')).collect();
            assert_eq!(dates.first().map(|d| d.as_str()), date, "{digits}");
        }
        for (digits, time) in [
            ("2460", None),
            ("1260", None),
            ("2400", None),
            ("0000", None),
            ("2359", Some("23:59")),
            ("000", Some("0:00")),
        ] {
            let shown = forms(digits);
            assert_eq!(
                shown.iter().find(|f| f.contains(':')).map(|t| t.as_str()),
                time,
                "{digits}"
            );
        }
    }

    #[test]
    fn kanji_numbers_read_their_places() {
        for (value, kanji) in [
            (10, "十"),
            (100, "百"),
            (1000, "千"),
            (10_000, "一万"),
            (10_000_000, "一千万"),
            (120_005, "十二万五"),
            (2026, "二千二十六"),
        ] {
            assert_eq!(kanji_number(value), kanji, "{value}");
        }
    }

    #[test]
    fn symbols_alone_offer_their_other_widths_and_kin() {
        assert_eq!(surfaces(symbol_forms('、', true)), ["、", "，", "・", "､"]);
        assert_eq!(surfaces(symbol_forms('！', true))[..2], ["！", "!"]);
        assert_eq!(surfaces(symbol_forms(HYPHEN, true))[..3], ["-", "－", "ー"]);
        assert_eq!(surfaces(symbol_forms('@', true)), ["@", "＠"]);
        assert_eq!(surfaces(symbol_forms('！', false)), ["！"]);
    }

    #[test]
    fn letters_and_the_long_vowel_key_are_not_literal() {
        assert!(('a'..='z').chain(['-']).all(|c| !is_literal(c)));
        assert!(
            "0123456789、。！？@(「¥"
                .chars()
                .chain([HYPHEN])
                .all(is_literal)
        );
        assert!(!is_literal(' ') && !is_literal('\n'));
    }
}
