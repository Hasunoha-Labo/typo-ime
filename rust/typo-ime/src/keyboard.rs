//! iPhone keyboard layers in key-pitch units, as on iOS 27 with a 390 x 844 pt screen.
//!
//! One unit is the column pitch, 115 device pixels (38.33 pt). The origin is the top left of the
//! keyboard panel, which begins with the strip that shows candidates.
//!
//! The sizes were measured from screenshots of all six layers on the user's iPhone, downscaled to
//! 924 px wide, and agree with them within 0.3 pt (the measuring script was Python and is in the
//! history as scripts/measure_keyboard.py). The Japanese and English letter layers were then
//! measured at full size in the iOS 27.0 simulator on an iPhone 16e, which draws the same
//! keyboard: there every edge lands on the device pixel given here, or on the nearest pixel where
//! the key sits on the block pitch.
//!
//! Hit areas tile each row: neighbours split the gap between their caps and the outer keys reach
//! the screen edge, with row boundaries halfway between rows. iOS may draw them differently;
//! that is an assumption until it is measured.

use std::sync::OnceLock;

use serde::Serialize;
use serde::ser::{SerializeMap, Serializer};

use crate::num::round_to;

// Device pixels (3 per point) on the 1170 x 2532 screen.
const SCREEN_W: f64 = 1170.0;
const SCREEN_H: f64 = 2532.0;
const PANEL_TOP: f64 = 1554.0;
const ROW_TOPS: [f64; 4] = [1704.0, 1866.0, 2028.0, 2190.0];
const KEY_H: f64 = 129.0;
const ROW_GAP: f64 = ROW_TOPS[1] - ROW_TOPS[0] - KEY_H;
const MARGIN: f64 = 19.0;
const KEY_W: f64 = 97.0;
const GAP: f64 = 18.0;
const PITCH: f64 = KEY_W + GAP;
// The leftmost key of each row starts one pixel further in than the right margin.
const LEFT_EDGE: f64 = 20.0;
const SIDE_W: f64 = 132.0;
// z to m, the English a to l, and the five wide symbol keys sit in a block 64 pt in from each
// side, on a pitch a little under PITCH. iOS rounds each edge to a device pixel when it draws.
const BLOCK_LEFT: f64 = 192.0;
const BLOCK_W: f64 = SCREEN_W - 2.0 * BLOCK_LEFT;
const BLOCK_PITCH: f64 = (BLOCK_W + GAP) / 7.0;
const WIDE_W: f64 = (BLOCK_W - 4.0 * GAP) / 5.0;
const BOTTOM_ROW: [(f64, f64); 4] = [
    (LEFT_EDGE, 126.0 - (LEFT_EDGE - MARGIN)),
    (163.0, 126.0),
    (307.0, 556.0),
    (881.0, 270.0),
];
const BAR_Y: f64 = 2412.0;
const GLOBE_X: f64 = 127.0;
const MIC_X: f64 = 1042.0;
const ICON: f64 = 90.0;

pub const LAYOUT_VERSION: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn center(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub fn contains(&self, px: f64, py: f64) -> bool {
        self.x <= px && px < self.x + self.w && self.y <= py && py < self.y + self.h
    }
}

impl Serialize for Rect {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        [self.x, self.y, self.w, self.h]
            .map(|v| round_to(v, 4))
            .serialize(s)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Char,
    Shift,
    Backspace,
    Space,
    Enter,
    Layer,
    Globe,
    Inert,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Key {
    pub id: String,
    pub label: String,
    pub kind: Kind,
    pub cap: Rect,
    pub hit: Rect,
}

impl Key {
    /// Where a finger aims: the middle of the visible cap, not of the hit area.
    pub fn center(&self) -> (f64, f64) {
        self.cap.center()
    }
}

/// One layer of the keyboard, such as the Japanese letters or the English numbers.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub name: String,
    pub width: f64,
    pub height: f64,
    pub keys: Vec<Key>,
}

impl Layout {
    /// The character keys in layout order, each id a single character.
    pub fn char_keys(&self) -> impl Iterator<Item = (char, &Key)> {
        self.keys
            .iter()
            .filter(|k| k.kind == Kind::Char)
            .filter_map(|k| {
                let mut chars = k.id.chars();
                let first = chars.next()?;
                chars.next().is_none().then_some((first, k))
            })
    }

    pub fn hit(&self, px: f64, py: f64) -> &Key {
        if let Some(key) = self.keys.iter().find(|k| k.hit.contains(px, py)) {
            return key;
        }
        let distance = |k: &Key| {
            let (cx, cy) = k.center();
            (cx - px).hypot(cy - py)
        };
        let mut best = &self.keys[0];
        for key in &self.keys[1..] {
            if distance(key) < distance(best) {
                best = key;
            }
        }
        best
    }
}

pub struct Keyboard {
    pub name: String,
    pub version: u32,
    pub width: f64,
    pub height: f64,
    pub strip: f64,
    pub layers: Vec<Layout>,
}

impl Keyboard {
    pub fn layer(&self, name: &str) -> &Layout {
        self.layers
            .iter()
            .find(|l| l.name == name)
            .expect("a layer of this keyboard")
    }
}

struct Layers<'a>(&'a [Layout]);

impl Serialize for Layers<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(Some(self.0.len()))?;
        for layer in self.0 {
            map.serialize_entry(&layer.name, &layer.keys)?;
        }
        map.end()
    }
}

impl Serialize for Keyboard {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(Some(6))?;
        map.serialize_entry("name", &self.name)?;
        map.serialize_entry("version", &self.version)?;
        map.serialize_entry("width", &self.width)?;
        map.serialize_entry("height", &self.height)?;
        map.serialize_entry("strip", &self.strip)?;
        map.serialize_entry("layers", &Layers(&self.layers))?;
        map.end()
    }
}

/// A cap before hit areas are assigned: id, label, kind, and x, w in device pixels.
struct Cap {
    id: String,
    label: String,
    kind: Kind,
    x: f64,
    w: f64,
}

fn cap(id: &str, label: &str, kind: Kind, x: f64, w: f64) -> Cap {
    Cap {
        id: id.to_owned(),
        label: label.to_owned(),
        kind,
        x,
        w,
    }
}

fn units(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect {
        x: x / PITCH,
        y: (y - PANEL_TOP) / PITCH,
        w: w / PITCH,
        h: h / PITCH,
    }
}

fn row(caps: &[Cap], top: f64) -> Vec<Key> {
    caps.iter()
        .enumerate()
        .map(|(i, c)| {
            let left = if i == 0 {
                0.0
            } else {
                (caps[i - 1].x + caps[i - 1].w + c.x) / 2.0
            };
            let right = if i == caps.len() - 1 {
                SCREEN_W
            } else {
                (c.x + c.w + caps[i + 1].x) / 2.0
            };
            let hit_top = top - ROW_GAP / 2.0;
            Key {
                id: c.id.clone(),
                label: c.label.clone(),
                kind: c.kind,
                cap: units(c.x, top, c.w, KEY_H),
                hit: units(left, hit_top, right - left, KEY_H + ROW_GAP),
            }
        })
        .collect()
}

fn grid(chars: &str, labels: &[(char, &str)]) -> Vec<Cap> {
    let mut caps: Vec<Cap> = chars
        .chars()
        .enumerate()
        .map(|(i, ch)| {
            let label = labels
                .iter()
                .find(|(c, _)| *c == ch)
                .map_or(ch.to_string(), |(_, l)| (*l).to_owned());
            cap(
                &ch.to_string(),
                &label,
                Kind::Char,
                MARGIN + i as f64 * PITCH,
                KEY_W,
            )
        })
        .collect();
    caps[0].x = LEFT_EDGE;
    caps[0].w = KEY_W - (LEFT_EDGE - MARGIN);
    caps
}

fn block(keys: &[(String, String, Kind)], width: f64, left: f64) -> Vec<Cap> {
    let pitch = width + GAP;
    keys.iter()
        .enumerate()
        .map(|(i, (id, label, kind))| cap(id, label, *kind, left + i as f64 * pitch, width))
        .collect()
}

fn chars_as_keys(chars: &str) -> Vec<(String, String, Kind)> {
    chars
        .chars()
        .map(|ch| (ch.to_string(), ch.to_string(), Kind::Char))
        .collect()
}

fn side(id: &str, label: &str, kind: Kind, right: bool) -> Cap {
    if right {
        cap(id, label, kind, SCREEN_W - MARGIN - SIDE_W, SIDE_W)
    } else {
        cap(id, label, kind, LEFT_EDGE, SIDE_W - (LEFT_EDGE - MARGIN))
    }
}

fn bottom(switch: (&str, &str), space_mark: &str) -> Vec<Cap> {
    let kinds = [
        (switch.0, switch.1, Kind::Layer),
        ("emoji", "☺", Kind::Inert),
        ("space", space_mark, Kind::Space),
        ("enter", "⏎", Kind::Enter),
    ];
    kinds
        .iter()
        .zip(BOTTOM_ROW)
        .map(|(&(id, label, kind), (x, w))| cap(id, label, kind, x, w))
        .collect()
}

fn bar() -> Vec<Key> {
    let top = ROW_TOPS[3] + KEY_H + ROW_GAP / 2.0;
    let icon_top = BAR_Y - ICON / 2.0;
    vec![
        Key {
            id: "globe".into(),
            label: "🌐".into(),
            kind: Kind::Globe,
            cap: units(GLOBE_X - ICON / 2.0, icon_top, ICON, ICON),
            hit: units(0.0, top, 2.0 * GLOBE_X, SCREEN_H - top),
        },
        Key {
            id: "mic".into(),
            label: "🎤".into(),
            kind: Kind::Inert,
            cap: units(MIC_X - ICON / 2.0, icon_top, ICON, ICON),
            hit: units(
                2.0 * MIC_X - SCREEN_W,
                top,
                2.0 * (SCREEN_W - MIC_X),
                SCREEN_H - top,
            ),
        },
    ]
}

fn letters(name: &str, middle: Vec<Cap>, space_mark: &str) -> Layout {
    let mut lower = vec![side("shift", "⇧", Kind::Shift, false)];
    lower.extend(block(
        &chars_as_keys("zxcvbnm"),
        BLOCK_PITCH - GAP,
        BLOCK_LEFT,
    ));
    lower.push(side("backspace", "⌫", Kind::Backspace, true));
    let rows = vec![
        grid("qwertyuiop", &[]),
        middle,
        lower,
        bottom(("numbers", "123"), space_mark),
    ];
    layer(name, rows)
}

fn symbols(
    name: &str,
    top: &str,
    middle: &str,
    lower: &[&str],
    side_key: (&str, &str),
    letters: &str,
) -> Layout {
    let lower_keys: Vec<(String, String, Kind)> = lower
        .iter()
        .map(|&ch| {
            let kind = if ch == "^^" { Kind::Inert } else { Kind::Char };
            (ch.to_owned(), ch.to_owned(), kind)
        })
        .collect();
    let mut third = vec![side(side_key.0, side_key.1, Kind::Layer, false)];
    third.extend(block(&lower_keys, WIDE_W, BLOCK_LEFT));
    third.push(side("backspace", "⌫", Kind::Backspace, true));
    let space_mark = if name.starts_with("ja") { "あ" } else { "A" };
    let rows = vec![
        grid(top, &[]),
        grid(middle, &[]),
        third,
        bottom(("letters", letters), space_mark),
    ];
    layer(name, rows)
}

fn layer(name: &str, rows: Vec<Vec<Cap>>) -> Layout {
    let mut keys: Vec<Key> = rows
        .iter()
        .zip(ROW_TOPS)
        .flat_map(|(caps, top)| row(caps, top))
        .collect();
    keys.extend(bar());
    Layout {
        name: name.to_owned(),
        width: SCREEN_W / PITCH,
        height: (SCREEN_H - PANEL_TOP) / PITCH,
        keys,
    }
}

fn build() -> Keyboard {
    let layers = vec![
        letters("ja", grid("asdfghjkl-", &[('-', "ー")]), "あ"),
        letters(
            "en",
            block(
                &chars_as_keys("asdfghjkl"),
                BLOCK_PITCH - GAP,
                BLOCK_LEFT - BLOCK_PITCH,
            ),
            "A",
        ),
        symbols(
            "ja-numbers",
            "1234567890",
            "-/:@()「」¥&",
            &["。", "、", "?", "!", "^^"],
            ("symbols", "#+="),
            "あいう",
        ),
        symbols(
            "ja-symbols",
            "[]{}#%^*+=",
            "_\\;|<>\"'$€",
            &[".", ",", "?", "!", "・"],
            ("numbers", "123"),
            "あいう",
        ),
        symbols(
            "en-numbers",
            "1234567890",
            "-/:;()¥&@\"",
            &[".", ",", "?", "!", "'"],
            ("symbols", "#+="),
            "ABC",
        ),
        symbols(
            "en-symbols",
            "[]{}#%^*+=",
            "_\\|~<>$€£•",
            &[".", ",", "?", "!", "'"],
            ("numbers", "123"),
            "ABC",
        ),
    ];
    Keyboard {
        name: "iphone-390-ios27".into(),
        version: LAYOUT_VERSION,
        width: SCREEN_W / PITCH,
        height: (SCREEN_H - PANEL_TOP) / PITCH,
        strip: (ROW_TOPS[0] - ROW_GAP / 2.0 - PANEL_TOP) / PITCH,
        layers,
    }
}

pub fn iphone_keyboard() -> &'static Keyboard {
    static KEYBOARD: OnceLock<Keyboard> = OnceLock::new();
    KEYBOARD.get_or_init(build)
}

/// The Japanese letter layer, the only one the decoder reads.
pub fn iphone_romaji() -> &'static Layout {
    iphone_keyboard().layer("ja")
}

/// The layout as ios/Keyboard/layout.json holds it, written the way Python's
/// `json.dumps(indent=1, ensure_ascii=False)` wrote it before.
pub fn layout_json() -> String {
    let mut out = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut ser = serde_json::Serializer::with_formatter(&mut out, formatter);
    iphone_keyboard()
        .serialize(&mut ser)
        .expect("the layout serializes");
    let mut text = String::from_utf8(out).expect("JSON is UTF-8");
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_japanese_layer_has_every_romaji_key() {
        let ids: String = iphone_romaji().char_keys().map(|(c, _)| c).collect();
        assert_eq!(ids, "qwertyuiopasdfghjkl-zxcvbnm");
    }

    #[test]
    fn neighbouring_keys_sit_one_pitch_apart() {
        let center = |id: char| {
            iphone_romaji()
                .char_keys()
                .find(|(c, _)| *c == id)
                .unwrap()
                .1
                .center()
        };
        let (wx, wy) = center('w');
        let (ex, ey) = center('e');
        assert!((ex - wx - 1.0).abs() < 1e-9);
        assert_eq!(wy, ey);
    }

    #[test]
    fn hit_areas_tile_the_rows() {
        let layout = iphone_romaji();
        for (c, key) in layout.char_keys() {
            let (x, y) = key.center();
            assert_eq!(layout.hit(x, y).id, c.to_string());
        }
        let (gx, gy) = layout
            .keys
            .iter()
            .find(|k| k.id == "g")
            .unwrap()
            .hit
            .center();
        assert_eq!(layout.hit(gx, gy).id, "g");
    }

    /// The cap as iOS draws it: each edge rounded to a device pixel, then in points.
    fn drawn_points(rect: &Rect) -> [f64; 4] {
        let px = |units: f64| (units * PITCH).round_ties_even();
        let (left, right) = (px(rect.x), px(rect.x + rect.w));
        let (top, bottom) = (px(rect.y), px(rect.y + rect.h));
        [
            left / 3.0,
            (top + PANEL_TOP) / 3.0,
            (right - left) / 3.0,
            (bottom - top) / 3.0,
        ]
    }

    /// The rows of keys a screenshot shows, top to bottom, each left to right.
    fn key_rows(layout: &Layout) -> Vec<Vec<&Key>> {
        let mut rows: Vec<(f64, Vec<&Key>)> = Vec::new();
        for key in &layout.keys {
            let shown = !matches!(key.kind, Kind::Globe | Kind::Inert)
                || key.id == "emoji"
                || key.id == "^^";
            if !shown {
                continue;
            }
            let y = (key.cap.y * 1e6).round() / 1e6;
            match rows.iter_mut().find(|(row_y, _)| *row_y == y) {
                Some((_, row)) => row.push(key),
                None => rows.push((y, vec![key])),
            }
        }
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        rows.into_iter()
            .map(|(_, mut row)| {
                row.sort_by(|a, b| a.cap.x.total_cmp(&b.cap.x));
                row
            })
            .collect()
    }

    #[test]
    fn caps_match_the_iphone_screenshots() {
        let measured: serde_json::Value =
            serde_json::from_str(include_str!("../tests/data/ios27_390_measured.json")).unwrap();
        for (name, layer) in measured["layers"].as_object().unwrap() {
            // Device screenshots were downscaled to 924 px, so an edge reads up to a third of a
            // point off. The simulator shots are full size, so the drawn edges must match exactly.
            let tolerance = match layer["source"].as_str() {
                Some("device") => 0.3,
                _ => 0.02,
            };
            let theirs = layer["rows"].as_array().unwrap();
            let ours = key_rows(iphone_keyboard().layer(name));
            let our_lengths: Vec<usize> = ours.iter().map(Vec::len).collect();
            let their_lengths: Vec<usize> =
                theirs.iter().map(|r| r.as_array().unwrap().len()).collect();
            assert_eq!(our_lengths, their_lengths, "{name}");
            for (our_row, their_row) in ours.iter().zip(theirs) {
                for (key, their_cap) in our_row.iter().zip(their_row.as_array().unwrap()) {
                    let ours = drawn_points(&key.cap);
                    for (a, b) in ours.iter().zip(their_cap.as_array().unwrap()) {
                        let b = b.as_f64().unwrap();
                        assert!(
                            (a - b).abs() <= tolerance,
                            "{name} {}: {ours:?} vs {their_cap}",
                            key.id
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn every_point_of_a_key_row_belongs_to_one_key_of_that_row() {
        for layout in &iphone_keyboard().layers {
            for row in key_rows(layout) {
                let (top, bottom) = (row[0].hit.y, row[0].hit.y + row[0].hit.h);
                for i in 0..200 {
                    let x = layout.width * (i as f64 + 0.5) / 200.0;
                    for y in [top + 1e-6, (top + bottom) / 2.0, bottom - 1e-6] {
                        let owners: Vec<&Key> = layout
                            .keys
                            .iter()
                            .filter(|k| k.hit.contains(x, y))
                            .collect();
                        assert_eq!(owners.len(), 1, "{} at ({x}, {y})", layout.name);
                        assert!(row.iter().any(|k| std::ptr::eq(*k, owners[0])));
                    }
                }
            }
        }
    }

    #[test]
    fn each_cap_lies_inside_its_hit_area() {
        for layout in &iphone_keyboard().layers {
            for key in &layout.keys {
                assert!(key.hit.x <= key.cap.x, "{}", key.id);
                assert!(key.cap.x + key.cap.w <= key.hit.x + key.hit.w, "{}", key.id);
                assert!(key.hit.y <= key.cap.y, "{}", key.id);
                assert!(key.cap.y + key.cap.h <= key.hit.y + key.hit.h, "{}", key.id);
            }
        }
    }

    #[test]
    fn the_candidate_strip_ends_where_the_top_row_begins() {
        let keyboard = iphone_keyboard();
        for key in &key_rows(keyboard.layer("ja"))[0] {
            assert!((key.hit.y - keyboard.strip).abs() < 1e-9, "{}", key.id);
        }
    }

    #[test]
    fn letter_layers_hold_the_romaji_and_english_letters() {
        let letters: Vec<char> = ('a'..='z').collect();
        let mut ja: Vec<char> = iphone_romaji().char_keys().map(|(c, _)| c).collect();
        ja.sort_unstable();
        assert_eq!(ja, [vec!['-'], letters.clone()].concat());
        let dash = iphone_romaji()
            .char_keys()
            .find(|(c, _)| *c == '-')
            .unwrap()
            .1;
        assert_eq!(dash.label, "ー");
        let mut en: Vec<char> = iphone_keyboard()
            .layer("en")
            .char_keys()
            .map(|(c, _)| c)
            .collect();
        en.sort_unstable();
        assert_eq!(en, letters);
    }

    #[test]
    fn every_layer_can_reach_its_neighbours() {
        let targets = [
            ("ja", ["numbers", "globe"]),
            ("en", ["numbers", "globe"]),
            ("ja-numbers", ["symbols", "letters"]),
            ("ja-symbols", ["numbers", "letters"]),
            ("en-numbers", ["symbols", "letters"]),
            ("en-symbols", ["numbers", "letters"]),
        ];
        for layout in &iphone_keyboard().layers {
            let (_, needed) = targets
                .iter()
                .find(|(name, _)| *name == layout.name)
                .unwrap();
            for id in needed {
                assert!(
                    layout
                        .keys
                        .iter()
                        .any(|k| matches!(k.kind, Kind::Layer | Kind::Globe) && k.id == *id),
                    "{} lacks {id}",
                    layout.name
                );
            }
        }
    }

    #[test]
    fn the_bundled_layout_is_current() {
        let bundled = include_str!("../../../ios/Keyboard/layout.json");
        assert!(
            bundled == layout_json(),
            "ios/Keyboard/layout.json is stale; run `just ios-data`"
        );
    }
}
