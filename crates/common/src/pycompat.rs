//! Python semantics that the settings file, the settings fingerprint and the strip
//! tracker's decisions depend on.

use std::fmt::Write;

use serde_json::Value;

/// `repr(float)`: shortest digits, exponent form below 1e-4 and from 1e16.
pub(crate) fn float_repr(v: f64) -> String {
    if v.is_nan() {
        return "nan".into();
    }
    if v.is_infinite() {
        return if v > 0.0 { "inf" } else { "-inf" }.into();
    }
    let sci = format!("{v:e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if (-4..16).contains(&exp) {
        let s = v.to_string();
        if s.contains('.') { s } else { s + ".0" }
    } else {
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{mantissa}e{sign}{:02}", exp.abs())
    }
}

/// `str(v)` of a decoded JSON value.
pub(crate) fn to_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        _ => repr(v),
    }
}

/// `repr(v)` of a decoded JSON value.
pub(crate) fn repr(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Number(n) => number_repr(n),
        Value::String(s) => str_repr(s),
        Value::Array(a) => {
            let items: Vec<String> = a.iter().map(repr).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Object(m) => {
            let items: Vec<String> = m
                .iter()
                .map(|(k, v)| format!("{}: {}", str_repr(k), repr(v)))
                .collect();
            format!("{{{}}}", items.join(", "))
        }
    }
}

fn number_repr(n: &serde_json::Number) -> String {
    match n.as_f64() {
        Some(f) if n.is_f64() => float_repr(f),
        _ => n.to_string(),
    }
}

fn str_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// `json.dumps(v, sort_keys=True)`, or with `indent=2` if `pretty`.
pub(crate) fn json_dumps(v: &Value, pretty: bool) -> String {
    let mut out = String::new();
    write_json(&mut out, v, pretty.then_some(0));
    out
}

fn write_json(out: &mut String, v: &Value, indent: Option<usize>) {
    let inner = indent.map(|n| n + 2);
    let newline = |out: &mut String, n: usize| {
        out.push('\n');
        out.extend(std::iter::repeat_n(' ', n));
    };
    let separate = |out: &mut String, i: usize| {
        if i > 0 {
            out.push(',');
        }
        match inner {
            Some(n) => newline(out, n),
            None if i > 0 => out.push(' '),
            None => {}
        }
    };
    let finish = |out: &mut String| {
        if let Some(n) = indent {
            newline(out, n);
        }
    };
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&number_repr(n)),
        Value::String(s) => write_json_str(out, s),
        Value::Array(a) if a.is_empty() => out.push_str("[]"),
        Value::Array(a) => {
            out.push('[');
            for (i, item) in a.iter().enumerate() {
                separate(out, i);
                write_json(out, item, inner);
            }
            finish(out);
            out.push(']');
        }
        Value::Object(m) if m.is_empty() => out.push_str("{}"),
        Value::Object(m) => {
            let mut entries: Vec<_> = m.iter().collect();
            entries.sort_by_key(|(k, _)| *k);
            out.push('{');
            for (i, (k, item)) in entries.into_iter().enumerate() {
                separate(out, i);
                write_json_str(out, k);
                out.push_str(": ");
                write_json(out, item, inner);
            }
            finish(out);
            out.push('}');
        }
    }
}

fn write_json_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            _ => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
}

/// The characters `str.strip()` and `str.split()` treat as whitespace.
pub(crate) fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `float(v)`; None where Python raises. The result may be infinite or NaN.
pub(crate) fn to_float(v: &Value) -> Option<f64> {
    match v {
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        Value::Number(n) => n.as_f64(),
        Value::String(s) => parse_float(s),
        _ => None,
    }
}

pub(crate) fn parse_float(s: &str) -> Option<f64> {
    strip_underscores(s.trim_matches(is_space))?.parse().ok()
}

/// `int(v)`; None where Python raises. Floats truncate; magnitudes beyond i128
/// saturate (or are refused, in strings), which no caller's range allows anyway.
pub(crate) fn to_int(v: &Value) -> Option<i128> {
    match v {
        Value::Bool(b) => Some(i128::from(*b)),
        Value::Number(n) => n
            .as_i64()
            .map(i128::from)
            .or_else(|| n.as_u64().map(i128::from))
            .or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f as i128)),
        Value::String(s) => strip_underscores(s.trim_matches(is_space))?.parse().ok(),
        _ => None,
    }
}

/// Python allows single underscores between the digits of a number.
fn strip_underscores(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    let ok = (0..b.len()).all(|i| b[i] != b'_' || (i > 0 && digit(i - 1) && digit(i + 1)));
    ok.then(|| s.replace('_', ""))
}

/// `max(a, b)`: keeps `a` when it is NaN.
pub(crate) fn py_max(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}

/// `sum()` of floats, which is compensated (Neumaier) since Python 3.12.
pub(crate) fn sum(values: impl Iterator<Item = f64>) -> f64 {
    let (mut total, mut comp) = (0.0f64, 0.0f64);
    for x in values {
        let t = total + x;
        comp += if total.abs() >= x.abs() {
            (total - t) + x
        } else {
            (x - t) + total
        };
        total = t;
    }
    if comp != 0.0 && comp.is_finite() {
        total + comp
    } else {
        total
    }
}

/// Iteration order of a CPython `set` built by adding small non-negative ints in turn.
///
/// The Python tracker loops over a set of candidate rows and keeps the first of
/// equally good ones, so this order decides ties. Any fixed order would do, but the
/// reference results in tests/fixtures have this one.
pub(crate) fn set_order(values: impl IntoIterator<Item = i32>) -> Vec<i32> {
    fn insert(table: &mut [Option<i32>], v: i32) -> bool {
        const LINEAR_PROBES: usize = 9;
        let mask = table.len() - 1;
        let mut perturb = v as usize;
        let mut i = perturb & mask;
        loop {
            let probes = if i + LINEAR_PROBES <= mask {
                LINEAR_PROBES
            } else {
                0
            };
            for slot in &mut table[i..=i + probes] {
                match slot {
                    Some(x) if *x == v => return false,
                    Some(_) => {}
                    None => {
                        *slot = Some(v);
                        return true;
                    }
                }
            }
            perturb >>= 5;
            i = (i * 5 + 1 + perturb) & mask;
        }
    }

    let mut table = vec![None; 8];
    let mut used = 0;
    for v in values {
        if !insert(&mut table, v) {
            continue;
        }
        used += 1;
        if used * 5 >= (table.len() - 1) * 3 {
            let mut size = 8;
            while size <= used * 4 {
                size *= 2;
            }
            let old = std::mem::replace(&mut table, vec![None; size]);
            for v in old.into_iter().flatten() {
                insert(&mut table, v);
            }
        }
    }
    table.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn float_repr_matches_python() {
        for (v, s) in [
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (24.0, "24.0"),
            (0.1651, "0.1651"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1.5e-7, "1.5e-07"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (1.25e100, "1.25e+100"),
        ] {
            assert_eq!(float_repr(v), s);
        }
    }

    #[test]
    fn json_dumps_matches_python() {
        let v = json!({"b": [1, 2.0], "a": "é\u{1f600}\u{7f}\"\\\n", "c": [], "d": {}});
        assert_eq!(
            json_dumps(&v, false),
            r#"{"a": "\u00e9\ud83d\ude00\u007f\"\\\n", "b": [1, 2.0], "c": [], "d": {}}"#
        );
        assert_eq!(
            json_dumps(&json!({"b": [1, 2], "a": 1e-5}), true),
            "{\n  \"a\": 1e-05,\n  \"b\": [\n    1,\n    2\n  ]\n}"
        );
    }

    #[test]
    fn number_parsing_matches_python() {
        assert_eq!(to_int(&json!(" +1_000 ")), Some(1000));
        for bad in ["1__0", "_1", "1_", "5.0", "", "0x10"] {
            assert_eq!(to_int(&json!(bad)), None, "{bad}");
        }
        assert_eq!(to_float(&json!("1_0.5e1")), Some(105.0));
        assert_eq!(to_float(&json!("1_.5")), None);
        assert_eq!(to_float(&json!(true)), Some(1.0));
        assert_eq!(to_float(&json!(null)), None);
    }

    /// Expected orders printed by CPython 3.13.
    #[test]
    fn set_order_matches_python() {
        let cases: [(&[i32], &[i32]); 4] = [
            (&[121, 303, 278], &[121, 278, 303]),
            (
                &[66, 189, 468, 309, 242, 320, 297],
                &[320, 66, 297, 242, 468, 309, 189],
            ),
            (
                &[
                    33, 310, 6, 465, 428, 240, 132, 282, 119, 98, 367, 240, 276, 428, 281, 243,
                ],
                &[
                    33, 98, 132, 6, 428, 367, 240, 465, 243, 276, 310, 119, 281, 282,
                ],
            ),
            (
                &[
                    203, 327, 440, 77, 118, 325, 77, 444, 474, 267, 199, 379, 7, 343, 397, 32, 81,
                    388, 490, 302, 21, 154, 399, 15, 421, 443, 137, 242, 304, 368, 471, 449, 198,
                    365, 403, 471, 218, 202, 372, 410,
                ],
                &[
                    388, 7, 137, 267, 397, 399, 15, 403, 21, 154, 410, 32, 421, 302, 304, 440, 443,
                    444, 449, 325, 198, 327, 199, 202, 203, 77, 81, 343, 471, 474, 218, 490, 365,
                    368, 242, 372, 118, 379,
                ],
            ),
        ];
        for (added, order) in cases {
            assert_eq!(set_order(added.iter().copied()), order);
        }
    }
}
