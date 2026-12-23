use serde_json::{Value, json};

use super::numeric::{exact_integer, number};

pub(super) fn fn_upper(args: &[Value]) -> Value {
    args[0]
        .as_str()
        .map_or(Value::Null, |s| json!(s.to_uppercase()))
}

pub(super) fn fn_lower(args: &[Value]) -> Value {
    args[0]
        .as_str()
        .map_or(Value::Null, |s| json!(s.to_lowercase()))
}

pub(super) fn fn_trim(args: &[Value]) -> Value {
    args[0].as_str().map_or(Value::Null, |s| json!(s.trim()))
}

pub(super) fn fn_contains(args: &[Value]) -> Value {
    match (args[0].as_str(), args[1].as_str()) {
        (Some(haystack), Some(needle)) => json!(haystack.contains(needle)),
        _ => Value::Null,
    }
}

pub(super) fn fn_starts_with(args: &[Value]) -> Value {
    match (args[0].as_str(), args[1].as_str()) {
        (Some(s), Some(prefix)) => json!(s.starts_with(prefix)),
        _ => Value::Null,
    }
}

pub(super) fn fn_substring(args: &[Value]) -> Value {
    let (Some(s), Some(start)) = (args[0].as_str(), number(&args[1])) else {
        return Value::Null;
    };
    if start < 0.0 {
        return Value::Null;
    }
    let start = start as usize;
    let chars: Vec<char> = s.chars().collect();
    let end = match args.get(2) {
        Some(len_value) => {
            let Some(len) = number(len_value) else {
                return Value::Null;
            };
            if len < 0.0 {
                return Value::Null;
            }
            start.saturating_add(len as usize).min(chars.len())
        }
        None => chars.len(),
    };
    if start >= chars.len() {
        return json!("");
    }
    json!(chars[start..end].iter().collect::<String>())
}

/// `BYTE_SPAN(text, start, end [, left [, right]])`: the text between two UTF-8
/// byte offsets, with up to `left` characters before it and `right` after it;
/// `left` alone is for both sides. Offsets that are not both between two
/// characters of the text, in order, have no text between them: null.
pub(super) fn fn_byte_span(args: &[Value]) -> Value {
    byte_span(args).map_or(Value::Null, Value::from)
}

fn byte_span(args: &[Value]) -> Option<&str> {
    let text = args[0].as_str()?;
    let (start, end) = (whole(&args[1])?, whole(&args[2])?);
    let left = args.get(3).map_or(Some(0), whole)?;
    let right = args.get(4).map_or(Some(left), whole)?;
    text.get(start..end)?;
    let from = match left {
        0 => start,
        _ => {
            let mut before = text[..start].char_indices().rev();
            before.nth(left - 1).map_or(0, |(at, _)| at)
        }
    };
    let after = text[end..].char_indices().nth(right);
    text.get(from..after.map_or(text.len(), |(at, _)| end + at))
}

/// A whole number of zero or more, written as an integer or a double. One
/// that is too large for any text stays too large.
fn whole(value: &Value) -> Option<usize> {
    if let Some(integer) = exact_integer(value) {
        return (integer >= 0).then(|| usize::try_from(integer).unwrap_or(usize::MAX));
    }
    let number = number(value)?;
    (number >= 0.0 && number.fract() == 0.0).then_some(number as usize)
}

pub(super) fn fn_byte_length(args: &[Value]) -> Value {
    args[0].as_str().map_or(Value::Null, |s| json!(s.len()))
}

pub(super) fn fn_concat(args: &[Value]) -> Value {
    let mut out = String::new();
    for arg in args {
        match arg {
            Value::Null => {}
            Value::String(s) => out.push_str(s),
            Value::Number(n) => out.push_str(&super::value::number_text(n)),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            _ => return Value::Null,
        }
    }
    json!(out)
}

pub(super) fn fn_split(args: &[Value]) -> Value {
    match (args[0].as_str(), args[1].as_str()) {
        (Some(s), Some(sep)) if !sep.is_empty() => {
            json!(s.split(sep).collect::<Vec<_>>())
        }
        _ => Value::Null,
    }
}

pub(super) fn fn_normalize_nfc(args: &[Value]) -> Value {
    use unicode_normalization::UnicodeNormalization;
    args[0]
        .as_str()
        .map_or(Value::Null, |s| json!(s.nfc().collect::<String>()))
}
