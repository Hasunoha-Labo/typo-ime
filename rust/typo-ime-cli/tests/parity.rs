//! The decoder against the recorded results for every dev sample and hand-written case.

use std::fs;
use std::thread;

use serde_json::Value;
use typo_ime::DecoderParams;
use typo_ime_cli::data;
use typo_ime_cli::parity;

#[test]
fn decodes_as_the_python_decoder_did() {
    let root = data::root();
    let mut decoder = data::open_decoder(&root, DecoderParams::default(), None).unwrap();
    // The inputs are split across threads below.
    decoder.set_threads(1);
    let fixture = fs::read_to_string(parity::fixture_path(&root)).unwrap();
    let rows = fixture
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let expected = parity::expand(rows).unwrap();
    let inputs = parity::inputs(&root).unwrap();
    assert_eq!(
        inputs.len(),
        expected.len(),
        "the fixture is for other inputs"
    );

    let threads = thread::available_parallelism().map_or(1, |n| n.get());
    let chunk = inputs.len().div_ceil(threads);
    let got: Vec<Value> = thread::scope(|scope| {
        let workers: Vec<_> = inputs
            .chunks(chunk)
            .map(|part| {
                let decoder = &decoder;
                scope.spawn(move || {
                    part.iter()
                        .map(|input| {
                            let result = parity::decode(decoder, input).unwrap();
                            parity::compact_row(&input.id, input.final_, &result)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap())
            .collect()
    });

    let differ: Vec<(&Value, &Value)> = got.iter().zip(&expected).filter(|(g, e)| g != e).collect();
    if let Some((got, expected)) = differ.first() {
        panic!(
            "{} of {} decodes differ; the first:\n  expected {expected}\n  got      {got}",
            differ.len(),
            inputs.len()
        );
    }
}

#[test]
fn four_threads_decode_as_one_does() {
    let root = data::root();
    let decoders = [1, 4].map(|threads| {
        let mut decoder = data::open_decoder(&root, DecoderParams::default(), None).unwrap();
        decoder.set_threads(threads);
        decoder
    });
    // The fixture is checked on one thread; the keyboard searches on up to four. A sparse slice
    // keeps this from slowing the parity test; the step is odd because inputs alternate between
    // a sample's partial and final decode.
    for input in parity::inputs(&root).unwrap().iter().step_by(59) {
        let [one, four] = decoders
            .each_ref()
            .map(|decoder| parity::full_row(input, &parity::decode(decoder, input).unwrap()));
        assert_eq!(one, four, "{} final {}", input.id, input.final_);
    }
}
