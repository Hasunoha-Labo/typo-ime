//! The Rust generator with the old parameters against the set the Python generator built with
//! them: the same statistics, not the same samples.

use typo_ime_cli::data::{self, ERROR_KINDS};
use typo_ime_cli::synth::{self, GenParams, Generator};

struct Row {
    clean: bool,
    intended: String,
    keys: Vec<(char, f64, f64)>,
    edits: Vec<(String, String, String)>,
}

#[derive(Debug)]
struct Stats {
    mean: (f64, f64),
    sd: (f64, f64),
    kinds: [f64; 4],
    neighbour_substitutions: f64,
    intended_len: f64,
}

fn stats(g: &Generator, rows: &[Row]) -> Stats {
    let mut offsets = Vec::new();
    let mut kinds = [0.0; 4];
    let (mut near, mut substitutions) = (0.0, 0.0);
    for row in rows {
        if row.clean {
            for (&(_, x, y), c) in row.keys.iter().zip(row.intended.chars()) {
                let (cx, cy) = g.center(c).unwrap();
                offsets.push((x - cx, y - cy));
            }
        }
        for (kind, intended, typed) in &row.edits {
            kinds[ERROR_KINDS.iter().position(|k| k == kind).unwrap()] += 1.0;
            if kind == "substitution" {
                let a = g.center(intended.chars().next().unwrap()).unwrap();
                let b = g.center(typed.chars().next().unwrap()).unwrap();
                substitutions += 1.0;
                if (a.0 - b.0).hypot(a.1 - b.1) <= 1.6 {
                    near += 1.0;
                }
            }
        }
    }
    let n = offsets.len() as f64;
    let mean = (
        offsets.iter().map(|o| o.0).sum::<f64>() / n,
        offsets.iter().map(|o| o.1).sum::<f64>() / n,
    );
    let sd = (
        (offsets.iter().map(|o| (o.0 - mean.0).powi(2)).sum::<f64>() / n).sqrt(),
        (offsets.iter().map(|o| (o.1 - mean.1).powi(2)).sum::<f64>() / n).sqrt(),
    );
    let errors: f64 = kinds.iter().sum();
    Stats {
        mean,
        sd,
        kinds: kinds.map(|k| k / errors),
        neighbour_substitutions: near / substitutions,
        intended_len: rows
            .iter()
            .map(|r| r.intended.chars().count() as f64)
            .sum::<f64>()
            / rows.len() as f64,
    }
}

#[test]
fn old_parameters_draw_like_the_python_generator() {
    let root = data::root();
    let committed: Vec<Row> = data::load_samples(&data::synthetic_path(&root), "dev")
        .unwrap()
        .into_iter()
        .map(|s| Row {
            clean: s.kind == "clean",
            intended: s.intended,
            keys: s
                .keys
                .iter()
                .map(|k| (k.key, k.x.unwrap(), k.y.unwrap()))
                .collect(),
            edits: s
                .edits
                .into_iter()
                .map(|e| (e.kind, e.intended, e.typed))
                .collect(),
        })
        .collect();
    let sentences: Vec<synth::Sentence> =
        synth::load_sentences(&root.join("eval/corpus/sentences.tsv"))
            .unwrap()
            .into_iter()
            .filter(|s| s.split == "dev")
            .collect();
    let g = Generator::new(GenParams::default());
    let ported: Vec<Row> = synth::build(&g, &sentences, "synthetic-v1")
        .unwrap()
        .into_iter()
        .map(|r| Row {
            clean: r.kind == "clean",
            intended: r.intended,
            keys: r
                .keys
                .iter()
                .map(|(k, x, y)| (k.chars().next().unwrap(), *x, *y))
                .collect(),
            edits: r
                .errors
                .into_iter()
                .map(|e| (e.kind, e.intended, e.typed))
                .collect(),
        })
        .collect();
    assert_eq!(ported.len(), committed.len());
    let (a, b) = (stats(&g, &committed), stats(&g, &ported));
    let close = |x: f64, y: f64, tolerance: f64| (x - y).abs() <= tolerance;
    assert!(
        close(a.mean.0, b.mean.0, 0.02) && close(a.mean.1, b.mean.1, 0.02),
        "{a:?}\n{b:?}"
    );
    assert!(
        close(a.sd.0, b.sd.0, 0.02) && close(a.sd.1, b.sd.1, 0.02),
        "{a:?}\n{b:?}"
    );
    assert!(
        a.kinds.iter().zip(b.kinds).all(|(x, y)| close(*x, y, 0.04)),
        "{a:?}\n{b:?}"
    );
    assert!(
        close(a.neighbour_substitutions, b.neighbour_substitutions, 0.03),
        "{a:?}\n{b:?}"
    );
    assert!(close(a.intended_len, b.intended_len, 0.5), "{a:?}\n{b:?}");
}
