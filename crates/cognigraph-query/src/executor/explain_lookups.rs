//! What a backend's EXPLAIN adds to the plan: the index a collection scan
//! can be read by, and under EXPLAIN ANALYZE the one it was read by.

use std::collections::HashMap;

use cognigraph_core::{GraphBackend, IndexLookup, PredicateOp};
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
    join: Vec<Vec<String>>,
}

/// Each FOR source in report order, with what a collection scan is read by.
fn scans(plan: &LogicalPlan, outer: Option<&Scope<'_, '_>>, out: &mut Vec<Option<Scan>>) {
    let first_site = out.len();
    for (index, op) in plan.body.iter().enumerate() {
        let scope = Scope::at(plan, index, first_site, outer);
        match op {
            PlanOp::For { var, source } => out.push(match source {
                PlanSource::CollectionScan { collection } => Some(Scan {
                    collection: collection.clone(),
                    predicates: analyze_scan(plan, index, var).predicates,
                    join: join_paths(var, &scope),
                }),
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

fn add_lookup(source: &mut Map<String, Value>, by: IndexLookup) {
    source.insert(
        "lookup".into(),
        json!({ "index": by.index, "field": by.field }),
    );
}

/// Plain EXPLAIN: name the first index that can answer a pushed equality or
/// list, or a join. It reads neither bind variables nor documents, so
/// whether a list or a join is short enough to be looked up is not known.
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
                add_lookup(source, IndexLookup { index, field });
                break;
            }
        }
    }
    Ok(())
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
        let by = backend
            .filter_index(collection, &filter.predicates)
            .await
            .map_err(backend_execution_error)?;
        if let Some(by) = by {
            add_lookup(source, by);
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
