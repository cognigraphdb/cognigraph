//! Materialization: the engine-specific phase. Every For site (subquery
//! plans included, in pre-order) fetches its rows ONCE — decision 4's
//! materialize-once rule — with per-site projection/filter/limit pushdown
//! for backend collection scans. A pushed predicate names constants, or all
//! the values the rows around the site have (see `join_values.rs`), so a
//! site's materialization is valid for every (re-)execution of the plan
//! around it, correlated subqueries included.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use serde_json::Value;

use crate::ast::{LimitClause, ObjectField};
use crate::comparison::resolve_predicates;
use crate::planner::{LogicalPlan, PlanOp, PlanSource};
use crate::search_options::{self, TEXT_SEARCH, VECTOR_SEARCH};
use cognigraph_core::{GraphBackend, Summary, VectorSearchOpts};

use super::backend_execution_error;
use super::join_values::{Scope, join_keys};
use super::join_walk::narrow;
use super::pushdown::{
    analyze_scan, resolve_push_number, traversal_min_confidence, vector_threshold,
};
use super::run::{Materialized, RunCx, SiteFilter, SiteRows, count_op_sites, deferred_split};
use super::summary;
use super::text_source::TextSource;
use super::top_k::top_k;
use super::traversal;
use super::traversal_ends::{EndIds, Route, is_correlated};
use super::vector_source::VectorSource;
use super::{BindVars, Env, ExecutionError, InMemoryDataset, validation};

// ---------------------------------------------------------------------------
// Backend materialization (async)
// ---------------------------------------------------------------------------

/// Reads the sources of a plan, except those of the part of its body that
/// runs after `LIMIT`: [`materialize_deferred`] does, for the rows left.
pub(super) async fn materialize_backend(
    plan: &LogicalPlan,
    backend: &dyn GraphBackend,
    cx: &RunCx<'_>,
) -> Result<Materialized, ExecutionError> {
    let mut sites = Materialized::new();
    let mut reading = Reading {
        backend,
        cx,
        sites: &mut sites,
        standing: &mut [],
    };
    reading.body(plan, 0..deferred_split(plan), 0, None).await?;
    Ok(sites)
}

/// Reads what `plan` moved past `LIMIT`, for the `rows` that passed it.
pub(super) async fn materialize_deferred(
    plan: &LogicalPlan,
    backend: &dyn GraphBackend,
    cx: &RunCx<'_>,
    sites: &mut Materialized,
    rows: &mut [Env],
) -> Result<(), ExecutionError> {
    let mut reading = Reading {
        backend,
        cx,
        sites,
        standing: rows,
    };
    let deferred = deferred_split(plan)..plan.body.len();
    reading.body(plan, deferred, 0, None).await
}

/// The sources of a plan, being read from a backend.
struct Reading<'a, 'q> {
    backend: &'a dyn GraphBackend,
    cx: &'a RunCx<'q>,
    sites: &'a mut Materialized,
    /// The rows that passed `LIMIT`.
    standing: &'a mut [Env],
}

impl Reading<'_, '_> {
    /// `first_site` is the site of the first source in the body.
    async fn body(
        &mut self,
        plan: &LogicalPlan,
        ops: Range<usize>,
        first_site: usize,
        outer: Option<&Scope<'_, '_>>,
    ) -> Result<(), ExecutionError> {
        let Self { backend, cx, .. } = *self;
        let mut site = first_site
            + plan.body[..ops.start]
                .iter()
                .map(count_op_sites)
                .sum::<usize>();
        for (index, op) in plan.body.iter().enumerate().take(ops.end).skip(ops.start) {
            let scope = Scope::at(plan, index, first_site, outer);
            match op {
                PlanOp::For { var, source } => {
                    let this_site = site;
                    site += 1;
                    match source {
                        PlanSource::CollectionScan { collection } => {
                            self.scan(&scope, index, var, collection, this_site).await?;
                        }
                        PlanSource::VectorSearch {
                            collection,
                            vector,
                            options,
                        } => {
                            let fetch_started = std::time::Instant::now();
                            let source = VectorSource {
                                var,
                                collection,
                                vector,
                                opts: vector_opts(plan, index, var, options, cx.bind_vars)?,
                            };
                            let rows = source.search_backend(backend, cx).await?;
                            cx.record_site(
                                this_site,
                                rows.len(),
                                fetch_started.elapsed().as_secs_f64() * 1000.0,
                            );
                            keep_site(cx, self.sites, this_site, SiteRows::Envs(rows))?;
                        }
                        PlanSource::TextSearch {
                            collection,
                            query,
                            fields,
                            options,
                        } => {
                            let fetch_started = std::time::Instant::now();
                            let options = search_options::read(TEXT_SEARCH, var, options)
                                .map_err(validation)?;
                            let source = TextSource {
                                var,
                                collection,
                                query,
                                fields,
                                top_k: top_k(plan, index, var, &options, cx.bind_vars)?,
                            };
                            let rows = source.search_backend(backend, cx).await?;
                            cx.record_site(
                                this_site,
                                rows.len(),
                                fetch_started.elapsed().as_secs_f64() * 1000.0,
                            );
                            keep_site(cx, self.sites, this_site, SiteRows::Envs(rows))?;
                        }
                        PlanSource::Traversal {
                            edge_var,
                            path_var,
                            ends,
                            ..
                        } => {
                            let fetch_started = std::time::Instant::now();
                            let min_confidence = match traversal_min_confidence(plan, source) {
                                Some(value) => resolve_push_number(&value, cx.bind_vars)?,
                                None => None,
                            };
                            let route = Route::new(source, min_confidence, cx.bind_vars)?;
                            // An end that reads the enclosing row has no value yet
                            // — it is resolved per row during the run (D2).
                            if is_correlated(ends) {
                                EndIds::check_constant(ends, &cx.eval())?;
                                self.sites.insert(
                                    this_site,
                                    SiteRows::CorrelatedTraversal {
                                        route,
                                        bind_edge: !is_synthetic_var(edge_var),
                                        bind_path: !is_synthetic_var(path_var),
                                    },
                                );
                                continue;
                            }
                            let ends = EndIds::fixed(ends, &cx.eval())?;
                            cx.begin_source_read(None)?;
                            ends.charge_search(cx)?;
                            let paths = backend
                                .traverse(&ends.start, &route.between(&ends))
                                .await
                                .map_err(backend_execution_error)?;
                            ends.charge_paths(paths.len(), cx)?;
                            cx.record_site(
                                this_site,
                                paths.len(),
                                fetch_started.elapsed().as_secs_f64() * 1000.0,
                            );
                            // Bind only what the query can read, as a correlated
                            // traversal does: an edge or path it did not name is
                            // neither built nor kept (serializing a path copies
                            // every vertex and edge on it).
                            let bind_edge = !is_synthetic_var(edge_var);
                            let bind_path = !is_synthetic_var(path_var);
                            let envs = paths
                                .into_iter()
                                .map(|path| {
                                    let vertex = path
                                        .vertices
                                        .last()
                                        .map(|vertex| (**vertex).clone())
                                        .unwrap_or(Value::Null);
                                    let mut env = HashMap::from([(var.clone(), vertex.into())]);
                                    if bind_edge {
                                        let edge = path
                                            .edges
                                            .last()
                                            .map(|edge| (**edge).clone())
                                            .unwrap_or(Value::Null);
                                        env.insert(edge_var.clone(), edge.into());
                                    }
                                    if bind_path {
                                        let path_value =
                                            serde_json::to_value(path).unwrap_or(Value::Null);
                                        env.insert(path_var.clone(), path_value.into());
                                    }
                                    env
                                })
                                .collect();
                            keep_site(cx, self.sites, this_site, SiteRows::Envs(envs))?;
                        }
                        // Runtime-only sources: nothing to materialize.
                        PlanSource::VarRef(_) | PlanSource::Expression(_) => {}
                    }
                }
                PlanOp::LetSubquery { plan: subplan, .. } => {
                    Box::pin(self.body(subplan, 0..subplan.body.len(), site, Some(&scope))).await?;
                    site += count_op_sites(op);
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Reads one collection, only the documents the query can use where that is
    /// known by now.
    async fn scan(
        &mut self,
        scope: &Scope<'_, '_>,
        index: usize,
        var: &str,
        collection: &str,
        site: usize,
    ) -> Result<(), ExecutionError> {
        let Self { backend, cx, .. } = *self;
        let plan = scope.plan;
        let pushdown = analyze_scan(plan, index, var);
        let fetch_len = |limit: &LimitClause| {
            super::limit::resolve_limit(limit, cx.bind_vars, plan.max_limit)
                .map(super::limit::ResolvedLimit::fetch_len)
        };
        let fetch_limit = pushdown.fetch_limit.as_ref().map(fetch_len).transpose()?;
        let mut predicates = resolve_predicates(&pushdown.predicates, cx.bind_vars)
            .map_err(ExecutionError::BindVariableNotFound)?;
        if let Some(asked) = summary::asked(plan, var, &pushdown) {
            cx.begin_source_read(None)?;
            let started = std::time::Instant::now();
            let wanted: Vec<Summary> = asked.iter().map(|(_, wanted)| wanted.clone()).collect();
            let found = backend.summarize(collection, &predicates, &wanted).await;
            if let Some(found) = found.map_err(backend_execution_error)? {
                let fetch_ms = started.elapsed().as_secs_f64() * 1000.0;
                let (values, by) = found.into_iter().map(|f| (f.value, f.by)).unzip();
                cx.record_site(site, 0, fetch_ms);
                let filter = SiteFilter {
                    predicates,
                    known: summary::named(asked, by),
                    ..SiteFilter::default()
                };
                cx.record_filter(site, filter);
                return keep_site(cx, self.sites, site, SiteRows::Summary(Arc::new(values)));
            }
        }
        // The values are held until the documents are read.
        let mark = cx.memory.mark();
        let keys = join_keys(var, scope);
        let joined = narrow(collection, &keys, backend, cx, self.sites, self.standing).await?;
        let joined_keys = joined.len();
        predicates.extend(joined);
        let fields = pushdown.fields.as_deref();
        let fetch_started = std::time::Instant::now();
        // Never fetch more than the source-row cap can admit.
        let sorted = match &pushdown.sorted {
            Some((order, limit)) => {
                let limit = cx.begin_source_read(Some(fetch_len(limit)?))?;
                let limit = limit.unwrap_or(usize::MAX);
                let found = backend
                    .list_documents_sorted(collection, &predicates, order, fields, limit)
                    .await
                    .map_err(backend_execution_error)?;
                found.map(|found| (found.documents, (found.by, order.clone())))
            }
            None => None,
        };
        let (rows, in_order) = match sorted {
            Some((rows, by)) => (rows, Some(by)),
            None => {
                let fetch_limit = cx.begin_source_read(fetch_limit)?;
                let rows = match (predicates.as_slice(), fields) {
                    ([], Some(fields)) => {
                        backend
                            .list_documents_projected(collection, fields, fetch_limit, None)
                            .await
                    }
                    ([], None) => backend.list_documents(collection, fetch_limit, None).await,
                    (predicates, fields) => {
                        backend
                            .list_documents_filtered(
                                collection,
                                predicates,
                                fields,
                                fetch_limit,
                                None,
                            )
                            .await
                    }
                };
                (rows.map_err(backend_execution_error)?, None)
            }
        };
        cx.memory.release_to(mark);
        cx.charge(rows.len())?;
        cx.record_site(
            site,
            rows.len(),
            fetch_started.elapsed().as_secs_f64() * 1000.0,
        );
        cx.record_filter(
            site,
            SiteFilter {
                predicates,
                joined: joined_keys,
                in_order,
                known: Vec::new(),
            },
        );
        keep_site(cx, self.sites, site, SiteRows::Docs(rows))
    }
}

// ---------------------------------------------------------------------------
// In-memory materialization (sync)
// ---------------------------------------------------------------------------

pub(super) fn materialize_memory(
    plan: &LogicalPlan,
    dataset: &InMemoryDataset,
    cx: &RunCx<'_>,
) -> Result<Materialized, ExecutionError> {
    let mut sites = Materialized::new();
    let mut site = 0usize;
    materialize_memory_plan(plan, dataset, cx, &mut sites, &mut site)?;
    Ok(sites)
}

fn materialize_memory_plan(
    plan: &LogicalPlan,
    dataset: &InMemoryDataset,
    cx: &RunCx<'_>,
    sites: &mut Materialized,
    site: &mut usize,
) -> Result<(), ExecutionError> {
    for (index, op) in plan.body.iter().enumerate() {
        match op {
            PlanOp::For { var, source } => {
                let this_site = *site;
                *site += 1;
                match source {
                    PlanSource::CollectionScan { collection } => {
                        let fetch_started = std::time::Instant::now();
                        let all = dataset.collection(collection)?;
                        // Never copy more than the source-row cap can admit,
                        // and count the copy before making it.
                        let source =
                            &all[..all.len().min(cx.fetch_allowance().unwrap_or(usize::MAX))];
                        cx.charge(source.len())?;
                        cx.memory.retain(super::run::docs_weight(source))?;
                        let rows: Vec<Value> = source.to_vec();
                        cx.record_site(
                            this_site,
                            rows.len(),
                            fetch_started.elapsed().as_secs_f64() * 1000.0,
                        );
                        sites.insert(this_site, SiteRows::Docs(rows));
                    }
                    PlanSource::VectorSearch {
                        collection,
                        vector,
                        options,
                    } => {
                        let fetch_started = std::time::Instant::now();
                        let source = VectorSource {
                            var,
                            collection,
                            vector,
                            opts: vector_opts(plan, index, var, options, cx.bind_vars)?,
                        };
                        let rows = source.search_memory(dataset, cx)?;
                        cx.record_site(
                            this_site,
                            rows.len(),
                            fetch_started.elapsed().as_secs_f64() * 1000.0,
                        );
                        keep_site(cx, sites, this_site, SiteRows::Envs(rows))?;
                    }
                    PlanSource::TextSearch {
                        collection,
                        query,
                        fields,
                        options,
                    } => {
                        let fetch_started = std::time::Instant::now();
                        let options =
                            search_options::read(TEXT_SEARCH, var, options).map_err(validation)?;
                        let source = TextSource {
                            var,
                            collection,
                            query,
                            fields,
                            top_k: top_k(plan, index, var, &options, cx.bind_vars)?,
                        };
                        let rows = source.search_memory(dataset, cx)?;
                        cx.record_site(
                            this_site,
                            rows.len(),
                            fetch_started.elapsed().as_secs_f64() * 1000.0,
                        );
                        keep_site(cx, sites, this_site, SiteRows::Envs(rows))?;
                    }
                    PlanSource::Traversal {
                        edge_var,
                        path_var,
                        ends,
                        ..
                    } => {
                        let route = Route::new(source, None, cx.bind_vars)?;
                        if is_correlated(ends) {
                            EndIds::check_constant(ends, &cx.eval())?;
                            sites.insert(
                                this_site,
                                SiteRows::CorrelatedTraversal {
                                    route,
                                    bind_edge: !is_synthetic_var(edge_var),
                                    bind_path: !is_synthetic_var(path_var),
                                },
                            );
                            continue;
                        }
                        let ends = EndIds::fixed(ends, &cx.eval())?;
                        ends.charge_search(cx)?;
                        let opts = route.between(&ends);
                        let envs: Vec<Env> = traversal::hits(dataset, &ends.start, &opts)?
                            .into_iter()
                            .map(|hit| {
                                [
                                    (var, Some(hit.vertex)),
                                    (edge_var, hit.edge),
                                    (path_var, hit.path),
                                ]
                                .into_iter()
                                .map(|(name, value)| {
                                    let value = value.map_or(Value::Null, Arc::unwrap_or_clone);
                                    (name.clone(), value.into())
                                })
                                .collect()
                            })
                            .collect();
                        ends.charge_paths(envs.len(), cx)?;
                        cx.record_site(this_site, envs.len(), 0.0);
                        keep_site(cx, sites, this_site, SiteRows::Envs(envs))?;
                    }
                    PlanSource::VarRef(_) | PlanSource::Expression(_) => {}
                }
            }
            PlanOp::LetSubquery { plan: subplan, .. } => {
                materialize_memory_plan(subplan, dataset, cx, sites, site)?;
            }
            _ => {}
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Helpers of both engines
// ---------------------------------------------------------------------------

pub(super) use crate::ast::is_synthetic_var;

pub(super) fn env_with(var: &str, value: Value) -> Env {
    HashMap::from([(var.to_string(), value.into())])
}

/// What a `VECTOR_SEARCH` asks its backend for: the options it was given,
/// and what the rest of the query lets the backend decide.
fn vector_opts(
    plan: &LogicalPlan,
    for_index: usize,
    var: &str,
    options: &[ObjectField],
    bind_vars: &BindVars,
) -> Result<VectorSearchOpts, ExecutionError> {
    let options = search_options::read(VECTOR_SEARCH, var, options).map_err(validation)?;
    let threshold = match vector_threshold(plan, var) {
        Some(value) => resolve_push_number(&value, bind_vars)?,
        None => None,
    };
    Ok(VectorSearchOpts {
        threshold,
        limit: top_k(plan, for_index, var, &options, bind_vars)?,
        model_name: options.model(bind_vars)?,
        filter: options.filter(bind_vars)?,
    })
}

/// Store a materialized source, counting it against the memory budget.
fn keep_site(
    cx: &RunCx<'_>,
    sites: &mut Materialized,
    site: usize,
    rows: SiteRows,
) -> Result<(), ExecutionError> {
    cx.retain_site(&rows)?;
    sites.insert(site, rows);
    Ok(())
}

#[cfg(test)]
#[path = "materialize_deadline_tests.rs"]
mod deadline_tests;
