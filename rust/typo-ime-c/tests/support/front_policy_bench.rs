use std::hint::black_box;
use std::time::Instant;

use super::*;

struct Request {
    left: Vec<u16>,
    keys: Vec<Keystroke>,
    result: DecodeResult,
    finished_n: Option<DecodeResult>,
    rest: bool,
}

impl Request {
    fn new(d: &Decoder, left: &[u16], keys: &[Keystroke], rest: bool) -> Self {
        let result = d.decode_after(left, keys, false, LIMIT).unwrap();
        let finished_n =
            (result.pending == "n").then(|| d.decode_after(left, keys, true, LIMIT).unwrap());
        Self {
            left: left.to_vec(),
            keys: keys.to_vec(),
            result,
            finished_n,
            rest,
        }
    }

    fn parts(&self, d: &Arc<Decoder>, cache: &mut Fronts) -> Vec<FrontPart> {
        front::front_parts(d, &self.keys, &self.result, self.rest, |keys| {
            cache.decode(d, &self.left, keys)
        })
        .unwrap()
    }
}

fn replays(d: &Arc<Decoder>, source: &str) -> Vec<Vec<Request>> {
    source
        .lines()
        .filter_map(|line| {
            let row: Value = serde_json::from_str(line).unwrap();
            let id = row["id"].as_str().unwrap();
            if row["split"] != "dev" || row["kind"] != "clean" || !id.ends_with("-c0") {
                return None;
            }
            let keys: Vec<_> = row["keys"]
                .as_array()
                .unwrap()
                .iter()
                .map(|k| {
                    Keystroke::at(
                        k[0].as_str().unwrap().chars().next().unwrap(),
                        k[1].as_f64().unwrap(),
                        k[2].as_f64().unwrap(),
                    )
                })
                .collect();
            let mut replay: Vec<_> = (1..=keys.len())
                .map(|end| Request::new(d, &[], &keys[..end], false))
                .collect();
            let mut cache = Fronts::default();
            for _ in 0..2 {
                let current = replay.last().unwrap();
                let Some(part) = current.parts(d, &mut cache).into_iter().next() else {
                    break;
                };
                let last = part.pick.words.last().unwrap();
                let left = d.left_ids(&last.reading, &last.surface);
                replay.push(Request::new(d, &left, &current.keys[part.keys..], true));
            }
            Some(replay)
        })
        .collect()
}

fn percentiles(mut values: Vec<f64>) -> Value {
    values.sort_by(f64::total_cmp);
    let at = |p: usize| values[(values.len() * p).div_ceil(100) - 1];
    json!({
        "p50": at(50),
        "p95": at(95),
        "max": values.last().unwrap(),
        "mean": values.iter().sum::<f64>() / values.len() as f64,
    })
}

/// The old front computation and the same work with the strip policy, interleaved in one Release
/// process. Full decodes are held fixed. Each replay starts with the C API's real empty prefix cache.
#[test]
#[ignore = "release timing over canonical clean dev tap traces"]
fn dev_front_policy_per_key() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lexicon = Lexicon::open(&root.join("data/lexicon/mozc.tlex")).unwrap();
    let english = English::open(
        &root.join("data/english/words.tew"),
        &root.join("data/english/letters-within.tng"),
    )
    .unwrap();
    let decoder = Arc::new(
        Decoder::new(
            Arc::new(lexicon),
            DecoderParams {
                left_context: true,
                ..DecoderParams::default()
            },
        )
        .with_english(Some(Arc::new(english))),
    );
    let source = std::fs::read_to_string(root.join("eval/data/synthetic.jsonl")).unwrap();
    let replays = replays(&decoder, &source);
    assert_eq!(replays.len(), 113);

    for round in 0..6 {
        let mut total = [0; 2];
        let mut miss_total = [0; 2];
        for policy in [round % 2 == 1, round % 2 == 0] {
            let mut elapsed = Vec::new();
            let mut calls = Vec::new();
            let mut removed = 0;
            let mut verification_requests = 0;
            let mut rest = 0;
            for replay in &replays {
                let mut cache = Fronts::default();
                for request in replay {
                    let before = cache.misses;
                    let start = Instant::now();
                    let mut parts = request.parts(&decoder, &mut cache);
                    if policy {
                        front::protect_words(
                            &decoder,
                            &request.keys,
                            request.finished_n.as_ref().unwrap_or(&request.result),
                            &mut parts,
                            |left, keys| {
                                verification_requests += 1;
                                cache.decode(&decoder, left, keys)
                            },
                        );
                    }
                    black_box(&parts);
                    elapsed.push(start.elapsed().as_secs_f64() * 1_000.0);
                    calls.push((cache.misses - before) as f64);
                    total[usize::from(policy)] += parts.len();
                    removed += parts.iter().filter(|p| p.list_only).count();
                    rest += usize::from(request.rest);
                }
                miss_total[usize::from(policy)] += cache.misses;
            }
            assert_eq!(removed > 0, policy);
            let keys = elapsed.len();
            println!(
                "{}",
                json!({
                    "round": round, "policy": policy, "sentences": replays.len(),
                    "key_requests": keys - rest, "rest_requests": rest, "list_only": removed,
                    "fronts": total[usize::from(policy)], "cache_misses": miss_total[usize::from(policy)],
                    "suffix_verifications": verification_requests,
                    "ms": percentiles(elapsed), "decodes": percentiles(calls),
                })
            );
        }
        assert_eq!(total[0], total[1]);
        assert!(miss_total[1] >= miss_total[0]);
    }
}
