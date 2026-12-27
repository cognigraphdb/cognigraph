//! Field predicates for filter pushdown: the subset of CGQL comparison
//! semantics a backend can apply during a scan, so non-matching documents
//! are never cloned. Semantics MUST mirror the CGQL evaluator exactly
//! (numbers compare by exact value, strings lexicographically, mixed types never
//! order, missing paths read as null) — the dual-engine corpus enforces
//! agreement end to end.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{NumberIdentity, ValueRange, ValueRanges, number_cmp, number_identity};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PredicateOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    /// Membership: the field equals (CGQL equality) any element of the
    /// predicate value; a non-array predicate value never matches.
    In,
    /// The field is within one of the ranges the predicate value lists, each
    /// an object of comparisons that all hold: `[{">=": 10, "<": 20}]`. Any
    /// other value holds nothing. See [`ValueRanges`].
    Within,
}

impl PredicateOp {
    /// One of `<`, `<=`, `>` and `>=`, or several ranges of them.
    pub fn is_range(self) -> bool {
        matches!(
            self,
            Self::Lt | Self::Le | Self::Gt | Self::Ge | Self::Within
        )
    }
}

/// One pushed-down comparison: `doc.<path> <op> <value>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldPredicate {
    /// Attribute path below the document root; missing segments read null.
    pub path: Vec<String>,
    pub op: PredicateOp,
    pub value: Value,
}

/// The index a filter is read by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexLookup {
    /// `"primary"` for `_key`, else the name of the index.
    pub index: String,
    /// The path the index is on, or its paths in order, separated by `, `.
    pub field: String,
}

impl FieldPredicate {
    /// The value at `path`; a missing segment reads null.
    fn field<'v>(&self, doc: &'v Value) -> &'v Value {
        let mut field: &Value = doc;
        for part in &self.path {
            field = field.get(part).unwrap_or(&Value::Null);
        }
        field
    }

    /// The values a range lets through; `None` when it is another
    /// comparison.
    pub fn ranges(&self) -> Option<ValueRanges> {
        if self.op == PredicateOp::Within {
            return Some(ValueRanges::from_value(&self.value).unwrap_or_default());
        }
        let range = || ValueRange::of([(self.op, self.value.clone())]);
        self.op
            .is_range()
            .then(|| range().map(ValueRanges::from).unwrap_or_default())
    }

    pub fn matches(&self, doc: &Value) -> bool {
        let field = self.field(doc);
        match self.op {
            PredicateOp::Eq => values_equal(field, &self.value),
            PredicateOp::Ne => !values_equal(field, &self.value),
            PredicateOp::Lt => compare(field, &self.value, |o| o == std::cmp::Ordering::Less),
            PredicateOp::Le => compare(field, &self.value, |o| o != std::cmp::Ordering::Greater),
            PredicateOp::Gt => compare(field, &self.value, |o| o == std::cmp::Ordering::Greater),
            PredicateOp::Ge => compare(field, &self.value, |o| o != std::cmp::Ordering::Less),
            PredicateOp::In => match &self.value {
                Value::Array(items) => items.iter().any(|item| values_equal(field, item)),
                _ => false,
            },
            PredicateOp::Within => {
                ValueRanges::from_value(&self.value).is_some_and(|ranges| ranges.contains(field))
            }
        }
    }
}

/// A list prepared for many CGQL membership tests: scalars are hashed,
/// arrays and objects compared one by one. `contains(v)` answers what
/// `items.iter().any(|item| values_equal(v, item))` does, in time that does
/// not grow with the number of scalars.
#[derive(Debug, Clone, Default)]
pub struct Membership {
    strings: HashSet<String>,
    /// Numbers by exact value: an integer and a float share an identity
    /// only when the float is that integer, and `-0.0` is `0`.
    numbers: HashSet<NumberIdentity>,
    bools: [bool; 2],
    null: bool,
    composites: Vec<Value>,
}

impl Membership {
    pub fn new(items: &[Value]) -> Self {
        let mut set = Self::default();
        for item in items {
            match item {
                Value::Null => set.null = true,
                Value::Bool(b) => set.bools[usize::from(*b)] = true,
                Value::Number(n) => {
                    set.numbers.insert(number_identity(n));
                }
                Value::String(text) => {
                    set.strings.insert(text.clone());
                }
                Value::Array(_) | Value::Object(_) => set.composites.push(item.clone()),
            }
        }
        set
    }

    pub fn contains(&self, value: &Value) -> bool {
        match value {
            Value::Null => self.null,
            Value::Bool(b) => self.bools[usize::from(*b)],
            Value::Number(n) => self.numbers.contains(&number_identity(n)),
            Value::String(text) => self.strings.contains(text.as_str()),
            Value::Array(_) | Value::Object(_) => {
                self.composites.iter().any(|item| values_equal(value, item))
            }
        }
    }
}

/// Predicates prepared once for a scan: each `IN` list is hashed instead of
/// searched for every document, and ranges are read once and then searched.
/// Matches exactly what the predicates match.
pub struct PredicateSet<'a> {
    predicates: &'a [FieldPredicate],
    prepared: Vec<Prepared>,
}

enum Prepared {
    /// Nothing to prepare.
    Alone,
    List(Membership),
    Ranges(ValueRanges),
}

impl<'a> PredicateSet<'a> {
    pub fn new(predicates: &'a [FieldPredicate]) -> Self {
        let prepared = predicates
            .iter()
            .map(|p| match (&p.op, &p.value) {
                (PredicateOp::In, Value::Array(items)) => Prepared::List(Membership::new(items)),
                (PredicateOp::Within, _) => Prepared::Ranges(p.ranges().unwrap_or_default()),
                _ => Prepared::Alone,
            })
            .collect();
        Self {
            predicates,
            prepared,
        }
    }

    pub fn matches(&self, doc: &Value) -> bool {
        self.predicates
            .iter()
            .zip(&self.prepared)
            .all(|(predicate, prepared)| match prepared {
                Prepared::List(set) => set.contains(predicate.field(doc)),
                Prepared::Ranges(ranges) => ranges.contains(predicate.field(doc)),
                Prepared::Alone => predicate.matches(doc),
            })
    }
}

/// How many reads of single documents, values looked up included, are
/// cheaper than one walk of a collection of `documents`: an eighth of them,
/// and a handful whatever the size.
pub fn lookup_allowance(documents: usize) -> usize {
    (documents / 8).max(16)
}

/// CGQL equality: numbers by exact value (stored int 2 == literal 2.0, and
/// integers above 2^53 stay distinct),
/// arrays/objects element-wise, everything else strict.
pub fn values_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(l), Value::Number(r)) => number_cmp(l, r) == std::cmp::Ordering::Equal,
        (Value::Array(l), Value::Array(r)) => {
            l.len() == r.len() && l.iter().zip(r).all(|(a, b)| values_equal(a, b))
        }
        (Value::Object(l), Value::Object(r)) => {
            l.len() == r.len()
                && l.iter()
                    .all(|(k, v)| r.get(k).is_some_and(|rv| values_equal(v, rv)))
        }
        _ => left == right,
    }
}

/// CGQL ordering: numbers by exact value, strings lexicographically, any other
/// combination (including null on either side) never orders — false.
fn compare(left: &Value, right: &Value, pred: impl FnOnce(std::cmp::Ordering) -> bool) -> bool {
    match (left, right) {
        (Value::Number(l), Value::Number(r)) => pred(number_cmp(l, r)),
        (Value::String(l), Value::String(r)) => pred(l.cmp(r)),
        _ => false,
    }
}

/// Clone only the requested top-level fields (plus `_key`/`_id`) into a
/// fresh object — the projection contract of `list_documents_projected`.
pub fn project_fields(doc: &Value, fields: &[String]) -> Value {
    let mut projected = Map::new();
    if let Value::Object(obj) = doc {
        for key in ["_key", "_id"] {
            if let Some(value) = obj.get(key) {
                projected.insert(key.to_string(), value.clone());
            }
        }
        for field in fields {
            if let Some(value) = obj.get(field) {
                projected.insert(field.clone(), value.clone());
            }
        }
    }
    Value::Object(projected)
}

#[cfg(test)]
#[path = "membership_tests.rs"]
mod membership_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pred(path: &str, op: PredicateOp, value: Value) -> FieldPredicate {
        FieldPredicate {
            path: path.split('.').map(str::to_string).collect(),
            op,
            value,
        }
    }

    #[test]
    fn numeric_equality_by_value() {
        let doc = json!({"n": 2});
        assert!(pred("n", PredicateOp::Eq, json!(2.0)).matches(&doc));
        assert!(!pred("n", PredicateOp::Ne, json!(2.0)).matches(&doc));
    }

    #[test]
    fn missing_path_reads_null() {
        let doc = json!({"a": {"b": 1}});
        assert!(pred("a.missing", PredicateOp::Eq, Value::Null).matches(&doc));
        assert!(pred("nope.deep", PredicateOp::Eq, Value::Null).matches(&doc));
        // Null never orders.
        assert!(!pred("nope", PredicateOp::Lt, json!(5)).matches(&doc));
        assert!(!pred("nope", PredicateOp::Ge, json!(5)).matches(&doc));
    }

    #[test]
    fn ordering_matches_cgql() {
        let doc = json!({"n": 10, "s": "beta"});
        assert!(pred("n", PredicateOp::Gt, json!(9.5)).matches(&doc));
        assert!(pred("n", PredicateOp::Le, json!(10)).matches(&doc));
        assert!(pred("s", PredicateOp::Lt, json!("gamma")).matches(&doc));
        // Mixed types never order.
        assert!(!pred("s", PredicateOp::Gt, json!(1)).matches(&doc));
        assert!(!pred("n", PredicateOp::Lt, json!("z")).matches(&doc));
    }

    #[test]
    fn in_matches_by_value_equality() {
        let doc = json!({"n": 2, "cat": "research"});
        assert!(pred("n", PredicateOp::In, json!([1, 2.0, 3])).matches(&doc));
        assert!(pred("cat", PredicateOp::In, json!(["notes", "research"])).matches(&doc));
        assert!(!pred("cat", PredicateOp::In, json!(["notes"])).matches(&doc));
        // Non-array predicate value never matches (mirrors the evaluator).
        assert!(!pred("n", PredicateOp::In, json!(2)).matches(&doc));
        // Missing field reads null; null IN [null] matches.
        assert!(pred("missing", PredicateOp::In, json!([null])).matches(&doc));
    }

    #[test]
    fn deep_equality_for_composites() {
        let doc = json!({"tags": ["a", "b"], "meta": {"x": 1}});
        assert!(pred("tags", PredicateOp::Eq, json!(["a", "b"])).matches(&doc));
        assert!(pred("meta", PredicateOp::Eq, json!({"x": 1.0})).matches(&doc));
        assert!(pred("tags", PredicateOp::Ne, json!(["a"])).matches(&doc));
    }

    #[test]
    fn projection_keeps_keys_and_requested_fields() {
        let doc = json!({"_key": "k1", "_id": "c/k1", "a": 1, "b": 2});
        let projected = project_fields(&doc, &["a".to_string()]);
        assert_eq!(projected, json!({"_key": "k1", "_id": "c/k1", "a": 1}));
    }
}
