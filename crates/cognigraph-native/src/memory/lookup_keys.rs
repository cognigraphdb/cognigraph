//! The value keys an equality lookup reads from an index: each stored
//! spelling of every compared value, combined across the index's fields,
//! counted before any is listed and bounded by [`MAX_LOOKUP_KEYS`].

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

/// The most value keys one lookup through a non-unique index reads. A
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

/// How many value keys a lookup of `def` for `predicates` reads, counted
/// without listing them, or `None` when some field of `def` has no `==`
/// predicate whose equal values can be listed.
pub(super) fn lookup_key_count(def: &IndexDef, predicates: &[FieldPredicate]) -> Option<usize> {
    def.fields.iter().try_fold(1usize, |count, field| {
        let values = predicates
            .iter()
            .filter(|p| p.op == PredicateOp::Eq && names_field(&p.path, field))
            .find_map(|p| equal_values(&p.value))?;
        Some(count.saturating_mul(values.len()))
    })
}

/// Every value key of `def` a document matching `predicates` can store, or
/// `None` when some field of `def` has no `==` predicate whose equal values
/// can be listed or there would be more than [`MAX_LOOKUP_KEYS`].
pub(super) fn covered_value_keys(
    def: &IndexDef,
    predicates: &[FieldPredicate],
) -> Option<Vec<String>> {
    if lookup_key_count(def, predicates)? > MAX_LOOKUP_KEYS {
        return None;
    }
    let mut combinations: Vec<Vec<Value>> = vec![Vec::new()];
    for field in &def.fields {
        let values = predicates
            .iter()
            .filter(|p| p.op == PredicateOp::Eq && names_field(&p.path, field))
            .find_map(|p| equal_values(&p.value))?;
        combinations = combinations
            .into_iter()
            .flat_map(|prefix| {
                values.iter().map(move |value| {
                    let mut combination = prefix.clone();
                    combination.push(value.clone());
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
