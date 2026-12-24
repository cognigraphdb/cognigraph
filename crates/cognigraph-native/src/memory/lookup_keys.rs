//! The value keys a lookup reads from an index: each stored spelling of
//! every compared value, combined across the index's fields, and counted
//! before any combination is listed.

use std::collections::HashSet;

use cognigraph_core::{FieldPredicate, IndexDef, PredicateOp};
use serde_json::Value;

/// Every value key a single-field index can store for a value CGQL
/// equality calls equal to `value`, or `None` when they cannot be listed:
/// null (absent fields read null) and arrays and objects (compared element
/// by element). A number lists each spelling of its exact value: `7` and
/// `7.0`, and only the integer itself above 2^53.
pub(super) fn equal_value_keys(value: &Value) -> Option<Vec<String>> {
    equal_values(value)?
        .into_iter()
        .map(|v| serde_json::to_string(&[v]).ok())
        .collect()
}

/// The stored values CGQL equality calls equal to `value`, under the same
/// rule as [`equal_value_keys`].
fn equal_values(value: &Value) -> Option<Vec<Value>> {
    match value {
        Value::String(_) | Value::Bool(_) => Some(vec![value.clone()]),
        Value::Number(number) => Some(
            cognigraph_core::equal_numbers(number)
                .into_iter()
                .map(Value::Number)
                .collect(),
        ),
        _ => None,
    }
}

/// Whether a predicate path names an index field. A path segment
/// containing `.` names a literal key, which an index field cannot.
pub(super) fn names_field(path: &[String], field: &str) -> bool {
    !path.is_empty() && !path.iter().any(|segment| segment.contains('.')) && path.join(".") == field
}

/// The most value keys the `==` predicates of a filter are looked up by. A
/// number has up to three stored spellings, so the keys multiply with each
/// numeric field: 256 holds five zero-valued fields or eight other numbers.
/// A lookup past it uses a narrower index or scans.
pub(super) const MAX_LOOKUP_KEYS: usize = 256;

#[cfg(test)]
thread_local! {
    static GENERATED_VALUE_KEYS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Value keys this thread's lookups have listed, for tests.
#[cfg(test)]
pub(super) fn generated_value_keys() -> usize {
    GENERATED_VALUE_KEYS.with(std::cell::Cell::get)
}

/// The distinct stored values a member of `items` can be equal to, or
/// `None` when one of them cannot be listed or there are more than `most`.
fn listed_values(items: &[Value], most: usize) -> Option<Vec<Value>> {
    let mut seen = HashSet::new();
    let mut values = Vec::new();
    for item in items {
        for value in equal_values(item)? {
            if seen.insert(value.to_string()) {
                if values.len() == most {
                    return None;
                }
                values.push(value);
            }
        }
    }
    Some(values)
}

/// For each field of `def` the values a document matching `predicates` can
/// store: those equal to an `==` predicate's or, with `lists`, to a member
/// of an `IN` predicate's. `None` when a field has neither, when its values
/// cannot be listed, when they combine to more than `most` value keys, and
/// with `lists` when no field needed one.
pub(super) fn compared_values(
    def: &IndexDef,
    predicates: &[FieldPredicate],
    lists: bool,
    most: usize,
) -> Option<Vec<Vec<Value>>> {
    let mut combined = 1usize;
    let mut listed = false;
    let mut fields = Vec::with_capacity(def.fields.len());
    for field in &def.fields {
        let on_field = |op: PredicateOp| {
            predicates
                .iter()
                .filter(move |p| p.op == op && names_field(&p.path, field))
        };
        let values = match on_field(PredicateOp::Eq).find_map(|p| equal_values(&p.value)) {
            Some(values) => values,
            None if lists => {
                listed = true;
                on_field(PredicateOp::In).find_map(|p| listed_values(p.value.as_array()?, most))?
            }
            None => return None,
        };
        combined = combined.saturating_mul(values.len());
        if combined > most {
            return None;
        }
        fields.push(values);
    }
    (listed == lists).then_some(fields)
}

/// The value key of every combination of one value a field.
pub(super) fn value_keys(fields: &[Vec<Value>]) -> Option<Vec<String>> {
    let mut combinations: Vec<Vec<&Value>> = vec![Vec::new()];
    for values in fields {
        combinations = combinations
            .into_iter()
            .flat_map(|prefix| {
                values.iter().map(move |value| {
                    let mut combination = prefix.clone();
                    combination.push(value);
                    combination
                })
            })
            .collect();
    }
    #[cfg(test)]
    GENERATED_VALUE_KEYS.with(|count| count.set(count.get() + combinations.len()));
    combinations
        .iter()
        .map(|values| serde_json::to_string(values).ok())
        .collect()
}
