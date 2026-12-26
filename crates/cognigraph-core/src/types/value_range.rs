//! What `<`, `<=`, `>` and `>=` leave of the values: the range between two
//! bounds, and several ranges at once, such as the rows of a join bring.

use std::cmp::Ordering;
use std::ops::Bound;

use serde_json::{Map, Value};

use super::{PredicateOp, value_kind, value_order};

/// The texts, or the numbers, between two bounds. A comparison is false for
/// a value of another kind than its bound, so a range has values of one kind,
/// and without a bound it goes on to the end of the kind.
#[derive(Debug, Clone, PartialEq)]
pub struct ValueRange {
    kind: u8,
    from: Bound<Value>,
    to: Bound<Value>,
}

impl ValueRange {
    /// What comparisons leave when all of them hold, or `None` when that is
    /// nothing. (Without a comparison there is no range to tell.)
    pub fn of(comparisons: impl IntoIterator<Item = (PredicateOp, Value)>) -> Option<Self> {
        let mut comparisons = comparisons.into_iter();
        let (op, bound) = comparisons.next()?;
        comparisons.try_fold(Self::one(op, bound)?, |range, (op, bound)| {
            range.and(&Self::one(op, bound)?)
        })
    }

    fn one(op: PredicateOp, bound: Value) -> Option<Self> {
        if !bound.is_string() && !bound.is_number() {
            return None;
        }
        let kind = value_kind(&bound);
        let (from, to) = match op {
            PredicateOp::Gt => (Bound::Excluded(bound), Bound::Unbounded),
            PredicateOp::Ge => (Bound::Included(bound), Bound::Unbounded),
            PredicateOp::Lt => (Bound::Unbounded, Bound::Excluded(bound)),
            PredicateOp::Le => (Bound::Unbounded, Bound::Included(bound)),
            _ => return None,
        };
        Some(Self { kind, from, to })
    }

    /// Whether its values are texts, not numbers.
    pub fn is_of_texts(&self) -> bool {
        self.kind == value_kind(&Value::String(String::new()))
    }

    /// The place of its kind in the order of values, see [`value_kind`].
    pub fn kind(&self) -> u8 {
        self.kind
    }

    pub fn from(&self) -> Bound<&Value> {
        self.from.as_ref()
    }

    pub fn to(&self) -> Bound<&Value> {
        self.to.as_ref()
    }

    pub fn contains(&self, value: &Value) -> bool {
        self.place(value).is_eq()
    }

    /// Where a value stands in the order of values: before the range, in it
    /// or after it.
    pub fn place(&self, value: &Value) -> Ordering {
        let kinds = value_kind(value).cmp(&self.kind);
        if kinds.is_ne() {
            return kinds;
        }
        let before = match &self.from {
            Bound::Unbounded => false,
            Bound::Included(from) => value_order(value, from).is_lt(),
            Bound::Excluded(from) => value_order(value, from).is_le(),
        };
        let after = || match &self.to {
            Bound::Unbounded => false,
            Bound::Included(to) => value_order(value, to).is_gt(),
            Bound::Excluded(to) => value_order(value, to).is_ge(),
        };
        if before {
            Ordering::Less
        } else if after() {
            Ordering::Greater
        } else {
            Ordering::Equal
        }
    }

    /// The values that are in both, or `None` when there are none.
    fn and(&self, other: &Self) -> Option<Self> {
        if self.kind != other.kind {
            return None;
        }
        let later = |left: &Bound<Value>, right: &Bound<Value>| begins(left, right).is_ge();
        let from = if later(&self.from, &other.from) {
            &self.from
        } else {
            &other.from
        };
        let to = if ends(&self.to, &other.to).is_le() {
            &self.to
        } else {
            &other.to
        };
        let empty = match (from, to) {
            (Bound::Unbounded, _) | (_, Bound::Unbounded) => false,
            (Bound::Included(from), Bound::Included(to)) => value_order(from, to).is_gt(),
            (
                Bound::Included(from) | Bound::Excluded(from),
                Bound::Included(to) | Bound::Excluded(to),
            ) => value_order(from, to).is_ge(),
        };
        (!empty).then(|| Self {
            kind: self.kind,
            from: from.clone(),
            to: to.clone(),
        })
    }

    /// Whether no value lies between the end of this one and `next`, which
    /// does not begin before this one.
    fn meets(&self, next: &Self) -> bool {
        if self.kind != next.kind {
            return false;
        }
        match (&self.to, &next.from) {
            (Bound::Unbounded, _) | (_, Bound::Unbounded) => true,
            (Bound::Excluded(to), Bound::Excluded(from)) => value_order(from, to).is_lt(),
            (
                Bound::Included(to) | Bound::Excluded(to),
                Bound::Included(from) | Bound::Excluded(from),
            ) => value_order(from, to).is_le(),
        }
    }

    /// As an object of comparisons: `{">=": 10, "<": 20}`.
    fn to_value(&self) -> Value {
        let mut comparisons = Map::new();
        let mut add = |bound: &Bound<Value>, included: &str, excluded: &str| {
            let (name, value) = match bound {
                Bound::Unbounded => return,
                Bound::Included(value) => (included, value),
                Bound::Excluded(value) => (excluded, value),
            };
            comparisons.insert(name.to_string(), value.clone());
        };
        add(&self.from, ">=", ">");
        add(&self.to, "<=", "<");
        if comparisons.is_empty() {
            // All of one kind, which its least value tells.
            let least = match self.is_of_texts() {
                true => Value::from(""),
                false => Value::from(f64::MIN),
            };
            comparisons.insert(">=".to_string(), least);
        }
        Value::Object(comparisons)
    }
}

/// The order of two places where ranges of one kind begin.
fn begins(left: &Bound<Value>, right: &Bound<Value>) -> Ordering {
    match (left, right) {
        (Bound::Unbounded, Bound::Unbounded) => Ordering::Equal,
        (Bound::Unbounded, _) => Ordering::Less,
        (_, Bound::Unbounded) => Ordering::Greater,
        (Bound::Included(l) | Bound::Excluded(l), Bound::Included(r) | Bound::Excluded(r)) => {
            let open = |bound: &Bound<Value>| matches!(bound, Bound::Excluded(_));
            value_order(l, r).then(open(left).cmp(&open(right)))
        }
    }
}

/// The order of two places where ranges of one kind end.
fn ends(left: &Bound<Value>, right: &Bound<Value>) -> Ordering {
    match (left, right) {
        (Bound::Unbounded, Bound::Unbounded) => Ordering::Equal,
        (Bound::Unbounded, _) => Ordering::Greater,
        (_, Bound::Unbounded) => Ordering::Less,
        (Bound::Included(l) | Bound::Excluded(l), Bound::Included(r) | Bound::Excluded(r)) => {
            let closed = |bound: &Bound<Value>| matches!(bound, Bound::Included(_));
            value_order(l, r).then(closed(left).cmp(&closed(right)))
        }
    }
}

/// Ranges in the order of values, with values between each and the next that
/// are in neither.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ValueRanges(Vec<ValueRange>);

impl ValueRanges {
    /// The values that are in any of `ranges`.
    pub fn new(mut ranges: Vec<ValueRange>) -> Self {
        ranges.sort_by(|left, right| {
            let kinds = left.kind.cmp(&right.kind);
            kinds.then_with(|| begins(&left.from, &right.from))
        });
        let mut apart: Vec<ValueRange> = Vec::new();
        for range in ranges {
            match apart.last_mut() {
                Some(last) if last.meets(&range) => {
                    if ends(&last.to, &range.to).is_lt() {
                        last.to = range.to;
                    }
                }
                _ => apart.push(range),
            }
        }
        Self(apart)
    }

    pub fn as_slice(&self) -> &[ValueRange] {
        &self.0
    }

    pub fn contains(&self, value: &Value) -> bool {
        // A range that the value comes after stands before it.
        let place = |range: &ValueRange| range.place(value).reverse();
        self.0.binary_search_by(place).is_ok()
    }

    /// The values that are in both.
    pub fn and(&self, other: &Self) -> Self {
        let (mut left, mut right) = (self.0.as_slice(), other.0.as_slice());
        let mut both = Vec::new();
        while let (Some(l), Some(r)) = (left.first(), right.first()) {
            both.extend(l.and(r));
            // The one that ends first has nothing in common with a later one.
            if l.kind.cmp(&r.kind).then_with(|| ends(&l.to, &r.to)).is_le() {
                left = &left[1..];
            } else {
                right = &right[1..];
            }
        }
        Self(both)
    }

    /// As the value of a predicate, see [`PredicateOp::Within`].
    pub fn to_value(&self) -> Value {
        self.0.iter().map(ValueRange::to_value).collect()
    }

    /// The ranges [`Self::to_value`] wrote, or `None` for any other value.
    pub fn from_value(value: &Value) -> Option<Self> {
        let op = |name: &str| match name {
            "<" => Some(PredicateOp::Lt),
            "<=" => Some(PredicateOp::Le),
            ">" => Some(PredicateOp::Gt),
            ">=" => Some(PredicateOp::Ge),
            _ => None,
        };
        let mut ranges = Vec::new();
        for range in value.as_array()? {
            let comparisons = range.as_object()?.iter();
            let comparisons: Vec<_> = comparisons
                .map(|(name, bound)| Some((op(name)?, bound.clone())))
                .collect::<Option<_>>()?;
            ranges.extend(ValueRange::of(comparisons));
        }
        Some(Self::new(ranges))
    }
}

impl From<ValueRange> for ValueRanges {
    fn from(range: ValueRange) -> Self {
        Self(vec![range])
    }
}

#[cfg(test)]
#[path = "value_range_tests.rs"]
mod tests;
