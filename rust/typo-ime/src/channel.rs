//! Typing-error costs in nats: how surprising the observed keys are for an intended romaji unit.

use crate::keyboard::{Layout, iphone_romaji};
use crate::literal;
use crate::romaji::Unit;
use crate::types::{DecoderParams, Keystroke};

const INF: f64 = f64::INFINITY;
const MIN_SUBSTITUTION: f64 = 0.25;
pub const MAX_UNIT_SPAN: usize = 6;
const NEIGHBOR_DISTANCE: f64 = 1.6;

/// Units by their romaji, children in the order units first reach them.
pub struct UnitTrie {
    nodes: Vec<TrieNode>,
}

#[derive(Default)]
struct TrieNode {
    children: Vec<(char, usize)>,
    units: Vec<usize>,
}

impl UnitTrie {
    pub fn new<'a>(units: impl IntoIterator<Item = (usize, &'a Unit)>) -> Self {
        let mut nodes = vec![TrieNode::default()];
        for (index, unit) in units {
            let mut node = 0;
            for ch in unit.romaji.chars() {
                node = match nodes[node].children.iter().find(|(c, _)| *c == ch) {
                    Some(&(_, child)) => child,
                    None => {
                        nodes.push(TrieNode::default());
                        let child = nodes.len() - 1;
                        nodes[node].children.push((ch, child));
                        child
                    }
                };
            }
            nodes[node].units.push(index);
        }
        UnitTrie { nodes }
    }
    pub(crate) fn exact(&self, keys: impl IntoIterator<Item = Option<char>>) -> &[usize] {
        let mut node = 0;
        for key in keys {
            let Some(key) = key else { return &[] };
            let Some(&(_, child)) = self.nodes[node].children.iter().find(|(c, _)| *c == key)
            else {
                return &[];
            };
            node = child;
        }
        &self.nodes[node].units
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnitMatch {
    pub unit: usize,
    pub end: usize,
    pub cost: f64,
    pub tail_completion: bool,
}

/// Per-keystroke costs computed once per decode and shared by every unit match.
pub struct Observation {
    pub keys: Vec<Option<char>>,
    /// Per keystroke, the cost of each key by its index in the layout; INF when implausible.
    substitutions: Vec<Vec<f64>>,
    insertions: Vec<f64>,
}

pub struct Channel {
    params: DecoderParams,
    keys: Vec<char>,
    centers: Vec<(f64, f64)>,
    /// Per key, its cap center moved by its row's `row_aim`.
    aims: Vec<(f64, f64)>,
    pub delete_cost: f64,
    insert_near_cost: f64,
    insert_far_cost: f64,
    pub(crate) transpose_cost: f64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct UnknownKey(pub char);

impl Channel {
    pub fn new(params: &DecoderParams) -> Self {
        Channel::with_layout(params, iphone_romaji())
    }

    pub fn with_layout(params: &DecoderParams, layout: &Layout) -> Self {
        let (keys, centers): (Vec<char>, Vec<(f64, f64)>) =
            layout.char_keys().map(|(c, k)| (c, k.center())).unzip();
        let mut row_tops: Vec<f64> = layout.char_keys().map(|(_, k)| k.cap.y).collect();
        row_tops.sort_by(f64::total_cmp);
        row_tops.dedup();
        let aims = layout
            .char_keys()
            .zip(&centers)
            .map(|((_, k), &(x, y))| {
                let row = row_tops.iter().position(|&top| top == k.cap.y);
                let [dx, dy] = row
                    .and_then(|r| params.row_aim.get(r))
                    .copied()
                    .unwrap_or_default();
                (x + dx, y + dy)
            })
            .collect();
        Channel {
            params: params.clone(),
            keys,
            centers,
            aims,
            delete_cost: -params.p_delete.ln(),
            insert_near_cost: -params.p_insert.ln(),
            insert_far_cost: -params.p_insert_far.ln(),
            transpose_cost: -params.p_transpose.ln(),
        }
    }

    pub fn key_index(&self, key: char) -> Option<usize> {
        self.keys.iter().position(|&k| k == key)
    }

    /// A key of the number or symbol page (`literal::is_literal`) is observed as no letter at
    /// all: no unit reads it, as a substitution or as an extra key, so no correction moves it.
    pub fn observe(&self, strokes: &[Keystroke]) -> Result<Observation, UnknownKey> {
        let indices = strokes
            .iter()
            .zip(literal::latin_keys(strokes.iter().map(|s| s.key)))
            .map(|(s, latin)| {
                if latin {
                    return Ok(None);
                }
                match self.key_index(s.key) {
                    Some(i) => Ok(Some(i)),
                    None if literal::is_literal(s.key) => Ok(None),
                    None => Err(UnknownKey(s.key)),
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Observation {
            keys: strokes
                .iter()
                .zip(&indices)
                .map(|(s, i)| i.map(|_| s.key))
                .collect(),
            substitutions: strokes
                .iter()
                .zip(&indices)
                .map(|(s, &i)| match i {
                    Some(i) => self.substitutions(s, i),
                    None => vec![INF; self.keys.len()],
                })
                .collect(),
            insertions: (0..indices.len())
                .map(|i| match indices[i] {
                    Some(_) => self.insertion(&indices, i),
                    None => INF,
                })
                .collect(),
        })
    }

    /// An extra key is likely only when the finger also brushed a neighbour of the key it
    /// meant, so a stray key far from both sides costs more.
    fn insertion(&self, keys: &[Option<usize>], i: usize) -> f64 {
        let Some(here) = keys[i].map(|k| self.centers[k]) else {
            return INF;
        };
        for j in [i.wrapping_sub(1), i + 1] {
            if let Some(Some(key)) = keys.get(j) {
                let there = self.centers[*key];
                if (here.0 - there.0).hypot(here.1 - there.1) <= NEIGHBOR_DISTANCE {
                    return self.insert_near_cost;
                }
            }
        }
        self.insert_far_cost
    }

    /// Negative log density of a tap at `point` aimed at `aim`, up to a constant shared by every
    /// key.
    fn surprise(&self, point: (f64, f64), aim: (f64, f64)) -> f64 {
        let p = &self.params;
        let core = energy(point, aim, p.sigma_x, p.sigma_y);
        if p.tail_weight <= 0.0 {
            return core;
        }
        // The normalizers no longer cancel between keys once two widths are mixed.
        let tail = energy(point, aim, p.tail_sigma_x, p.tail_sigma_y)
            + (p.tail_sigma_x * p.tail_sigma_y / (p.sigma_x * p.sigma_y)).ln();
        let (a, b) = ((1.0 - p.tail_weight).ln() - core, p.tail_weight.ln() - tail);
        let top = a.max(b);
        -(top + ((a - top).exp() + (b - top).exp()).ln())
    }

    /// Cost of each plausible intended key given one observed stroke; the hit key costs 0.
    ///
    /// The cost is the log density ratio of the tap model between the intended key and the key
    /// that registered, so a tap near a key border makes the neighbour cheap. A stroke with no
    /// point is taken to land where taps on its key do.
    fn substitutions(&self, stroke: &Keystroke, hit: usize) -> Vec<f64> {
        let observed = self.aims[hit];
        let point = match (stroke.x, stroke.y) {
            (Some(x), Some(y)) => (x, y),
            _ => observed,
        };
        let base = self.surprise(point, observed);
        self.aims
            .iter()
            .enumerate()
            .map(|(key, &aim)| {
                if key == hit {
                    return 0.0;
                }
                let cost = MIN_SUBSTITUTION.max(self.surprise(point, aim) - base);
                if cost <= self.params.max_unit_cost {
                    cost
                } else {
                    INF
                }
            })
            .collect()
    }

    /// Every unit that can explain keys[start:end] within the per-unit cost budget, in the order
    /// a depth-first walk of the trie finds them.
    ///
    /// Weighted Damerau-Levenshtein (optimal string alignment) between the unit's romaji and the
    /// observed keys, computed once per trie prefix so units sharing a prefix share rows.
    pub fn match_units(
        &self,
        trie: &UnitTrie,
        units: &[Unit],
        obs: &Observation,
        start: usize,
        final_: bool,
    ) -> Vec<UnitMatch> {
        let total = obs.keys.len();
        let width = (total - start).min(MAX_UNIT_SPAN);
        let mut first_row = vec![0.0];
        for j in 0..width {
            first_row.push(first_row[j] + obs.insertions[start + j]);
        }
        let mut walk = Walk {
            channel: self,
            trie,
            units,
            obs,
            start,
            width,
            total,
            final_,
            path: Vec::new(),
            matches: Vec::new(),
        };
        walk.visit(0, None, &first_row);
        walk.matches
    }
}

fn energy(point: (f64, f64), center: (f64, f64), sigma_x: f64, sigma_y: f64) -> f64 {
    let dx = (point.0 - center.0) / sigma_x;
    let dy = (point.1 - center.1) / sigma_y;
    (dx * dx + dy * dy) / 2.0
}

struct Walk<'a> {
    channel: &'a Channel,
    trie: &'a UnitTrie,
    units: &'a [Unit],
    obs: &'a Observation,
    start: usize,
    width: usize,
    total: usize,
    final_: bool,
    path: Vec<char>,
    matches: Vec<UnitMatch>,
}

impl Walk<'_> {
    fn visit(&mut self, node: usize, prev2: Option<&[f64]>, prev: &[f64]) {
        let limit = self.channel.params.max_unit_cost;
        let delete = self.channel.delete_cost;
        let (start, width) = (self.start, self.width);
        for &(ch, child) in &self.trie.nodes[node].children {
            let depth = self.path.len() + 1;
            let key = self.channel.key_index(ch);
            let mut row = vec![INF; width + 1];
            row[0] = depth as f64 * delete;
            let mut tail_completion = false;
            for j in 1..=width {
                let subs = &self.obs.substitutions[start + j - 1];
                let mut best = prev[j - 1] + key.map_or(INF, |k| subs[k]);
                let omitted = prev[j] + delete;
                best = best
                    .min(omitted)
                    .min(row[j - 1] + self.obs.insertions[start + j - 1]);
                if let Some(prev2) = prev2
                    && j >= 2
                    && Some(ch) == self.obs.keys[start + j - 2]
                    && self.path.last().copied() == self.obs.keys[start + j - 1]
                {
                    best = best.min(prev2[j - 2] + self.channel.transpose_cost);
                }
                row[j] = best;
                if self.final_ && start + j == self.total {
                    tail_completion = omitted == best;
                }
            }
            for &unit in &self.trie.nodes[child].units {
                let final_only = self.units[unit].final_only;
                if final_only && !self.final_ {
                    continue;
                }
                for (j, &cost) in row.iter().enumerate().skip(1) {
                    if cost > limit {
                        continue;
                    }
                    let end = start + j;
                    if final_only && end != self.total {
                        continue;
                    }
                    self.matches.push(UnitMatch {
                        unit,
                        end,
                        cost,
                        tail_completion: end == self.total && tail_completion,
                    });
                }
            }
            if row.iter().copied().fold(INF, f64::min) <= limit {
                self.path.push(ch);
                self.visit(child, Some(prev), &row);
                self.path.pop();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::romaji::default_table;
    use crate::types::{Keystroke, keystrokes};

    fn matches(keys: &str, start: usize, final_: bool) -> Vec<(String, usize, f64)> {
        let params = DecoderParams::default();
        let channel = Channel::new(&params);
        let units = default_table().units();
        let trie = UnitTrie::new(units.iter().enumerate());
        let obs = channel.observe(&keystrokes(keys)).unwrap();
        channel
            .match_units(&trie, &units, &obs, start, final_)
            .into_iter()
            .map(|m| (units[m.unit].kana.clone(), m.end, m.cost))
            .collect()
    }

    fn key(id: char) -> &'static crate::keyboard::Key {
        crate::keyboard::iphone_romaji()
            .char_keys()
            .find(|(c, _)| *c == id)
            .unwrap()
            .1
    }

    /// The cost of each key as the intended one for a tap that registered `hit`.
    fn substitutions(stroke: Keystroke) -> impl Fn(char) -> f64 {
        substitutions_with(&DecoderParams::default(), stroke)
    }

    fn substitutions_with(
        params: &DecoderParams,
        stroke: Keystroke,
    ) -> impl Fn(char) -> f64 + use<> {
        let channel = Channel::new(params);
        let hit = channel.key_index(stroke.key).unwrap();
        let costs = channel.substitutions(&stroke, hit);
        move |intended| costs[channel.key_index(intended).unwrap()]
    }

    #[test]
    fn an_opaque_key_breaks_an_exact_unit() {
        let units = crate::romaji::default_table().units();
        let trie = UnitTrie::new(units.iter().enumerate());
        for unit in units.iter().filter(|u| u.romaji.len() >= 2) {
            let mut keys: Vec<_> = unit.romaji.chars().map(Some).collect();
            assert!(!trie.exact(keys.iter().copied()).is_empty());
            keys.insert(1, None);
            assert!(trie.exact(keys).is_empty(), "{}", unit.romaji);
        }
    }

    #[test]
    fn neighbour_keys_are_cheaper_than_distant_ones() {
        let cost = substitutions(keystrokes("h")[0]);
        assert_eq!(cost('h'), 0.0);
        assert!(cost('g') < cost('y'));
        assert!(cost('y') < cost('b') || cost('b') == INF);
        assert_eq!(cost('p'), INF);
    }

    #[test]
    fn a_tap_near_a_border_makes_the_neighbour_cheap() {
        let h = key('h');
        let (cx, cy) = h.center();
        let centered = substitutions(Keystroke::at('h', cx, cy));
        let border = substitutions(Keystroke::at('h', h.cap.x + 0.02, cy));
        assert!(border('g') < centered('g'));
    }

    #[test]
    fn a_tail_reaches_a_miss_two_keys_away() {
        let (ox, oy) = key('o').center();
        let tap = Keystroke::at('o', ox, oy);
        let core_only = DecoderParams {
            tail_weight: 0.0,
            ..DecoderParams::default()
        };
        assert_eq!(substitutions_with(&core_only, tap)('u'), INF);
        let cost = substitutions(tap);
        assert!(cost('u') < DecoderParams::default().max_unit_cost);
        assert!(cost('i') < cost('u'));
    }

    #[test]
    fn a_row_aim_scores_a_key_around_where_its_taps_land() {
        // An m that landed on k, as in the 2026-10-20 trials: the bottom row's taps land high.
        let (mx, my) = key('m').center();
        let tap = Keystroke::at('k', mx - 0.32, my - 1.04);
        let aimed = DecoderParams {
            row_aim: [[0.0, 0.14], [0.0, 0.05], [0.0, -0.16]],
            ..DecoderParams::default()
        };
        assert!(substitutions_with(&aimed, tap)('m') < substitutions(tap)('m'));
        let channel = Channel::new(&aimed);
        let lift = |id| {
            let k = channel.key_index(id).unwrap();
            channel.aims[k].1 - channel.centers[k].1
        };
        for (id, dy) in [
            ('q', 0.14),
            ('p', 0.14),
            ('a', 0.05),
            ('-', 0.05),
            ('z', -0.16),
        ] {
            assert!((lift(id) - dy).abs() < 1e-9, "{id}");
        }
    }

    #[test]
    fn a_stroke_without_a_point_lands_on_its_rows_aim() {
        let aimed = DecoderParams {
            row_aim: [[0.0, 0.14], [0.0, 0.05], [0.0, -0.16]],
            ..DecoderParams::default()
        };
        let cost = substitutions_with(&aimed, keystrokes("j")[0]);
        assert_eq!(cost('j'), 0.0);
        assert!(cost('n') < substitutions(keystrokes("j")[0])('n'));
    }

    #[test]
    fn a_stray_key_far_from_its_neighbours_costs_more_than_a_double_hit() {
        let channel = Channel::new(&DecoderParams::default());
        let near = channel.observe(&keystrokes("asdmasu")).unwrap().insertions[2];
        let far = channel.observe(&keystrokes("aidmasu")).unwrap().insertions[2];
        assert!(near < far);
    }

    #[test]
    fn units_explain_typos_with_the_expected_edit() {
        let cost = |start, end, kana: &str| {
            matches("haus", start, true)
                .into_iter()
                .filter(|(k, e, _)| k == kana && *e == end)
                .map(|m| m.2)
                .reduce(f64::min)
        };
        let channel = Channel::new(&DecoderParams::default());
        assert_eq!(cost(0, 2, "は"), Some(0.0));
        assert_eq!(
            cost(0, 2, "が"),
            Some(substitutions(keystrokes("h")[0])('g'))
        );
        assert_eq!(cost(2, 4, "す"), Some(channel.transpose_cost));
    }

    #[test]
    fn exact_units_cost_nothing() {
        let found = matches("ka", 0, true);
        assert!(found.contains(&("か".into(), 2, 0.0)));
    }

    #[test]
    fn a_neighbour_key_is_a_cheap_substitution() {
        let cost = |keys: &str| {
            matches(keys, 0, true)
                .into_iter()
                .find(|(k, e, _)| k == "か" && *e == 2)
                .map(|m| m.2)
        };
        let near = cost("ks").unwrap();
        assert!(near > 0.0);
        assert!(cost("kp").is_none_or(|far| far > near));
    }

    #[test]
    fn a_swap_is_a_transposition() {
        let params = DecoderParams::default();
        let found = matches("us", 0, true);
        let cost = found
            .iter()
            .find(|(k, e, _)| k == "す" && *e == 2)
            .unwrap()
            .2;
        assert!((cost - -params.p_transpose.ln()).abs() < 1e-9);
    }

    #[test]
    fn final_only_units_wait_for_the_last_key() {
        let exact_n = |final_| {
            matches("n", 0, final_)
                .iter()
                .any(|(k, _, cost)| k == "ん" && *cost == 0.0)
        };
        assert!(!exact_n(false));
        assert!(exact_n(true));
    }

    #[test]
    fn unknown_keys_are_refused() {
        let channel = Channel::new(&DecoderParams::default());
        assert_eq!(
            channel.observe(&keystrokes("a\t")).err(),
            Some(UnknownKey('\t'))
        );
    }

    #[test]
    fn no_unit_can_touch_shifted_letter_runs() {
        for capital in 'A'..='Z' {
            for tail in ["us", "ka", "i-Fi", "-"] {
                let run = format!("{capital}{tail}");
                let input = format!("ka{run}、ne");
                let end = 2 + run.chars().count();
                for start in 0..2 {
                    assert!(matches(&input, start, true).iter().all(|m| m.1 <= 2));
                }
                for start in 2..end {
                    assert!(matches(&input, start, true).is_empty(), "{input}/{start}");
                }
                assert!(matches(&input, end + 1, true).iter().any(|m| m.0 == "ね"));
            }
        }
    }

    /// 2 sits above w and e, yet no unit reads it as either, skips it as a stray key or swaps it
    /// with a letter beside it.
    #[test]
    fn no_unit_reads_a_digit_or_a_symbol() {
        for keys in ["w2e", "2we", "we2", "k2a", "a、i"] {
            let literal = keys.chars().position(literal::is_literal).unwrap();
            for start in 0..=literal {
                for (kana, end, _) in matches(keys, start, true) {
                    assert!(end <= literal, "{keys}: {kana} from {start} to {end}");
                }
            }
            let after = matches(keys, literal + 1, true);
            assert!(after.iter().all(|(_, end, _)| *end > literal + 1));
        }
    }
}
