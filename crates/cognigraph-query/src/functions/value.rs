use std::collections::HashSet;

use cognigraph_core::{NumberIdentity, values_equal};
use serde_json::{Value, json};

pub(super) fn fn_length(args: &[Value]) -> Value {
    match &args[0] {
        Value::String(s) => json!(s.chars().count()),
        Value::Array(items) => json!(items.len()),
        Value::Object(obj) => json!(obj.len()),
        _ => Value::Null,
    }
}

pub(super) fn fn_first(args: &[Value]) -> Value {
    args[0]
        .as_array()
        .and_then(|items| items.first().cloned())
        .unwrap_or(Value::Null)
}

pub(super) fn fn_last(args: &[Value]) -> Value {
    args[0]
        .as_array()
        .and_then(|items| items.last().cloned())
        .unwrap_or(Value::Null)
}

pub(super) fn fn_has(args: &[Value]) -> Value {
    match (&args[0], args[1].as_str()) {
        (Value::Object(obj), Some(key)) => json!(obj.contains_key(key)),
        _ => Value::Null,
    }
}

pub(super) fn fn_typename(args: &[Value]) -> Value {
    json!(match &args[0] {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    })
}

/// First argument that is not null; null when every argument is null.
///
/// The null-defaulting CGQL had no way to express: without it, a numeric that
/// may be missing (`spent_hours ?? 0`) forced callers to exclude those rows
/// entirely, which silently changes the answer rather than the formatting.
pub(super) fn fn_coalesce(args: &[Value]) -> Value {
    args.iter()
        .find(|value| !value.is_null())
        .cloned()
        .unwrap_or(Value::Null)
}

/// The `(collection, key)` an argument identifies: the value itself when it is
/// an id string, or its `_id` when it is a document. An identifier is a
/// non-empty collection, `/` and a non-empty key; the key may itself contain
/// `/`, so the split is once from the left. Anything else is not an
/// identifier, and the helpers that take one return null for it.
fn identifier_of(value: &Value) -> Option<(&str, &str)> {
    let id = match value {
        Value::String(id) => id.as_str(),
        Value::Object(_) => value.get("_id").and_then(Value::as_str)?,
        _ => return None,
    };
    id.split_once('/')
        .filter(|(collection, key)| !collection.is_empty() && !key.is_empty())
}

/// `IS_SAME_COLLECTION(collection, doc_or_id)` → bool.
///
/// A heterogeneous edge collection (one edge collection pointing at two vertex
/// collections) previously had no discriminator but `STARTS_WITH(e._to,
/// "persons/")` — string surgery that breaks silently on a rename.
pub(super) fn fn_is_same_collection(args: &[Value]) -> Value {
    let Some(expected) = args[0].as_str() else {
        return Value::Null;
    };
    match identifier_of(&args[1]) {
        Some((collection, _)) => Value::Bool(collection == expected),
        None => Value::Null,
    }
}

/// `PARSE_IDENTIFIER(doc_or_id)` → `{ collection, key }`, or null when the
/// argument is not a `collection/key` identifier.
pub(super) fn fn_parse_identifier(args: &[Value]) -> Value {
    match identifier_of(&args[0]) {
        Some((collection, key)) => json!({ "collection": collection, "key": key }),
        None => Value::Null,
    }
}

/// Total order over values for `SORTED`/`SORTED_UNIQUE` and the SORT clause
/// (which only swaps in a collator for top-level strings under `COLLATE`).
///
/// Numbers by exact value, strings byte-wise, `false < true`, so
/// `FOR x IN SORTED(a)` and `FOR x IN a SORT x ASC` agree. Mixed types take
/// the ladder:
/// null < bool < number < string < array < object. Arrays compare
/// element-wise then by length, objects by sorted key list then per-key
/// value, which makes `==`-equal elements compare Equal — the sort
/// keeps them adjacent for `SORTED_UNIQUE`'s dedup pass.
pub(crate) fn total_order(left: &Value, right: &Value) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    fn rank(value: &Value) -> u8 {
        match value {
            Value::Null => 0,
            Value::Bool(_) => 1,
            Value::Number(_) => 2,
            Value::String(_) => 3,
            Value::Array(_) => 4,
            Value::Object(_) => 5,
        }
    }
    match (left, right) {
        (Value::Null, Value::Null) => Ordering::Equal,
        (Value::Bool(l), Value::Bool(r)) => l.cmp(r),
        (Value::Number(l), Value::Number(r)) => cognigraph_core::number_cmp(l, r),
        (Value::String(l), Value::String(r)) => l.cmp(r),
        (Value::Array(l), Value::Array(r)) => l
            .iter()
            .zip(r)
            .map(|(a, b)| total_order(a, b))
            .find(|ord| *ord != Ordering::Equal)
            .unwrap_or_else(|| l.len().cmp(&r.len())),
        (Value::Object(l), Value::Object(r)) => {
            let mut lk: Vec<&String> = l.keys().collect();
            let mut rk: Vec<&String> = r.keys().collect();
            lk.sort();
            rk.sort();
            lk.iter()
                .zip(&rk)
                .map(|(a, b)| a.cmp(b))
                .find(|ord| *ord != Ordering::Equal)
                .unwrap_or_else(|| lk.len().cmp(&rk.len()))
                .then_with(|| {
                    lk.iter()
                        .map(|key| total_order(&l[key.as_str()], &r[key.as_str()]))
                        .find(|ord| *ord != Ordering::Equal)
                        .unwrap_or(Ordering::Equal)
                })
        }
        _ => rank(left).cmp(&rank(right)),
    }
}

/// `SORTED(array)`: the elements in ascending `total_order`. The sort is
/// stable, so ties (`1` and `1.0`) keep their input order. Non-array → null.
pub(super) fn fn_sorted(args: &[Value]) -> Value {
    let Some(items) = args[0].as_array() else {
        return Value::Null;
    };
    let mut out = items.clone();
    out.sort_by(total_order);
    Value::Array(out)
}

/// `SORTED_UNIQUE(array)`: `SORTED` then deduplicated under `==`, keeping
/// the first of each tie. `total_order` calls exactly the `==`-equal values
/// Equal, so each such class is one adjacent run. Non-array → null.
pub(super) fn fn_sorted_unique(args: &[Value]) -> Value {
    let Value::Array(mut out) = fn_sorted(args) else {
        return Value::Null;
    };
    out.dedup_by(|a, b| values_equal(a, b));
    Value::Array(out)
}

/// Resolve an AQL-style index against a length: negative counts from the end,
/// and anything out of range clamps rather than erroring.
fn clamp_index(raw: f64, len: usize) -> usize {
    if raw < 0.0 {
        let from_end = len as f64 + raw;
        from_end.max(0.0) as usize
    } else {
        (raw as usize).min(len)
    }
}

/// `SLICE(array, start [, length])`. Negative `start` counts from the end; a
/// negative `length` drops that many elements from the end instead. Both
/// truncate toward zero first, so `-1.5` is `-1` and `-0.5` is `0`.
pub(super) fn fn_slice(args: &[Value]) -> Value {
    let Some(items) = args[0].as_array() else {
        return Value::Null;
    };
    let Some(start_raw) = args[1].as_f64().map(f64::trunc) else {
        return Value::Null;
    };
    let len = items.len();
    let start = clamp_index(start_raw, len);
    let end = match args.get(2) {
        None | Some(Value::Null) => len,
        Some(value) => {
            let Some(count) = value.as_f64().map(f64::trunc) else {
                return Value::Null;
            };
            if count < 0.0 {
                // Negative length: stop that many before the end.
                clamp_index(count, len).max(start)
            } else {
                start.saturating_add(count as usize).min(len)
            }
        }
    };
    Value::Array(items[start.min(end)..end].to_vec())
}

/// `FLATTEN(array [, depth])` — depth defaults to 1, matching AQL.
pub(super) fn fn_flatten(args: &[Value]) -> Value {
    let Some(items) = args[0].as_array() else {
        return Value::Null;
    };
    let depth = match args.get(1) {
        None | Some(Value::Null) => 1i64,
        Some(value) => match value.as_f64() {
            Some(d) if d >= 0.0 => d as i64,
            _ => return Value::Null,
        },
    };
    fn walk(items: &[Value], depth: i64, out: &mut Vec<Value>) {
        for item in items {
            match item {
                Value::Array(inner) if depth > 0 => walk(inner, depth - 1, out),
                other => out.push(other.clone()),
            }
        }
    }
    let mut out = Vec::new();
    walk(items, depth, &mut out);
    Value::Array(out)
}

/// Canonical byte encoding under which two values encode identically IFF
/// `values_equal` (CGQL `==`) holds, at every depth: numbers encode their
/// exact identity (an integral value as its integer, so `7` and `7.0` meet
/// and integers above 2^53 stay apart), object keys are sorted, strings and
/// containers length-prefix.
pub(crate) fn write_canonical(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Null => out.push(b'n'),
        Value::Bool(true) => out.push(b't'),
        Value::Bool(false) => out.push(b'f'),
        Value::Number(number) => match cognigraph_core::number_identity(number) {
            NumberIdentity::Integral(integer) => {
                out.push(b'#');
                out.extend_from_slice(&integer.to_be_bytes());
            }
            NumberIdentity::Float(bits) => {
                out.push(b'%');
                out.extend_from_slice(&bits.to_be_bytes());
            }
        },
        Value::String(text) => {
            out.push(b's');
            out.extend_from_slice(&(text.len() as u64).to_be_bytes());
            out.extend_from_slice(text.as_bytes());
        }
        Value::Array(items) => {
            out.push(b'[');
            out.extend_from_slice(&(items.len() as u64).to_be_bytes());
            for item in items {
                write_canonical(item, out);
            }
        }
        Value::Object(fields) => {
            out.push(b'{');
            out.extend_from_slice(&(fields.len() as u64).to_be_bytes());
            let mut names: Vec<&String> = fields.keys().collect();
            names.sort();
            for name in names {
                out.extend_from_slice(&(name.len() as u64).to_be_bytes());
                out.extend_from_slice(name.as_bytes());
                write_canonical(&fields[name], out);
            }
        }
    }
}

/// Values met so far, each once however often it comes: `2` and `2.0` are one.
#[derive(Debug, Clone, Default)]
pub(crate) struct Distinct {
    seen: HashSet<Vec<u8>>,
    /// Reused, so that a value met before allocates nothing.
    key: Vec<u8>,
}

impl Distinct {
    /// The length of the key kept for `value`, or `None` if it was met before.
    pub(crate) fn add(&mut self, value: &Value) -> Option<usize> {
        self.key.clear();
        write_canonical(value, &mut self.key);
        if self.seen.contains(&self.key) {
            return None;
        }
        self.seen.insert(self.key.clone());
        Some(self.key.len())
    }

    pub(crate) fn len(&self) -> usize {
        self.seen.len()
    }
}

/// The keys of every item, for membership tests.
fn key_set(items: &[Value]) -> HashSet<Vec<u8>> {
    let mut key = Vec::new();
    items
        .iter()
        .map(|item| {
            key.clear();
            write_canonical(item, &mut key);
            key.clone()
        })
        .collect()
}

/// The items of `first` that `keep` accepts, without repeats, in order.
fn distinct_where(first: &[Value], keep: impl Fn(&[u8]) -> bool) -> Value {
    let mut seen = HashSet::new();
    let mut key = Vec::new();
    let mut out = Vec::new();
    for item in first {
        key.clear();
        write_canonical(item, &mut key);
        if keep(&key) && !seen.contains(&key) {
            seen.insert(key.clone());
            out.push(item.clone());
        }
    }
    Value::Array(out)
}

/// `UNIQUE(array)` — the first of each `==`-equal value, in input order.
pub(super) fn fn_unique(args: &[Value]) -> Value {
    match args[0].as_array() {
        Some(items) => distinct_where(items, |_| true),
        None => Value::Null,
    }
}

/// The other arguments' keys, or `None` when one is not an array.
fn other_sets(args: &[Value]) -> Option<Vec<HashSet<Vec<u8>>>> {
    args[1..]
        .iter()
        .map(|arg| arg.as_array().map(|items| key_set(items)))
        .collect()
}

/// `INTERSECTION(a, b, ...)` — values present in EVERY argument, deduped,
/// in the order they appear in the first.
pub(super) fn fn_intersection(args: &[Value]) -> Value {
    let (Some(first), Some(others)) = (args[0].as_array(), other_sets(args)) else {
        return Value::Null;
    };
    distinct_where(first, |key| others.iter().all(|other| other.contains(key)))
}

/// `MINUS(a, b, ...)` — values in the first argument that appear in none of
/// the others, deduped.
pub(super) fn fn_minus(args: &[Value]) -> Value {
    let (Some(first), Some(others)) = (args[0].as_array(), other_sets(args)) else {
        return Value::Null;
    };
    distinct_where(first, |key| !others.iter().any(|other| other.contains(key)))
}

/// `TO_NUMBER(v)` — number as-is, numeric string parsed, bool as 1/0. A
/// string of digits that fits 64 bits is an integer, as the literal is; any
/// other numeric string is a double.
///
/// Anything else is null rather than 0. AQL returns 0 for unconvertible input;
/// CGQL's own convention throughout this registry is "wrong type → null", and a
/// silent 0 inside a SUM is a wrong answer rather than a missing one.
pub(super) fn fn_to_number(args: &[Value]) -> Value {
    match &args[0] {
        Value::Number(_) => args[0].clone(),
        Value::Bool(b) => json!(if *b { 1 } else { 0 }),
        Value::String(s) => {
            let text = s.trim();
            if let Ok(integer) = text.parse::<i64>() {
                return json!(integer);
            }
            if let Ok(integer) = text.parse::<u64>() {
                return json!(integer);
            }
            match text.parse::<f64>() {
                Ok(n) if n.is_finite() => json!(n),
                _ => Value::Null,
            }
        }
        _ => Value::Null,
    }
}

/// How `TO_STRING` and `CONCAT` print a number: an integer as itself, a
/// double without a fraction and below 2^53 in magnitude without its `.0`,
/// any other double as JSON writes it.
pub(super) fn number_text(number: &serde_json::Number) -> String {
    const EXACT: f64 = 9_007_199_254_740_992.0;
    match number.as_f64() {
        // An integer below 2^53 prints the same either way.
        Some(v) if v.fract() == 0.0 && v.abs() < EXACT => (v as i64).to_string(),
        _ => number.to_string(),
    }
}

/// `TO_STRING(v)` — scalars rendered; null stays null; arrays/objects null.
pub(super) fn fn_to_string(args: &[Value]) -> Value {
    match &args[0] {
        Value::String(_) => args[0].clone(),
        Value::Number(n) => json!(number_text(n)),
        Value::Bool(b) => json!(b.to_string()),
        _ => Value::Null,
    }
}

/// `TO_BOOL(v)` — bool as-is; a number is true when non-zero; a string is true
/// when non-empty. Null and containers are null, not false.
pub(super) fn fn_to_bool(args: &[Value]) -> Value {
    match &args[0] {
        Value::Bool(_) => args[0].clone(),
        Value::Number(n) => json!(n.as_f64().is_some_and(|v| v != 0.0)),
        Value::String(s) => json!(!s.is_empty()),
        _ => Value::Null,
    }
}

#[cfg(test)]
#[path = "set_tests.rs"]
mod set_tests;
