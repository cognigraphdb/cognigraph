//! `MIN`, `MAX` and `COUNT` of the documents of a filter, told from what the
//! indexes hold: no document is read, not even when its value is the answer.
//!
//! That is done only where an index has exactly the documents of the filter:
//! nothing tests a document afterwards. The entries are held in memory and
//! read under one lock, so all the results are of the same moment.

use std::collections::BTreeSet;

use cognigraph_core::{
    CollectionType, ComparedField, FieldPredicate, IndexDef, IndexLookup, PredicateOp, Result,
    Summarized, Summary, is_looked_up, lookup_allowance,
};
use serde_json::Value;

use super::adjacency::AdjacencyIndex;
use super::candidates::{ADJACENCY, PRIMARY, Wanted, endpoint, lookup, lookup_built, lookup_by};
use super::indexes::index_name;
use super::lookup_keys::{MAX_LOOKUP_KEYS, compared_values, names_field, value_keys};
use super::ordered::{Compared, Purpose, compared_fields, keeps_order};
use super::ordered_read::Way;
use super::{NativeBackend, NativeState};

/// Where a result is known from.
enum Source<'a> {
    /// The number of documents in the collection.
    Whole,
    /// The edges at one end, those that leave a vertex or those that enter it.
    Ends { outbound: bool },
    /// The entries `==` is looked up in.
    Equal(&'a IndexDef),
    /// The entries in the order of their values, or the keys.
    Ordered(Way<'a>),
}

impl<'a> Source<'a> {
    /// The one for a result over the documents of `filter`.
    fn of(
        state: &'a NativeState,
        collection: &str,
        filter: &[Compared<'_>],
        wanted: &Summary,
    ) -> Option<Self> {
        let kind = state.collection_types.get(collection)?;
        let purpose = match wanted {
            Summary::Min(path) | Summary::Max(path) => Purpose::Extreme(path),
            Summary::Count => {
                if filter.is_empty() {
                    return Some(Self::Whole);
                }
                if let [Some((path, PredicateOp::Eq))] = filter
                    && *kind == CollectionType::Edge
                    && let Some(outbound) = endpoint(path)
                {
                    return Some(Self::Ends { outbound });
                }
                let mut defs = state.indexes.get(collection).into_iter().flatten();
                if let Some(def) = defs.find(|def| names_all(def, filter)) {
                    return Some(Self::Equal(def));
                }
                Purpose::Count
            }
        };
        Way::all(state, collection, filter, purpose)
            .into_iter()
            .find(|way| way.answers_all(filter.len()))
            .map(Self::Ordered)
    }

    fn by(&self) -> IndexLookup {
        match self {
            Self::Whole => lookup(PRIMARY, &["_key".to_string()]),
            Self::Ends { outbound } => {
                let end = if *outbound { "_from" } else { "_to" };
                lookup(ADJACENCY, &[end.to_string()])
            }
            Self::Equal(def) => lookup_by(def),
            Self::Ordered(way) => way.by(),
        }
    }

    /// The entries that have to be built first.
    fn missing(&self, state: &NativeState, collection: &str) -> Option<Wanted> {
        match self {
            Self::Equal(def) if !lookup_built(state, collection, &index_name(def)) => {
                Some(Wanted::Equal((*def).clone()))
            }
            Self::Ordered(way) => way.missing(state, collection),
            _ => None,
        }
    }

    /// The result, or `None` when the constants of the filter are not among
    /// those an index finds.
    fn tell(
        &self,
        state: &NativeState,
        collection: &str,
        filter: &[FieldPredicate],
        wanted: &Summary,
        edges: Option<&AdjacencyIndex>,
    ) -> Option<Value> {
        let count = match self {
            Self::Whole => state.document_count(collection)?,
            Self::Ends { outbound } => {
                let vertex = filter.first()?.value.as_str()?;
                edges?.degree(vertex, *outbound)
            }
            Self::Equal(def) => {
                let lists = filter.iter().any(|p| p.op == PredicateOp::In);
                let most = match lists {
                    true => lookup_allowance(state.document_count(collection)?),
                    false => MAX_LOOKUP_KEYS,
                };
                let keys = value_keys(&compared_values(def, filter, lists, most)?)?;
                let entries = state.lookups.get(collection)?.get(&index_name(def))?;
                let held = keys.iter().filter_map(|key| entries.get(key));
                held.map(BTreeSet::len).sum()
            }
            Self::Ordered(way) => match wanted {
                Summary::Count => way.keys(state, collection, filter, false).count(),
                Summary::Min(_) | Summary::Max(_) => {
                    let greatest = matches!(wanted, Summary::Max(_));
                    let value = way.extreme(state, collection, filter, greatest);
                    return Some(value.unwrap_or(Value::Null));
                }
            },
        };
        Some(Value::from(count))
    }
}

/// Whether `==` or a list on each field of an index that is not unique is all
/// there is to `filter`: then its entries for those values are the documents.
/// No two comparisons may be on one field, since only the first would count.
fn names_all(def: &IndexDef, filter: &[Compared<'_>]) -> bool {
    let field = |compared: &Compared<'_>| {
        let (path, op) = (*compared)?;
        let known = matches!(op, PredicateOp::Eq | PredicateOp::In);
        let mut fields = def.fields.iter();
        fields.position(|field| known && names_field(path, field))
    };
    let compared: Option<BTreeSet<usize>> = filter.iter().map(field).collect();
    !def.unique
        && keeps_order(def)
        && filter.len() == def.fields.len()
        && compared.is_some_and(|compared| compared.len() == def.fields.len())
}

/// The comparisons an index may find documents for, a list among them.
fn compared(filter: &[FieldPredicate]) -> Vec<Compared<'_>> {
    let known = |p: &FieldPredicate| p.op == PredicateOp::In || is_looked_up(p.op, &p.value);
    let filter = filter.iter();
    filter
        .map(|p| known(p).then_some((p.path.as_slice(), p.op)))
        .collect()
}

/// The sources of all of `wanted`.
fn sources<'a>(
    state: &'a NativeState,
    collection: &str,
    filter: &[Compared<'_>],
    wanted: &[Summary],
) -> Option<Vec<Source<'a>>> {
    let source = |wanted| Source::of(state, collection, filter, wanted);
    wanted.iter().map(source).collect()
}

impl NativeBackend {
    pub(super) fn summary_indexes_impl(
        &self,
        collection: &str,
        filter: &[ComparedField],
        wanted: &[Summary],
    ) -> Result<Option<Vec<IndexLookup>>> {
        let state = self.read_state()?;
        let sources = sources(&state, collection, &compared_fields(filter), wanted);
        Ok(sources.map(|sources| sources.iter().map(Source::by).collect()))
    }

    pub(super) fn summarize_impl(
        &self,
        collection: &str,
        predicates: &[FieldPredicate],
        wanted: &[Summary],
    ) -> Result<Option<Vec<Summarized>>> {
        let filter = compared(predicates);
        let mut state = self.read_state()?;
        let mut edges = None;
        loop {
            let Some(sources) = sources(&state, collection, &filter, wanted) else {
                return Ok(None);
            };
            let mut missing: Vec<Wanted> = Vec::new();
            for wanted in sources.iter().filter_map(|s| s.missing(&state, collection)) {
                if !missing.contains(&wanted) {
                    missing.push(wanted);
                }
            }
            let at_ends = |source: &Source<'_>| matches!(source, Source::Ends { .. });
            let wants_edges = edges.is_none() && sources.iter().any(at_ends);
            if missing.is_empty() && !wants_edges {
                let tell = |(source, wanted): (&Source<'_>, &Summary)| {
                    let edges = edges.as_deref();
                    let value = source.tell(&state, collection, predicates, wanted, edges)?;
                    let by = source.by();
                    Some(Summarized { value, by })
                };
                return Ok(sources.iter().zip(wanted).map(tell).collect());
            }
            drop(sources);
            drop(state);
            if missing.is_empty() {
                // The index of the edges comes with the state it is of.
                let (current, mut indexes) = self.read_with_adjacency(&[collection])?;
                (state, edges) = (current, indexes.pop());
            } else {
                self.build_lookups(collection, &missing)?;
                (state, edges) = (self.read_state()?, None);
            }
        }
    }
}
