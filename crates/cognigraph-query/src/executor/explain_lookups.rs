//! What a backend's EXPLAIN adds to the plan: the index a collection scan
//! can be read by, or its results are known from, and under EXPLAIN ANALYZE
//! the one it was read by, or they were known from.

use std::collections::HashMap;

use cognigraph_core::{
    ComparedField, GraphBackend, IndexLookup, PredicateOp, SortOrder, Summary, is_looked_up,
};
use serde_json::{Map, Value, json};

use crate::comparison::{PushPredicate, PushValue};
use crate::planner::{LogicalPlan, PlanOp, PlanSource};

use super::join_values::{Asks, JoinKey, Scope, join_keys};
use super::pushdown::analyze_scan;
use super::run::SiteFilter;
use super::summary::{self, Asked};
use super::{ExecutionError, backend_execution_error};

/// A collection scan of the plan.
struct Scan {
    collection: String,
    predicates: Vec<PushPredicate>,
    /// The SORT whose first rows are all the query needs.
    sort: Option<SortOrder>,
    /// The results that are all it needs of the documents.
    asked: Option<Asked>,
    /// The fields that rows give values for, and those they give bounds for.
    joined: Vec<Vec<String>>,
    bounded: Vec<ComparedField>,
}

/// Whether an index may find the documents with a value of a list. The
/// value of a bind variable is not known yet.
fn is_listed(value: &PushValue) -> bool {
    let one = |value: &Value| is_looked_up(PredicateOp::Eq, value);
    match value {
        PushValue::Bind(_) => true,
        PushValue::Literal(list) => list.as_array().is_some_and(|items| items.iter().all(one)),
        PushValue::List(items) => items.iter().all(|item| match item {
            PushValue::Literal(value) => one(value),
            PushValue::Bind(_) => true,
            PushValue::List(_) => false,
        }),
    }
}

impl Scan {
    /// The comparisons an index may be read for. One with a bind variable is
    /// taken to be: its value is not known yet.
    fn compared(&self, lists: bool) -> Vec<ComparedField> {
        let looked_up = |p: &&PushPredicate| match &p.value {
            value if p.op == PredicateOp::In => lists && is_listed(value),
            PushValue::Literal(value) => is_looked_up(p.op, value),
            PushValue::Bind(_) => p.op == PredicateOp::Eq || p.op.is_range(),
            PushValue::List(_) => false,
        };
        let compared = |p: &PushPredicate| ComparedField {
            path: p.path.clone(),
            op: p.op,
        };
        self.predicates
            .iter()
            .filter(looked_up)
            .map(compared)
            .collect()
    }
}

/// What rows read before `var` tell of its fields: values, and bounds.
fn joined_fields(var: &str, scope: &Scope<'_, '_>) -> (Vec<Vec<String>>, Vec<ComparedField>) {
    let (mut joined, mut bounded) = (Vec::new(), Vec::new());
    for JoinKey { path, asks, .. } in join_keys(var, scope) {
        match asks {
            Asks::Value(_) | Asks::Listed(_) => joined.push(path),
            Asks::Within(_) => bounded.push(ComparedField {
                path,
                op: PredicateOp::Within,
            }),
        }
    }
    joined.sort();
    (joined, bounded)
}

/// Each FOR source in report order, with what a collection scan is read by.
fn scans(plan: &LogicalPlan, outer: Option<&Scope<'_, '_>>, out: &mut Vec<Option<Scan>>) {
    let first_site = out.len();
    for (index, op) in plan.body.iter().enumerate() {
        let scope = Scope::at(plan, index, first_site, outer);
        match op {
            PlanOp::For { var, source } => out.push(match source {
                PlanSource::CollectionScan { collection } => {
                    let pushdown = analyze_scan(plan, index, var);
                    let (joined, bounded) = joined_fields(var, &scope);
                    Some(Scan {
                        collection: collection.clone(),
                        asked: summary::asked(plan, var, &pushdown),
                        predicates: pushdown.predicates,
                        sort: pushdown.sorted.map(|(order, _)| order),
                        joined,
                        bounded,
                    })
                }
                _ => None,
            }),
            PlanOp::LetSubquery { plan: subplan, .. } => scans(subplan, Some(&scope), out),
            _ => {}
        }
    }
}

fn sources(report: &mut [Value]) -> impl Iterator<Item = &mut Map<String, Value>> {
    report
        .first_mut()
        .and_then(|report| report.get_mut("sources"))
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object_mut)
}

/// The indexes that the results of the COLLECT are known from.
fn add_known(source: &mut Map<String, Value>, known: Vec<(String, IndexLookup)>) {
    let known = known.into_iter().map(|(name, by)| {
        let by = json!({ "index": by.index, "field": by.field });
        (name, by)
    });
    source.insert("aggregates".into(), Value::Object(known.collect()));
}

/// `sort` is the SORT the index was read in the order of.
fn add_lookup(source: &mut Map<String, Value>, by: IndexLookup, sort: Option<&SortOrder>) {
    let mut lookup = json!({ "index": by.index, "field": by.field });
    if let Some(sort) = sort {
        lookup["order"] = json!(sort.direction());
    }
    source.insert("lookup".into(), lookup);
}

/// Plain EXPLAIN: name an index that has the order of the SORT, or the first
/// that can answer a pushed equality or list, or a join on one, or else one
/// for a range, be it of the query or of the rows of a join. It reads neither
/// bind variables nor documents, so whether a list, a join or a range is short
/// enough to be looked up is not known, nor whether the rows of an equality
/// are so few that they are sorted instead.
pub(super) async fn add_usable_indexes(
    plan: &LogicalPlan,
    backend: &dyn GraphBackend,
    report: &mut [Value],
) -> Result<(), ExecutionError> {
    let mut sites = Vec::new();
    scans(plan, None, &mut sites);
    for (source, site) in sources(report).zip(sites) {
        let Some(scan) = site else {
            continue;
        };
        if let Some(known) = summary_indexes(&scan, backend).await? {
            add_known(source, known);
            continue;
        }
        let mut compared = scan.compared(false);
        let sorted = match &scan.sort {
            Some(sort) => backend
                .ordered_index(&scan.collection, &compared, Some(sort))
                .await
                .map_err(backend_execution_error)?,
            None => None,
        };
        // Rows it has to skip may be too many when another index finds some.
        let (sorted, spare) = match sorted {
            Some(found) if found.answers == scan.predicates.len() => (Some(found), None),
            found => (None, found),
        };
        if let Some(found) = sorted {
            add_lookup(source, found.by, scan.sort.as_ref());
        } else if let Some(by) = equality_index(&scan, backend).await? {
            add_lookup(source, by, None);
        } else if let Some(found) = spare {
            add_lookup(source, found.by, scan.sort.as_ref());
        } else {
            compared.extend(scan.bounded);
            let ranged = backend.ordered_index(&scan.collection, &compared, None);
            if let Some(found) = ranged.await.map_err(backend_execution_error)? {
                add_lookup(source, found.by, None);
            }
        }
    }
    Ok(())
}

/// The results of a COLLECT that need no document, with their indexes.
async fn summary_indexes(
    scan: &Scan,
    backend: &dyn GraphBackend,
) -> Result<Option<Vec<(String, IndexLookup)>>, ExecutionError> {
    let compared = scan.compared(true);
    let Some(asked) = &scan.asked else {
        return Ok(None);
    };
    if compared.len() < scan.predicates.len() {
        return Ok(None);
    }
    let wanted: Vec<Summary> = asked.iter().map(|(_, wanted)| wanted.clone()).collect();
    let by = backend
        .summary_indexes(&scan.collection, &compared, &wanted)
        .await
        .map_err(backend_execution_error)?;
    Ok(by.map(|by| summary::named(asked.clone(), by)))
}

/// The first index that can answer an equality, a list or a join.
async fn equality_index(
    scan: &Scan,
    backend: &dyn GraphBackend,
) -> Result<Option<IndexLookup>, ExecutionError> {
    let pushed = scan.predicates.iter().filter_map(|p| {
        let literal = match &p.value {
            PushValue::Literal(value) => Some(value),
            PushValue::Bind(_) | PushValue::List(_) => None,
        };
        match p.op {
            PredicateOp::Eq => Some((&p.path, literal)),
            PredicateOp::In => Some((&p.path, None)),
            _ => None,
        }
    });
    for (path, value) in pushed.chain(scan.joined.iter().map(|path| (path, None))) {
        let index = backend
            .equality_index(&scan.collection, path, value)
            .await
            .map_err(backend_execution_error)?;
        if let Some(index) = index {
            let field = path.join(".");
            return Ok(Some(IndexLookup { index, field }));
        }
    }
    Ok(None)
}

/// EXPLAIN ANALYZE: the index each collection was read by, and how many
/// values or ranges of a join it was read for.
pub(super) async fn add_reads(
    filters: HashMap<usize, SiteFilter>,
    backend: &dyn GraphBackend,
    report: &mut [Value],
) -> Result<(), ExecutionError> {
    for (site, source) in sources(report).enumerate() {
        let (Some(filter), Some(collection)) = (
            filters.get(&site),
            source.get("collection").and_then(Value::as_str),
        ) else {
            continue;
        };
        if !filter.known.is_empty() {
            add_known(source, filter.known.clone());
            continue;
        }
        if let Some((by, sort)) = &filter.in_order {
            add_lookup(source, by.clone(), Some(sort));
        } else {
            let by = backend
                .filter_index(collection, &filter.predicates)
                .await
                .map_err(backend_execution_error)?;
            if let Some(by) = by {
                add_lookup(source, by, None);
            }
        }
        // Of two conditions on a field the shorter list is the one to know.
        let (mut values, mut ranges) = (Map::new(), Map::new());
        for joined in filter.joined() {
            let count = match (&joined.op, &joined.value) {
                (PredicateOp::In | PredicateOp::Within, Value::Array(items)) => items.len(),
                _ => 1,
            };
            let counts = match joined.op {
                PredicateOp::Within => &mut ranges,
                _ => &mut values,
            };
            let field = joined.path.join(".");
            let known = counts.get(&field).and_then(Value::as_u64);
            if known.is_none_or(|known| known > count as u64) {
                counts.insert(field, json!(count));
            }
        }
        for (name, counts) in [("join_values", values), ("join_ranges", ranges)] {
            if !counts.is_empty() {
                source.insert(name.into(), Value::Object(counts));
            }
        }
    }
    Ok(())
}
