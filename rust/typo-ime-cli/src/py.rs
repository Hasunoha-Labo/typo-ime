//! Python's text forms, so reports, tables and runs read as they did when the tools were Python.

use std::io;

use serde::Serialize;
use serde_json::Value;
use serde_json::ser::Formatter;

/// round(x, digits): half to even on the exact binary value, which `{:.N}` also does.
pub fn round(x: f64, digits: usize) -> f64 {
    format!("{x:.digits$}").parse().unwrap_or(x)
}

/// str(x) for a float.
pub fn float(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf" } else { "-inf" }.into();
    }
    let exponent = if x == 0.0 {
        0
    } else {
        x.abs().log10().floor() as i32
    };
    if (-4..16).contains(&exponent) {
        let text = x.to_string();
        if text.contains('.') {
            text
        } else {
            text + ".0"
        }
    } else {
        let text = format!("{x:e}");
        let (mantissa, power) = text.split_once('e').unwrap_or((&text, "0"));
        let (sign, digits) = power
            .strip_prefix('-')
            .map_or(("+", power), |digits| ("-", digits));
        format!("{mantissa}e{sign}{digits:0>2}")
    }
}

/// str(v) for a value decoded from JSON, as `eval/sweep.py` printed report fields.
pub fn value(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => i.to_string(),
            (_, Some(u)) => u.to_string(),
            _ => float(n.as_f64().unwrap_or(f64::NAN)),
        },
        Value::String(s) => s.clone(),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(repr).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(_) => v.to_string(),
    }
}

/// repr(v): strings quoted, the rest as str().
pub fn repr(v: &Value) -> String {
    match v {
        Value::String(s) => repr_str(s),
        _ => value(v),
    }
}

/// repr(s) for a str.
pub fn repr_str(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// repr(list) for a list of str.
pub fn repr_strs<S: AsRef<str>>(items: &[S]) -> String {
    let items: Vec<String> = items.iter().map(|s| repr_str(s.as_ref())).collect();
    format!("[{}]", items.join(", "))
}

/// json.dumps(v, ensure_ascii=False) with its default separators.
pub fn dumps(v: &impl Serialize) -> serde_json::Result<String> {
    let mut out = Vec::new();
    v.serialize(&mut serde_json::Serializer::with_formatter(
        &mut out, Separators,
    ))?;
    Ok(String::from_utf8(out).expect("serde_json writes UTF-8"))
}

/// json.dumps(v, ensure_ascii=False, indent=2), which serde_json's pretty printer matches.
pub fn dumps_indented(v: &impl Serialize) -> serde_json::Result<String> {
    serde_json::to_string_pretty(v)
}

struct Separators;

impl Formatter for Separators {
    fn begin_array_value<W: ?Sized + io::Write>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }

    fn begin_object_key<W: ?Sized + io::Write>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }

    fn begin_object_value<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        w.write_all(b": ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rounds_half_to_even_on_the_binary_value() {
        assert_eq!(round(0.03125, 4), 0.0312);
        assert_eq!(round(0.25, 1), 0.2);
        assert_eq!(round(0.35, 1), 0.3);
        assert_eq!(round(2.675, 2), 2.67);
        assert_eq!(round(158.84999, 1), 158.8);
        assert_eq!(round(2.0 / 3.0, 4), 0.6667);
    }

    #[test]
    fn floats_read_as_python_prints_them() {
        assert_eq!(float(1.0), "1.0");
        assert_eq!(float(0.6062), "0.6062");
        assert_eq!(float(700.0), "700.0");
        assert_eq!(float(0.0001), "0.0001");
        assert_eq!(float(0.00001), "1e-05");
        assert_eq!(float(1e16), "1e+16");
        assert_eq!(float(f64::NAN), "nan");
        assert_eq!(float(-0.5), "-0.5");
    }

    #[test]
    fn values_and_reprs() {
        assert_eq!(value(&json!(null)), "None");
        assert_eq!(value(&json!(13)), "13");
        assert_eq!(value(&json!(0.5)), "0.5");
        assert_eq!(value(&json!(true)), "True");
        assert_eq!(repr_strs(&["かな", "it's"]), "['かな', \"it's\"]");
        assert_eq!(repr_str("a\\b'\"c"), "'a\\\\b\\'\"c'");
    }

    #[test]
    fn dumps_with_pythons_separators() {
        let v = json!({"id": "s1", "readings": ["あ", "い"], "ms": 1.5, "n": {}});
        assert_eq!(
            dumps(&v).unwrap(),
            r#"{"id": "s1", "ms": 1.5, "n": {}, "readings": ["あ", "い"]}"#
        );
    }
}
