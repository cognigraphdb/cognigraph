//! What a backend's EXPLAIN adds to the plan: the index a collection scan
//! can be read by, and under EXPLAIN ANALYZE the one it was read by.

use std::collections::HashMap;

use cognigraph_core::{
    ComparedField, GraphBackend, IndexLookup, PredicateOp, SortOrder, is_looked_up,
};
use serde_json::{Map, Value, json};

use crate::comparison::{PushPredicate, PushValue};
use crate::planner::{LogicalPlan, PlanOp, PlanSource};

use super::join_values::{Scope, join_paths};
use super::pushdown::analyze_scan;
use super::run::SiteFilter;
use super::{ExecutionError, backend_execution_error};

/// A collection scan of the plan.
struct Scan {
    collection: String,
    predicates: Vec<PushPredicate>,
    /// The SORT whose first rows are all the query needs.
    sort: Option<SortOrder>,
    join: Vec<Vec<String>>,
}

impl Scan {
    /// The comparisons an index may be read for. One with a bind variable is
    /// taken to be: its value is not known yet.
    fn compared(&self) -> Vec<ComparedField> {
        let looked_up = |p: &&PushPredicate| match &p.value {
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

/// Each FOR source in report order, with what a collection scan is read by.
fn scans(plan: &LogicalPlan, outer: Option<&Scope<'_, '_>>, out: &mut Vec<Option<Scan>>) {
    let first_site = out.len();
    for (index, op) in plan.body.iter().enumerate() {
        let scope = Scope::at(plan, index, first_site, outer);
        match op {
            PlanOp::For { var, source } => out.push(match source {
                PlanSource::CollectionScan { collection } => {
                    let pushdown = analyze_scan(plan, index, var);
                    Some(Scan {
                        collection: collection.clone(),
                        predicates: pushdown.predicates,
                        sort: pushdown.sorted.map(|(order, _)| order),
                        join: join_paths(var, &scope),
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

/// `sort` is the SORT the index was read in the order of.
fn add_lookup(source: &mut Map<String, Value>, by: IndexLookup, sort: Option<&SortOrder>) {
    let mut lookup = json!({ "index": by.index, "field": by.field });
    if let Some(sort) = sort {
        lookup["order"] = json!(sort.direction());
    }
    source.insert("lookup".into(), lookup);
}

/// Plain EXPLAIN: name an index that has the order of the SORT, or the first
/// that can answer a pushed equality or list, or a join, or else one for a
/// range. It reads neither bind variables nor documents, so whether a list,
/// a join or a range is short enough to be looked up is not known, nor
/// whether the rows of an equality are so few that they are sorted instead.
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
        let compared = scan.compared();
        let in_order = |sort| backend.ordered_index(&scan.collection, &compared, sort);
        let sorted = match &scan.sort {
            Some(sort) => in_order(Some(sort))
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
        } else if let Some(found) = in_order(None).await.map_err(backend_execution_error)? {
            add_lookup(source, found.by, None);
        }
    }
    Ok(())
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
    for (path, value) in pushed.chain(scan.join.iter().map(|path| (path, None))) {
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
/// values of a join it was read for.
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
        let mut values: Map<String, Value> = Map::new();
        for joined in filter.joined() {
            let count = match (&joined.op, &joined.value) {
                (PredicateOp::In, Value::Array(values)) => values.len(),
                _ => 1,
            };
            let field = joined.path.join(".");
            let known = values.get(&field).and_then(Value::as_u64);
            if known.is_none_or(|known| known > count as u64) {
                values.insert(field, json!(count));
            }
        }
        if !values.is_empty() {
            source.insert("join_values".into(), Value::Object(values));
        }
    }
    Ok(())
}
