//! The order CGQL sorts values in, and what a backend with an index in that
//! order is asked for: the first documents of a `SORT` with a `LIMIT`.

use std::cmp::Ordering;

use serde_json::Value;

use super::{IndexLookup, PredicateOp, number_cmp};

/// Where a kind of value stands in [`value_order`]:
/// null < bool < number < string < array < object.
pub fn value_kind(value: &Value) -> u8 {
    match value {
        Value::Null => 0,
        Value::Bool(_) => 1,
        Value::Number(_) => 2,
        Value::String(_) => 3,
        Value::Array(_) => 4,
        Value::Object(_) => 5,
    }
}

/// Total order over values for `SORT` (which only swaps in a collator for
/// top-level strings under `COLLATE`), `SORTED` and an index in order.
///
/// Numbers by exact value, strings byte-wise, `false < true`, so
/// `FOR x IN SORTED(a)` and `FOR x IN a SORT x ASC` agree. Different kinds
/// take the ladder of [`value_kind`]. Arrays compare element-wise then by
/// length, objects by sorted key list then per-key value, which makes exactly
/// the values CGQL `==` calls equal compare Equal.
pub fn value_order(left: &Value, right: &Value) -> Ordering {
    match (left, right) {
        (Value::Bool(l), Value::Bool(r)) => l.cmp(r),
        (Value::Number(l), Value::Number(r)) => number_cmp(l, r),
        (Value::String(l), Value::String(r)) => l.cmp(r),
        (Value::Array(l), Value::Array(r)) => l
            .iter()
            .zip(r)
            .map(|(a, b)| value_order(a, b))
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
                        .map(|key| value_order(&l[key.as_str()], &r[key.as_str()]))
                        .find(|ord| *ord != Ordering::Equal)
                        .unwrap_or(Ordering::Equal)
                })
        }
        _ => value_kind(left).cmp(&value_kind(right)),
    }
}

/// A `SORT` over fields of the documents, all in one direction. Documents
/// with equal values follow in ascending key order, whatever the direction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortOrder {
    pub paths: Vec<Vec<String>>,
    pub descending: bool,
}

impl SortOrder {
    /// How EXPLAIN writes the direction.
    pub fn direction(&self) -> &'static str {
        if self.descending { "DESC" } else { "ASC" }
    }
}

/// A comparison of a filter an index may be read for, without its constant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComparedField {
    pub path: Vec<String>,
    pub op: PredicateOp,
}

/// Whether an index can find the documents of a comparison with `value`:
/// `==` with a text, a number or a boolean, a range with a text or a number,
/// or ranges of those. They are the constants of which a filter keeps values
/// of the same kind only, and no document without the field.
pub fn is_looked_up(op: PredicateOp, value: &Value) -> bool {
    match op {
        PredicateOp::Eq => value.is_string() || value.is_number() || value.is_boolean(),
        PredicateOp::Within => value.is_array(),
        op => op.is_range() && (value.is_string() || value.is_number()),
    }
}

/// An index that can be read in order for a filter and a sort.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderedIndex {
    pub by: IndexLookup,
    /// How many comparisons of the filter it answers. When it is all of
    /// them, each document read is one the filter keeps.
    pub answers: usize,
}

/// The first documents of a sorted read.
#[derive(Debug, Clone, PartialEq)]
pub struct SortedDocuments {
    pub documents: Vec<Value>,
    /// The index they were read by.
    pub by: IndexLookup,
}
