//! Reads that follow an index in order (`ordered.rs`), or the keys of a
//! collection: the documents of a range, and the first ones of a `SORT` with
//! a `LIMIT`. They give the rows a scan and a sort would, so whether one is
//! made is a matter of cost: a document read by its key costs more than one
//! met in a scan, and [`lookup_allowance`] says how many of them are worth it.

use std::ops::Bound;

use cognigraph_core::{
    ComparedField, FieldPredicate, IndexDef, IndexLookup, OrderedIndex, PredicateOp, PredicateSet,
    Result, SortOrder, SortedDocuments, lookup_allowance, project_fields,
};
use serde_json::Value;

use super::candidates::{Candidates, PRIMARY, Wanted, is_key, lookup, lookup_by};
use super::indexed_read::Row;
use super::indexes::index_name;
use super::ordered::{
    Compared, Entry, Fit, Ordered, Purpose, compared, compared_fields, ranges_left,
};
use super::{NativeBackend, NativeState};

/// The most documents that are read by their keys without asking whether
/// fewer would do.
const HANDFUL: usize = 16;

/// The bound of a range of texts.
fn text(bound: Bound<&Value>) -> Bound<&str> {
    bound.map(|value| value.as_str().unwrap_or_default())
}

/// How a collection can be read in order.
pub(super) enum Way<'a> {
    /// By `_key`, for the comparisons at these places of the filter.
    Key(Vec<usize>),
    Index(&'a IndexDef, Fit),
}

impl<'a> Way<'a> {
    /// Every way for a filter and a purpose.
    pub(super) fn all(
        state: &'a NativeState,
        collection: &str,
        filter: &[Compared<'_>],
        purpose: Purpose<'_>,
    ) -> Vec<Self> {
        if !state.collection_types.contains_key(collection) {
            return Vec::new();
        }
        let on_key = |(at, compared): (usize, &Compared<'_>)| {
            let (path, op) = (*compared)?;
            (op.is_range() && is_key(path)).then_some(at)
        };
        let ranges: Vec<usize> = filter.iter().enumerate().filter_map(on_key).collect();
        let by_key = match purpose.order() {
            Some(order) => matches!(order, [path] if is_key(path)),
            None => !ranges.is_empty(),
        };
        let defs = state.indexes.get(collection).into_iter().flatten();
        let fits = defs.filter_map(|def| Some(Way::Index(def, Fit::new(def, filter, purpose)?)));
        by_key
            .then_some(Way::Key(ranges))
            .into_iter()
            .chain(fits)
            .collect()
    }

    /// The one that answers most of the filter, the first of equal ones.
    fn best(ways: Vec<Self>) -> Option<Self> {
        ways.into_iter().rev().max_by_key(Way::answers)
    }

    fn answers(&self) -> usize {
        match self {
            Way::Key(ranges) => ranges.len(),
            Way::Index(_, fit) => fit.answers(),
        }
    }

    /// Whether its documents are those of all so many comparisons.
    pub(super) fn answers_all(&self, comparisons: usize) -> bool {
        match self {
            Way::Key(ranges) => ranges.len() == comparisons,
            Way::Index(_, fit) => fit.answers_all(comparisons),
        }
    }

    pub(super) fn by(&self) -> IndexLookup {
        match self {
            Way::Key(_) => lookup(PRIMARY, &["_key".to_string()]),
            Way::Index(def, _) => lookup_by(def),
        }
    }

    /// The index that has to be put in order first.
    pub(super) fn missing(&self, state: &NativeState, collection: &str) -> Option<Wanted> {
        match self {
            Way::Index(def, _) if state.ordered_entries(collection, def).is_none() => {
                Some(Wanted::Order((*def).clone()))
            }
            _ => None,
        }
    }

    /// The least or the greatest value of the field in the order of which the
    /// documents are.
    pub(super) fn extreme(
        &self,
        state: &NativeState,
        collection: &str,
        filter: &[FieldPredicate],
        greatest: bool,
    ) -> Option<Value> {
        match self {
            Way::Key(_) => {
                let mut keys = self.keys(state, collection, filter, greatest);
                Some(keys.next()?.into())
            }
            Way::Index(def, fit) => {
                let entries = state.ordered_entries(collection, def)?;
                fit.extreme(entries, filter, greatest).cloned()
            }
        }
    }

    /// How many ranges the rows of a join ask for: each is looked up by
    /// itself.
    fn lookups(&self, filter: &[FieldPredicate]) -> usize {
        let (Way::Key(ranges) | Way::Index(_, Fit { ranges, .. })) = self;
        let listed = ranges.iter().map(|&at| &filter[at]);
        listed
            .filter(|p| p.op == PredicateOp::Within)
            .filter_map(|p| p.value.as_array().map(Vec::len))
            .sum()
    }

    /// The keys of the documents, in order.
    pub(super) fn keys<'s>(
        &self,
        state: &'s NativeState,
        collection: &str,
        filter: &[FieldPredicate],
        descending: bool,
    ) -> Box<dyn Iterator<Item = &'s str> + 's> {
        match self {
            Way::Key(ranges) => {
                let Some(ranges) = ranges_left(filter, ranges) else {
                    let all = (Bound::Unbounded, Bound::Unbounded);
                    let keys = state.key_range(collection, all);
                    return if descending {
                        Box::new(keys.rev())
                    } else {
                        keys
                    };
                };
                let mut found: Vec<_> = ranges
                    .as_slice()
                    .iter()
                    // A key is a text, and nothing else is in an order with one.
                    .filter(|range| range.is_of_texts())
                    .map(|range| {
                        let bounds = (text(range.from()), text(range.to()));
                        state.key_range(collection, bounds)
                    })
                    .collect();
                if descending {
                    found.reverse();
                    Box::new(found.into_iter().flat_map(Iterator::rev))
                } else {
                    Box::new(found.into_iter().flatten())
                }
            }
            Way::Index(def, fit) => {
                let Some(entries) = state.ordered_entries(collection, def) else {
                    return Box::new(std::iter::empty());
                };
                let spans = fit.spans(filter).into_iter();
                if descending {
                    let found = spans.rev().flat_map(|span| entries.descending(span));
                    Box::new(found.map(Entry::key))
                } else {
                    let found = spans.flat_map(|span| entries.ascending(&span));
                    Box::new(found.map(Entry::key))
                }
            }
        }
    }
}

impl NativeState {
    pub(super) fn ordered_entries(&self, collection: &str, def: &IndexDef) -> Option<&Ordered> {
        self.ordered.get(collection)?.get(&index_name(def))
    }

    /// The keys of a collection between two bounds, the first of which is not
    /// after the second.
    fn key_range<'s>(
        &'s self,
        collection: &str,
        range: (Bound<&str>, Bound<&str>),
    ) -> Box<dyn DoubleEndedIterator<Item = &'s str> + 's> {
        if let Some(keys) = self.keys.get(collection) {
            return Box::new(keys.range::<str, _>(range).map(String::as_str));
        }
        match self.collections.get(collection) {
            Some(rows) => Box::new(rows.range::<str, _>(range).map(|(key, _)| key.as_str())),
            None => Box::new(std::iter::empty()),
        }
    }
}

/// The documents of the ranges of a filter, when an index names them and they
/// come to no more than `most` with the ranges that rows ask for; the
/// narrowest ones. `Err` with the indexes to put in order first.
pub(super) fn by_range(
    state: &NativeState,
    collection: &str,
    predicates: &[FieldPredicate],
    most: usize,
) -> std::result::Result<Option<Candidates>, Vec<Wanted>> {
    let ways = Way::all(state, collection, &compared(predicates), Purpose::Range);
    let missing: Vec<Wanted> = ways
        .iter()
        .filter_map(|way| way.missing(state, collection))
        .collect();
    if !missing.is_empty() {
        return Err(missing);
    }
    let mut narrowest: Option<(Vec<&str>, &Way<'_>)> = None;
    for way in &ways {
        let Some(most) = most.checked_sub(way.lookups(predicates)) else {
            continue;
        };
        let most = narrowest
            .as_ref()
            .map_or(most, |(keys, _)| keys.len().min(most));
        let keys = way.keys(state, collection, predicates, false);
        let keys: Vec<&str> = keys.take(most.saturating_add(1)).collect();
        if keys.len() < most || (keys.len() == most && narrowest.is_none()) {
            narrowest = Some((keys, way));
        }
    }
    Ok(narrowest.map(|(mut keys, way)| {
        keys.sort_unstable();
        Candidates {
            keys: keys.into_iter().map(str::to_string).collect(),
            by: Some(way.by()),
        }
    }))
}

/// The index that the ranges of a filter would be read by.
pub(super) fn range_index(
    state: &NativeState,
    collection: &str,
    predicates: &[FieldPredicate],
) -> Option<IndexLookup> {
    let ways = Way::all(state, collection, &compared(predicates), Purpose::Range);
    Way::best(ways).map(|way| way.by())
}

/// Whether a range is worth looking for beside an equality that names
/// `equal` documents.
pub(super) fn may_be_narrower(equal: usize) -> bool {
    equal > HANDFUL
}

/// Whether to stop looking for `limit` rows in order, `found` of them after
/// `read` documents: at the most that single reads are worth, or sooner when
/// it is plain that they will not do.
fn give_up(read: usize, found: usize, limit: usize, most: usize) -> bool {
    read >= most || (read >= most / 8 && found * most < limit * read)
}

impl NativeBackend {
    pub(super) fn ordered_index_impl(
        &self,
        collection: &str,
        filter: &[ComparedField],
        sort: Option<&SortOrder>,
    ) -> Result<Option<OrderedIndex>> {
        let state = self.read_state()?;
        let purpose = sort.map_or(Purpose::Range, Purpose::Sort);
        let ways = Way::all(&state, collection, &compared_fields(filter), purpose);
        Ok(Way::best(ways).map(|way| OrderedIndex {
            by: way.by(),
            answers: way.answers(),
        }))
    }

    pub(super) fn list_documents_sorted_impl(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
        sort: &SortOrder,
        fields: Option<&[String]>,
        limit: usize,
    ) -> Result<Option<SortedDocuments>> {
        let compared = compared(predicates);
        let mut looked_up = false;
        // How far a paged read goes, which copies the keys, when it was too
        // short at first.
        let mut reach = None;
        let mut state = self.read_state()?;
        loop {
            let documents = state.document_count(collection).unwrap_or(0);
            let most = lookup_allowance(documents);
            let ways = Way::all(&state, collection, &compared, Purpose::Sort(sort));
            let Some(way) = Way::best(ways).filter(|_| limit <= most) else {
                return Ok(None);
            };
            if let Some(missing) = way.missing(&state, collection) {
                drop(state);
                self.build_lookups(collection, &[missing])?;
                state = self.read_state()?;
                continue;
            }
            // The rest of the filter may name so few documents that reading
            // and sorting those is less than meeting `limit` of them, spread
            // over the collection as they are, on the way.
            let whole = way.answers() == predicates.len();
            if !whole && !looked_up {
                drop(state);
                let (current, found) = self.indexed_candidates(collection, predicates)?;
                let few = |found: usize| found.saturating_mul(found) <= limit * documents;
                if found.is_some_and(|found| few(found.keys.len())) {
                    return Ok(None);
                }
                (state, looked_up) = (current, true);
                continue;
            }

            let by = way.by();
            let prepared = PredicateSet::new(predicates);
            let pick = |keys: &mut dyn Iterator<Item = &str>,
                        row: &dyn Fn(&str) -> Result<Option<Value>>|
             -> Result<Option<Vec<Value>>> {
                let mut rows = Vec::with_capacity(limit);
                for (read, key) in keys.enumerate() {
                    if rows.len() == limit {
                        break;
                    }
                    if give_up(read, rows.len(), limit, most) {
                        return Ok(None);
                    }
                    rows.extend(row(key)?);
                }
                Ok(Some(rows))
            };
            let select = |doc: Row<'_>| {
                prepared.matches(&doc).then(|| match fields {
                    Some(fields) => project_fields(&doc, fields),
                    None => doc.into_value(),
                })
            };
            let rows = if self.paged() {
                // The state is not held while the store is read.
                let first = if whole { limit } else { limit * 4 + HANDFUL };
                let enough = reach.unwrap_or(first);
                let keys: Vec<String> = way
                    .keys(&state, collection, predicates, sort.descending)
                    .take(enough)
                    .map(str::to_string)
                    .collect();
                let stored = self.rows_of(state)?;
                let rows = pick(&mut keys.iter().map(String::as_str), &|key| {
                    Ok(stored.get(collection, key)?.and_then(select))
                })?;
                let short = rows.as_ref().is_some_and(|rows| rows.len() < limit);
                if short && keys.len() == enough {
                    // As far as it may go, and one key more, which tells the
                    // end of the index from giving up. That ends the search.
                    reach = Some(most + 1);
                    state = self.read_state()?;
                    continue;
                }
                rows
            } else {
                #[cfg(test)]
                self.pause_paged_test(super::paged_tests::PausePoint::IndexedRows);
                let mut keys = way.keys(&state, collection, predicates, sort.descending);
                pick(&mut keys, &|key| {
                    Ok(state
                        .row(collection, key)
                        .and_then(|doc| select(Row::Resident(doc))))
                })?
            };
            return Ok(rows.map(|documents| SortedDocuments { documents, by }));
        }
    }
}
