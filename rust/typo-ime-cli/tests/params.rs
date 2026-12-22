//! Settings at the ends of their types, on the decoder with the English tables, and the range
//! `--params` takes.

use typo_ime::{Decoder, DecoderParams, SpellingOrder, keystrokes};
use typo_ime_cli::{data, eval};

#[test]
fn the_largest_english_edit_weight_applies_no_correction_over_letters() {
    let params = DecoderParams {
        english_edit_weight: 1e300,
        ..DecoderParams::default()
    };
    let weighted = data::open_decoder(&data::root(), params, None).unwrap();
    let plain = data::open_decoder(&data::root(), DecoderParams::default(), None).unwrap();
    // pstack's correction costs more than the letters, zenz's less: the weight is taken from a
    // negative difference and from a positive one.
    for (keys, corrected) in [("pstack", false), ("zenz", true)] {
        let keys = keystrokes(keys);
        assert_eq!(plain.decode(&keys, true, 8).unwrap().auto_apply, corrected);
        assert!(!weighted.decode(&keys, true, 8).unwrap().auto_apply);
    }
}

fn with(params: DecoderParams) -> Decoder {
    data::open_decoder(&data::root(), params, None).unwrap()
}

#[test]
fn a_weight_past_the_cost_range_does_not_meet_the_margins_at_their_ends() {
    let keys = keystrokes("pstack");
    let ends = |english_edit_weight, auto_margin| DecoderParams {
        english_edit_weight,
        auto_margin,
        rival_margin: -3000,
        ..DecoderParams::default()
    };
    let held = with(ends(1e300, i64::MIN)).decode(&keys, true, 8).unwrap();
    assert!(!held.auto_apply);
    let applied = with(ends(-1e300, i64::MAX)).decode(&keys, true, 8).unwrap();
    assert!(applied.auto_apply);
}

#[test]
fn the_largest_typed_margin_is_not_met_by_a_cost_at_the_end_of_its_range() {
    let keys = keystrokes("nom");
    let scaled = |typed_margin| DecoderParams {
        scale: 3.1e18,
        spellings: SpellingOrder::Queued,
        typed_margin,
        ..DecoderParams::default()
    };
    let largest = with(scaled(Some(i64::MAX)))
        .decode(&keys, false, 8)
        .unwrap();
    let none = with(scaled(None)).decode(&keys, false, 8).unwrap();
    assert_eq!(largest.candidates, none.candidates);
}

#[test]
fn params_refuses_numbers_past_the_range_of_settings() {
    for json in [
        r#"{"typed_margin":9223372036854775807}"#,
        r#"{"auto_margin":-9223372036854775808}"#,
        r#"{"rival_margin":1000000000001}"#,
        r#"{"english_edit_weight":1e300}"#,
        r#"{"english_edit_weight":-1e300}"#,
        r#"{"scale":3.1e18}"#,
        r#"{"scale":-1e20}"#,
        r#"{"scale":-1000000000000}"#,
        r#"{"max_unit_cost":1000001}"#,
        r#"{"row_aim":[[0.0,0.0],[0.0,1e7],[0.0,0.0]]}"#,
    ] {
        let refused = eval::params(json, &[]).unwrap_err().to_string();
        assert!(refused.contains("past the range"), "{json}: {refused}");
    }
    let field = [("auto_margin", Some(serde_json::json!(i64::MAX)))];
    assert!(eval::params("{}", &field).is_err());
}

#[test]
fn params_refuses_a_beam_the_search_cannot_hold() {
    for json in [r#"{"beam":0}"#, r#"{"beam":1001}"#] {
        let refused = eval::params(json, &[]).unwrap_err().to_string();
        assert!(refused.contains("beam is"), "{json}: {refused}");
    }
    let widest = eval::params(r#"{"beam":1000}"#, &[]).unwrap();
    let decoder = data::open_decoder(&data::root(), widest, None).unwrap();
    assert!(decoder.decode(&keystrokes("hashi"), false, 8).is_ok());
    assert!(eval::params(r#"{"beam":1}"#, &[]).is_ok());
}

#[test]
fn params_takes_the_settings_the_records_use() {
    assert_eq!(eval::params("{}", &[]).unwrap(), DecoderParams::default());
    for json in [
        r#"{"typed_margin":null}"#,
        r#"{"typed_margin":-1000}"#,
        r#"{"typed_margin":4000,"english_edit_weight":1.0}"#,
        r#"{"auto_margin":800,"rival_margin":-3000}"#,
        r#"{"rerank":true,"rerank_lambda":4.0,"rerank_tau":8.0}"#,
        r#"{"scale":1000000.0,"unknown_cost":1000000000000}"#,
    ] {
        assert!(eval::params(json, &[]).is_ok(), "{json}");
    }
}
