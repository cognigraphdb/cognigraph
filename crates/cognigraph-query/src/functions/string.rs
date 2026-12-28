use std::borrow::Cow;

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

/// The text of a value that is not null; a list and an object have none.
fn printed(value: &Value) -> Option<Cow<'_, str>> {
    Some(match value {
        Value::String(text) => Cow::Borrowed(text.as_str()),
        Value::Number(number) => Cow::Owned(super::value::number_text(number)),
        Value::Bool(true) => Cow::Borrowed("true"),
        Value::Bool(false) => Cow::Borrowed("false"),
        _ => return None,
    })
}

/// The values one after the other, `separator` between them and the nulls left
/// out. Every value adds a separator, so it stops with `None` before the text
/// is longer than `limit` bytes.
fn joined(separator: &str, values: &[Value], limit: u64) -> Option<Value> {
    let mut out = String::new();
    let mut between = "";
    for value in values.iter().filter(|value| !value.is_null()) {
        let Some(text) = printed(value) else {
            return Some(Value::Null);
        };
        if (out.len() + between.len() + text.len()) as u64 > limit {
            return None;
        }
        out.push_str(between);
        out.push_str(&text);
        between = separator;
    }
    Some(Value::String(out))
}

pub(super) fn fn_concat(args: &[Value]) -> Value {
    joined("", args, u64::MAX).unwrap_or(Value::Null)
}

/// `CONCAT_SEPARATOR(separator, value, …)`: `CONCAT` with a text between the
/// values. One list after the separator stands for its elements.
pub(super) fn fn_concat_separator(args: &[Value], limit: u64) -> Option<Value> {
    let Some(separator) = args[0].as_str() else {
        return Some(Value::Null);
    };
    match &args[1..] {
        [Value::Array(items)] => joined(separator, items, limit),
        values => joined(separator, values, limit),
    }
}

/// What a text takes in a list besides its characters.
const TEXT_BYTES: usize = 48;

/// `SPLIT(text, separator)`: the texts between the separators. A list of more
/// than `limit` bytes is not even begun.
pub(super) fn fn_split(args: &[Value], limit: u64) -> Option<Value> {
    let (Some(text), Some(separator)) = (args[0].as_str(), args[1].as_str()) else {
        return Some(Value::Null);
    };
    if separator.is_empty() {
        return Some(Value::Null);
    }
    let list = |separators: usize| (separators + 1) * TEXT_BYTES + text.len();
    // To count them takes as long as to find them, so it is done only for a
    // text long enough to hold too many.
    if list(text.len() / separator.len()) as u64 > limit {
        let separators = text.matches(separator).count();
        if (list(separators) - separators * separator.len()) as u64 > limit {
            return None;
        }
    }
    Some(text.split(separator).map(Value::from).collect())
}

pub(super) fn fn_normalize_nfc(args: &[Value]) -> Value {
    use unicode_normalization::UnicodeNormalization;
    args[0]
        .as_str()
        .map_or(Value::Null, |s| json!(s.nfc().collect::<String>()))
}

#[cfg(test)]
#[path = "string_tests.rs"]
mod tests;
