//! The entries of an index in the order `SORT` puts values in, for ranges,
//! for a `SORT` with a `LIMIT` and for `MIN`, `MAX` and `COUNT`.
//!
//! They are kept in memory beside the entries `==` is looked up in, of a
//! unique index and a non-unique one alike. The first read that can use them
//! builds them from the documents (`candidates.rs`); from then on every write
//! keeps them current with the other entries (`indexes.rs`). The store holds
//! the definition of an index only, so its format says nothing of an order.

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, btree_set};
use std::ops::Bound;

use cognigraph_core::{
    ComparedField, FieldPredicate, IndexDef, PredicateOp, SortOrder, ValueRange, ValueRanges,
    is_looked_up, value_kind, value_order,
};
use serde_json::Value;

use super::indexes::{field_value, reads_marker};
use super::lookup_keys::names_field;
use super::vectors::EMBEDDING;

/// Collection -> index -> entries.
pub(super) type OrderedIndexes = HashMap<String, HashMap<String, Ordered>>;

/// A value of an entry, or a place between two kinds of value.
#[derive(Debug, Clone)]
enum Part {
    /// Before the values of this kind and after those of the kinds below it.
    Before(u8),
    Is(Value),
}

/// After every value.
const END: Part = Part::Before(u8::MAX);

impl Ord for Part {
    fn cmp(&self, other: &Self) -> Ordering {
        let place = |part: &Part| match part {
            Part::Before(kind) => (*kind, false),
            Part::Is(value) => (value_kind(value), true),
        };
        match (self, other) {
            (Part::Is(left), Part::Is(right)) => value_order(left, right),
            _ => place(self).cmp(&place(other)),
        }
    }
}

impl PartialOrd for Part {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Part {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Part {}

/// A document's values under the fields of an index, in their order.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Values(Box<[Part]>);

impl Values {
    /// `None` when a sparse index leaves the document out, as it does one
    /// without a field or with `null` there.
    pub(super) fn of(def: &IndexDef, doc: &Value) -> Option<Self> {
        let value = |field: &String| {
            let value = field_value(doc, field).unwrap_or(&Value::Null);
            (!(def.sparse && value.is_null())).then(|| Part::Is(value.clone()))
        };
        def.fields
            .iter()
            .map(value)
            .collect::<Option<_>>()
            .map(Self)
    }
}

/// Values, then the key of the document that has them.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Entry {
    values: Values,
    key: Box<str>,
}

impl Entry {
    pub(super) fn key(&self) -> &str {
        &self.key
    }

    /// The value of the field at this place of the index.
    fn value(&self, at: usize) -> Option<&Value> {
        match self.values.0.get(at)? {
            Part::Is(value) => Some(value),
            Part::Before(_) => None,
        }
    }
}

/// The entries from one place up to another.
#[derive(Debug)]
pub(super) struct Span {
    from: Entry,
    to: Entry,
}

fn place(values: impl IntoIterator<Item = Part>) -> Entry {
    // No key comes before the empty one.
    let (values, key) = (Values(values.into_iter().collect()), "".into());
    Entry { values, key }
}

#[derive(Debug, Default)]
pub(super) struct Ordered(BTreeSet<Entry>);

impl Ordered {
    pub(super) fn of(entries: Vec<(Values, String)>) -> Self {
        let entry = |(values, key): (Values, String)| Entry {
            values,
            key: key.into(),
        };
        Self(entries.into_iter().map(entry).collect())
    }

    pub(super) fn insert(&mut self, values: Values, key: &str) {
        let key = key.into();
        self.0.insert(Entry { values, key });
    }

    pub(super) fn remove(&mut self, values: Values, key: &str) {
        let key = key.into();
        self.0.remove(&Entry { values, key });
    }

    /// The entries of a span by value, equal values by key.
    pub(super) fn ascending<'a>(
        &'a self,
        span: &Span,
    ) -> impl Iterator<Item = &'a Entry> + use<'a> {
        let entries = (span.from < span.to).then(|| self.0.range(&span.from..&span.to));
        entries.into_iter().flatten()
    }

    /// The entries of a span from the last value to the first, equal values
    /// still by key.
    pub(super) fn descending<'a>(&'a self, span: Span) -> Descending<'a> {
        Descending {
            entries: &self.0,
            left: span,
            equal: None,
        }
    }
}

pub(super) struct Descending<'a> {
    entries: &'a BTreeSet<Entry>,
    left: Span,
    /// What is left of the documents with one value.
    equal: Option<btree_set::Range<'a, Entry>>,
}

impl<'a> Iterator for Descending<'a> {
    type Item = &'a Entry;

    fn next(&mut self) -> Option<&'a Entry> {
        loop {
            if let Some(entry) = self.equal.as_mut().and_then(Iterator::next) {
                return Some(entry);
            }
            let Span { from, to } = &mut self.left;
            if from >= to {
                return None;
            }
            let last = self.entries.range(&*from..&*to).next_back()?;
            let first = Entry {
                values: last.values.clone(),
                key: "".into(),
            };
            self.equal = Some(self.entries.range(&first..&*to));
            *to = first;
        }
    }
}

/// Whether an index can be kept in order: not one over the vector, which
/// reads leave out, nor one over its marker, which is never stored.
pub(super) fn keeps_order(def: &IndexDef) -> bool {
    let vector = |field: &String| field.split('.').next() == Some(EMBEDDING);
    !reads_marker(def) && !def.fields.iter().any(vector)
}

/// A comparison an index can find documents for, or `None`.
pub(super) type Compared<'p> = Option<(&'p [String], PredicateOp)>;

/// What an index is read in order for.
#[derive(Debug, Clone, Copy)]
pub(super) enum Purpose<'s> {
    /// The documents of a range.
    Range,
    /// The documents in the order of a sort.
    Sort(&'s SortOrder),
    /// The least or the greatest value of a field, `null` left out.
    Extreme(&'s Vec<String>),
    /// How many documents there are.
    Count,
}

impl<'s> Purpose<'s> {
    /// The fields whose order is wanted, if one is.
    pub(super) fn order(self) -> Option<&'s [Vec<String>]> {
        match self {
            Self::Sort(sort) => Some(&sort.paths),
            Self::Extreme(path) => Some(std::slice::from_ref(path)),
            Self::Range | Self::Count => None,
        }
    }
}

/// What an index in order makes of a filter: `==` on its first fields, then
/// ranges on the next one. The numbers are places in the filter.
#[derive(Debug)]
pub(super) struct Fit {
    pub equal: Vec<usize>,
    pub ranges: Vec<usize>,
}

impl Fit {
    pub(super) fn answers(&self) -> usize {
        self.equal.len() + self.ranges.len()
    }

    /// Whether every one of so many comparisons is among them. (An index may
    /// list a field twice, which answers one comparison.)
    pub(super) fn answers_all(&self, comparisons: usize) -> bool {
        (0..comparisons).all(|at| self.equal.contains(&at) || self.ranges.contains(&at))
    }

    /// How `def` can be read for the comparisons, of which `None` are those
    /// no index finds documents for, and for a purpose: `None` when it
    /// cannot, or when it lacks documents of the answer.
    pub(super) fn new(
        def: &IndexDef,
        filter: &[Compared<'_>],
        purpose: Purpose<'_>,
    ) -> Option<Self> {
        if (def.unique && def.fields.len() > 1) || !keeps_order(def) {
            return None;
        }
        // The places of the wanted comparisons with a field.
        let on = |field: &str, wanted: fn(PredicateOp) -> bool| -> Vec<usize> {
            let compares = |(at, compared): (usize, &Compared<'_>)| {
                let (path, op) = (*compared)?;
                (wanted(op) && names_field(path, field)).then_some(at)
            };
            filter.iter().enumerate().filter_map(compares).collect()
        };
        let is_equal = |op| op == PredicateOp::Eq;
        let equal: Vec<usize> = def
            .fields
            .iter()
            .map_while(|field| on(field, is_equal).first().copied())
            .collect();
        let rest = &def.fields[equal.len()..];
        let ranges = on(rest.first()?, PredicateOp::is_range);
        if let Some(order) = purpose.order() {
            // What `==` fixes is the same in every document.
            let fixed = &def.fields[..equal.len()];
            let mut sorted = order.iter();
            let mut by = sorted
                .by_ref()
                .filter(|path| !fixed.iter().any(|field| names_field(path, field)));
            // Were a field left, it would order equal documents, not their keys.
            let same = rest
                .iter()
                .all(|field| by.next().is_some_and(|path| names_field(path, field)));
            if !same || by.next().is_some() {
                return None;
            }
        } else if ranges.is_empty() && matches!(purpose, Purpose::Range) {
            return None;
        }
        // A sparse index has the documents with a value in every field. One
        // without a value is not the least or the greatest.
        let lacking = ranges.is_empty() && !matches!(purpose, Purpose::Extreme(_));
        if def.sparse && (rest.len() > 1 || lacking) {
            return None;
        }
        Some(Self { equal, ranges })
    }

    /// The place after the values that `==` gives the first fields.
    fn after_equal(&self, filter: &[FieldPredicate], rest: &[Part]) -> Entry {
        let equal = self.equal.iter().map(|&at| filter[at].value.clone());
        place(equal.map(Part::Is).chain(rest.iter().cloned()))
    }

    /// The least or the greatest value that `filter` leaves of the field after
    /// those with `==`, of equal ones that of the first key.
    pub(super) fn extreme<'a>(
        &self,
        entries: &'a Ordered,
        filter: &[FieldPredicate],
        greatest: bool,
    ) -> Option<&'a Value> {
        let mut spans = self.spans(filter);
        if self.ranges.is_empty() {
            // The kind that comes after `null`.
            let values = Part::Before(value_kind(&Value::Null) + 1);
            spans[0].from = self.after_equal(filter, &[values]);
        }
        let entry = if greatest {
            let mut last = spans.into_iter().rev();
            last.find_map(|span| entries.descending(span).next())
        } else {
            let mut first = spans.iter();
            first.find_map(|span| entries.ascending(span).next())
        };
        entry?.value(self.equal.len())
    }

    /// The entries `filter` names, in their order: one span for each range
    /// it leaves of the field after those with `==`, or all in one.
    pub(super) fn spans(&self, filter: &[FieldPredicate]) -> Vec<Span> {
        let after_equal = |rest: &[Part]| self.after_equal(filter, rest);
        let Some(ranges) = ranges_left(filter, &self.ranges) else {
            return vec![Span {
                from: after_equal(&[]),
                to: after_equal(&[END]),
            }];
        };
        let is = |value: &Value| Part::Is(value.clone());
        let span = |range: &ValueRange| {
            let from = match range.from() {
                Bound::Unbounded => vec![Part::Before(range.kind())],
                Bound::Included(value) => vec![is(value)],
                Bound::Excluded(value) => vec![is(value), END],
            };
            let to = match range.to() {
                Bound::Unbounded => vec![Part::Before(range.kind() + 1)],
                Bound::Included(value) => vec![is(value), END],
                Bound::Excluded(value) => vec![is(value)],
            };
            Span {
                from: after_equal(&from),
                to: after_equal(&to),
            }
        };
        ranges.as_slice().iter().map(span).collect()
    }
}

/// What the ranges at these places of a filter leave of a field when all of
/// them hold; `None` without a range.
pub(super) fn ranges_left(filter: &[FieldPredicate], at: &[usize]) -> Option<ValueRanges> {
    let ranges = at.iter().filter_map(|&at| filter[at].ranges());
    ranges.reduce(|left, right| left.and(&right))
}

/// The comparisons of a filter as [`Fit::new`] takes them.
pub(super) fn compared(filter: &[FieldPredicate]) -> Vec<Compared<'_>> {
    let filter = filter.iter();
    filter
        .map(|p| is_looked_up(p.op, &p.value).then_some((p.path.as_slice(), p.op)))
        .collect()
}

pub(super) fn compared_fields(filter: &[ComparedField]) -> Vec<Compared<'_>> {
    filter
        .iter()
        .map(|p| Some((p.path.as_slice(), p.op)))
        .collect()
}

#[cfg(test)]
#[path = "ordered_tests.rs"]
mod tests;
