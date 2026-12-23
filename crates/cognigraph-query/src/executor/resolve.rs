//! Backend reads share one execution and resolution path with EXPLAIN ANALYZE.
//! Query accounting survives every head/tail retry; only logical stage counts
//! from unresolved rounds are discarded.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use cognigraph_core::GraphBackend;
use serde_json::Value;

use super::run::RunCx;
use super::{
    ExecutionError, backend_execution_error, eval, fetch_together, materialize, run, traversal,
};
use crate::planner::LogicalPlan;

pub(super) async fn execute_read(
    plan: &LogicalPlan,
    backend: &dyn GraphBackend,
    cx: &RunCx<'_>,
) -> Result<Vec<Value>, ExecutionError> {
    let mut materialized = materialize::materialize_backend(plan, backend, cx).await?;
    if plan_reads_documents(plan) {
        return run_with_documents(plan, backend, cx, materialized).await;
    }
    let mut head = run::run_plan_head(plan, &mut materialized, cx, true)?;
    materialize::materialize_deferred(plan, backend, cx, &mut materialized, &mut head.rows).await?;
    run::run_plan_deferred_tail(plan, head, &mut materialized, cx, true)
}

/// Ids `DOCUMENT()` asked for but could not resolve, recorded during a run.
#[derive(Default)]
struct PendingDocuments {
    resolved: HashMap<String, Value>,
    missing: std::sync::Mutex<std::collections::BTreeSet<String>>,
    /// Set by a miss: the round's values may stand on this read's null.
    missed: Arc<AtomicBool>,
}

impl eval::DocumentSource for PendingDocuments {
    fn get(&self, id: &str) -> Option<Value> {
        self.resolved.get(id).cloned()
    }
    fn miss(&self, id: &str) {
        self.missed.store(true, Ordering::Relaxed);
        if let Ok(mut missing) = self.missing.lock() {
            missing.insert(id.to_string());
        }
    }
}

/// Traversals a correlated `FOR` asked for but could not resolve (D2).
///
/// Keyed by site and start vertex: the depth, direction and edge collection are
/// fixed per site, so the start is all that varies. Distinct starts dedupe
/// naturally, which is what makes one traversal per *outer value* rather than
/// per outer row.
#[derive(Default)]
struct PendingTraversals {
    resolved: HashMap<(usize, String), Arc<Vec<run::TraversalHit>>>,
    missing: std::sync::Mutex<std::collections::BTreeSet<(usize, String)>>,
    /// Set by a miss: the round's rows may lack this traversal's hits.
    missed: Arc<AtomicBool>,
}

impl run::TraversalSource for PendingTraversals {
    fn get(
        &self,
        site: usize,
        start: &str,
        _opts: &cognigraph_core::TraversalOpts,
    ) -> Result<Option<Arc<Vec<run::TraversalHit>>>, ExecutionError> {
        Ok(self.resolved.get(&(site, start.to_string())).cloned())
    }
    fn miss(&self, site: usize, start: &str) {
        self.missed.store(true, Ordering::Relaxed);
        if let Ok(mut missing) = self.missing.lock() {
            missing.insert((site, start.to_string()));
        }
    }
    // See `fetch_unresolved`.
    fn counts_hits(&self) -> bool {
        true
    }
}

/// How many fetch-and-retry rounds a run may take: one per read site in the
/// query, plus the round that settles.
///
/// A read site is a `DOCUMENT()` call or a correlated traversal. A site's
/// input is computed from bindings made before it, and a query has no loop
/// that feeds a site's answer back into the same site, so a chain of
/// dependent reads is at most as long as the number of sites. Each round
/// resolves at least the next level of every chain, so a query converges
/// within this many rounds; the limit is a guard, not a cap a valid query
/// can reach.
fn round_limit(plan: &LogicalPlan) -> usize {
    plan_reads(plan).saturating_add(1)
}

/// Run a plan that reads from the backend mid-row: `DOCUMENT()` calls, a
/// correlated traversal, or both.
///
/// Row evaluation is synchronous by design (everything is fetched before it
/// starts), so a read discovered mid-row cannot be served inline. Instead the
/// run records what it could not resolve, those are fetched in one batch, and
/// the run repeats with them available. Reads are side-effect free, so repeating
/// is safe; only the set of resolved values changes between rounds. The reads
/// of one round go out together, a bounded number in flight at a time.
async fn run_with_documents(
    plan: &LogicalPlan,
    backend: &dyn GraphBackend,
    shared: &RunCx<'_>,
    mut materialized: run::Materialized,
) -> Result<Vec<Value>, ExecutionError> {
    // Whether the current round met a read it could not resolve. Such a
    // round is always run again, so a type error in it may stand on a
    // placeholder and does not end the query (see `eval::eval_expr`).
    let missed = Arc::new(AtomicBool::new(false));
    let mut docs = PendingDocuments {
        missed: missed.clone(),
        ..PendingDocuments::default()
    };
    let mut hops = PendingTraversals {
        missed: missed.clone(),
        ..PendingTraversals::default()
    };

    // The plan splits at the deferral boundary: the head (main body, COLLECT,
    // SORT, LIMIT) decides which rows survive; the tail (deferred LETs and the
    // projection) decorates them. Retrying repeats only the phase that missed,
    // and whether the head CAN miss is known statically — when it cannot, it
    // runs exactly once and pays no defensive clone of the sites.
    let rounds = round_limit(plan);
    let mut head = if head_reads_backend(plan) {
        let mut settled = None;
        for _ in 0..rounds {
            // `single_pass: false` borrows the sites instead of consuming
            // them, so every head round reads the same map and none copies it.
            shared.deadline.check()?;
            let checkpoint = shared.stage_checkpoint();
            let memory = shared.memory.mark();
            missed.store(false, Ordering::Relaxed);
            let cx = shared
                .clone()
                .with_documents(&docs)
                .with_traversals(&hops)
                .with_provisional(&missed);
            let head = run::run_plan_head(plan, &mut materialized, &cx, false)?;
            drop(cx);
            let Some(wanted) = unresolved(&docs, &hops) else {
                settled = Some(head);
                break;
            };
            shared.discard_speculative_stages(checkpoint);
            // The rows of a discarded round are dropped; so is their memory
            // charge. Row budgets keep every pass, like source rows. What is
            // fetched next is charged after this, and stays charged.
            drop(head);
            shared.memory.release_to(memory);
            fetch_unresolved(backend, &mut docs, &mut hops, wanted, &materialized, shared).await?;
        }
        let Some(settled) = settled else {
            return Err(non_convergence());
        };
        settled
    } else {
        let cx = shared.clone().with_documents(&docs).with_traversals(&hops);
        let head = run::run_plan_head(plan, &mut materialized, &cx, true)?;
        drop(cx);
        head
    };
    let mut sites = materialized;
    // What decorates the rows is read once it is known which are left.
    materialize::materialize_deferred(plan, backend, shared, &mut sites, &mut head.rows).await?;

    // Tail rounds re-run only the deferred suffix and the projection over the
    // surviving rows. `single_pass: false` borrows the deferred sites instead
    // of consuming them, so every round works off the same map — the per-round
    // cost is a clone of the surviving rows, not of the materialized sites.
    for _ in 0..rounds {
        shared.deadline.check()?;
        let checkpoint = shared.stage_checkpoint();
        let memory = shared.memory.mark();
        missed.store(false, Ordering::Relaxed);
        let cx = shared
            .clone()
            .with_documents(&docs)
            .with_traversals(&hops)
            .with_provisional(&missed);
        let out = run::run_plan_deferred_tail(plan, head.clone(), &mut sites, &cx, false)?;
        drop(cx);
        let Some(wanted) = unresolved(&docs, &hops) else {
            return Ok(out);
        };
        shared.discard_speculative_stages(checkpoint);
        drop(out);
        shared.memory.release_to(memory);
        fetch_unresolved(backend, &mut docs, &mut hops, wanted, &sites, shared).await?;
    }
    Err(non_convergence())
}

fn non_convergence() -> ExecutionError {
    ExecutionError::Backend(
        "a backend read did not resolve within the allowed rounds: an id or start \
         vertex is being derived from fetched data without converging"
            .into(),
    )
}

/// The reads the last run recorded as missing and not fetched yet.
struct Unresolved {
    docs: Vec<String>,
    hops: Vec<(usize, String)>,
}

/// What the last run could not resolve, or `None` when the run is complete
/// as it stands.
fn unresolved(docs: &PendingDocuments, hops: &PendingTraversals) -> Option<Unresolved> {
    let wanted_docs: Vec<String> = docs
        .missing
        .lock()
        .map(|missing| missing.iter().cloned().collect())
        .unwrap_or_default();
    let unresolved_docs: Vec<String> = wanted_docs
        .into_iter()
        .filter(|id| !docs.resolved.contains_key(id))
        .collect();
    let wanted_hops: Vec<(usize, String)> = hops
        .missing
        .lock()
        .map(|missing| missing.iter().cloned().collect())
        .unwrap_or_default();
    let unresolved_hops: Vec<(usize, String)> = wanted_hops
        .into_iter()
        .filter(|key| !hops.resolved.contains_key(key))
        .collect();
    if unresolved_docs.is_empty() && unresolved_hops.is_empty() {
        return None;
    }
    Some(Unresolved {
        docs: unresolved_docs,
        hops: unresolved_hops,
    })
}

/// Fetch what the last run could not resolve.
///
/// A fetched document or traversal is kept for every later round, so it is
/// retained on the memory meter when it arrives, before it is kept: once per
/// distinct id, or site and start, since a repeated one is never fetched
/// again. The caller releases the discarded round's rows first, so this
/// charge outlives them.
async fn fetch_unresolved(
    backend: &dyn GraphBackend,
    docs: &mut PendingDocuments,
    hops: &mut PendingTraversals,
    wanted: Unresolved,
    sites: &run::Materialized,
    cx: &RunCx<'_>,
) -> Result<(), ExecutionError> {
    let Unresolved {
        docs: unresolved_docs,
        hops: unresolved_hops,
    } = wanted;

    // Ids without a collection/key separator answer null without a lookup;
    // recording them keeps the next round from asking again.
    let mut lookups = Vec::with_capacity(unresolved_docs.len());
    for id in unresolved_docs {
        if id.contains('/') {
            lookups.push(id);
        } else {
            docs.resolved.insert(id, Value::Null);
        }
    }
    let resolved = &mut docs.resolved;
    fetch_together::in_order(
        lookups,
        fetch_together::IN_FLIGHT,
        |id: String| {
            cx.deadline.check()?;
            // One unit per distinct backend lookup, including an absent
            // document. Charged before the lookup is sent, so the cap bounds
            // requests as well as hits.
            cx.charge(1)?;
            Ok(async move {
                // Queued with the batch, sent only now: an earlier read of
                // the batch may have spent the time or seen a cancellation.
                cx.deadline.check()?;
                let started = std::time::Instant::now();
                let (collection, key) = id.split_once('/').unwrap_or_default();
                let fetched = backend
                    .get_document(collection, key)
                    .await
                    .map_err(backend_execution_error)?
                    .unwrap_or(Value::Null);
                Ok::<_, ExecutionError>((id, fetched, started.elapsed().as_secs_f64() * 1000.0))
            })
        },
        |(id, fetched, ms)| {
            cx.deadline.check()?;
            cx.record_document_fetch(ms);
            cx.memory.retain_value(&fetched)?;
            resolved.insert(id, fetched);
            Ok(())
        },
    )
    .await?;

    let mut traversals = Vec::with_capacity(unresolved_hops.len());
    for (site_id, start) in unresolved_hops {
        let Some(run::SiteRows::CorrelatedTraversal {
            opts,
            bind_edge,
            bind_path,
        }) = sites.get(&site_id)
        else {
            return Err(ExecutionError::Backend(
                "correlated traversal site lost its parameters".into(),
            ));
        };
        traversals.push((site_id, start, opts, (*bind_edge, *bind_path)));
    }
    let resolved = &mut hops.resolved;
    fetch_together::in_order(
        traversals,
        fetch_together::IN_FLIGHT,
        |(site_id, start, opts, named)| {
            cx.deadline.check()?;
            Ok(async move {
                // Checked again when the traversal is sent, as for lookups.
                cx.deadline.check()?;
                // A start vertex that does not exist traverses to nothing,
                // which is the same answer the backend gives for a real
                // vertex with no edges.
                let started = std::time::Instant::now();
                let paths = backend
                    .traverse(&start, opts)
                    .await
                    .map_err(backend_execution_error)?;
                let ms = started.elapsed().as_secs_f64() * 1000.0;
                Ok::<_, ExecutionError>((site_id, start, named, paths, ms))
            })
        },
        |(site_id, start, (bind_edge, bind_path), paths, ms)| {
            cx.deadline.check()?;
            cx.charge(paths.len())?;
            cx.record_site(site_id, paths.len(), ms);
            let hits: Vec<_> = paths
                .into_iter()
                .map(|path| hit_of_path(path, bind_edge, bind_path))
                .collect();
            if cx.memory.enabled() {
                cx.memory
                    .retain(run::hits_weight(&hits, bind_edge, bind_path))?;
            }
            resolved.insert((site_id, start), Arc::new(hits));
            Ok(())
        },
    )
    .await?;
    Ok(())
}

/// Shape one backend traversal path into the variables a `FOR` binds.
///
/// Serializing the path is the most expensive part — it copies every vertex and
/// edge along the way — so it is skipped entirely when the query named no path
/// variable, which is the majority of traversals. The vertex and the edge are
/// the backend's own values, shared by the paths that meet there; an edge the
/// query does not name is dropped with the path.
fn hit_of_path(
    path: cognigraph_core::TraversalPath,
    bind_edge: bool,
    bind_path: bool,
) -> run::TraversalHit {
    run::TraversalHit {
        vertex: path.vertices.last().cloned().unwrap_or_default(),
        edge: bind_edge.then(|| path.edges.last().cloned().unwrap_or_default()),
        path: bind_path.then(|| Arc::new(serde_json::to_value(path).unwrap_or(Value::Null))),
    }
}

/// How many places in this expression reach the backend mid-row: each
/// `DOCUMENT()` call inside it.
pub(super) fn expr_reads(expr: &crate::ast::Expr) -> usize {
    use crate::ast::Expr;
    match expr {
        Expr::FunctionCall { name, args } => {
            usize::from(name.eq_ignore_ascii_case("DOCUMENT"))
                + args.iter().map(expr_reads).sum::<usize>()
        }
        // `DOCUMENT(x).name` is a Field over the call, so this arm is what
        // makes the common form detectable at all.
        Expr::Field { base, .. } => expr_reads(base),
        Expr::Index { base, index } => expr_reads(base) + expr_reads(index),
        Expr::Array(items) => items.iter().map(expr_reads).sum(),
        Expr::Object(fields) => fields.iter().map(|f| expr_reads(&f.value)).sum(),
        Expr::Unary { expr, .. } => expr_reads(expr),
        Expr::Binary { left, right, .. } => expr_reads(left) + expr_reads(right),
        Expr::Conditional {
            condition,
            then_branch,
            else_branch,
        } => expr_reads(condition) + expr_reads(then_branch) + expr_reads(else_branch),
        Expr::Identifier(_)
        | Expr::BindVar(_)
        | Expr::String(_)
        | Expr::Number(_)
        | Expr::Bool(_)
        | Expr::Null
        | Expr::Subquery(_) => 0,
    }
}

/// How many places in this op reach the backend mid-row: `DOCUMENT()` calls
/// in its expressions, and a correlated traversal source.
fn op_reads(op: &crate::planner::PlanOp) -> usize {
    use crate::planner::{PlanOp, PlanSource};
    match op {
        PlanOp::Filter(expr) => expr_reads(expr),
        PlanOp::Let(clause) => expr_reads(&clause.expr),
        PlanOp::LetSubquery { plan, .. } => plan_reads(plan),
        // A correlated traversal resolves per row, through the same loop.
        PlanOp::For {
            source: PlanSource::Traversal { start, .. },
            ..
        } => usize::from(traversal::is_correlated_start(start)) + expr_reads(start),
        PlanOp::For {
            source: PlanSource::Expression(expr),
            ..
        } => expr_reads(expr),
        _ => 0,
    }
}

/// Reads in COLLECT and SORT, which belong to the head.
fn collect_and_sort_reads(plan: &LogicalPlan) -> usize {
    let sort = plan.sort.as_ref().map_or(0, |sort| {
        sort.keys.iter().map(|key| expr_reads(&key.expr)).sum()
    });
    let collect = plan.collect.as_ref().map_or(0, |collect| {
        collect
            .into
            .as_ref()
            .and_then(|into| into.projection.as_ref())
            .map_or(0, expr_reads)
            + collect
                .bindings
                .iter()
                .map(|b| expr_reads(&b.expr))
                .sum::<usize>()
            + collect
                .aggregates
                .iter()
                .map(|a| expr_reads(&a.expr))
                .sum::<usize>()
    });
    sort + collect
}

/// How many read sites the plan holds, nested subqueries included.
fn plan_reads(plan: &LogicalPlan) -> usize {
    plan.body.iter().map(op_reads).sum::<usize>()
        + collect_and_sort_reads(plan)
        + plan.projection.as_ref().map_or(0, expr_reads)
}

/// True when the plan needs a backend read mid-row, and so must go through the
/// fetch-and-retry loop: a `DOCUMENT()` call anywhere, or a correlated traversal.
fn plan_reads_documents(plan: &LogicalPlan) -> bool {
    plan_reads(plan) > 0
}

/// True when the HEAD of the plan — the ops before the deferral split, plus
/// COLLECT and SORT — can record a miss. When it cannot, the retry loop runs
/// the head exactly once, single-pass; every miss then belongs to the
/// deferred suffix or the projection, which retry over the surviving rows.
fn head_reads_backend(plan: &LogicalPlan) -> bool {
    let split = plan
        .deferred_start
        .unwrap_or(plan.body.len())
        .min(plan.body.len());
    plan.body[..split].iter().map(op_reads).sum::<usize>() + collect_and_sort_reads(plan) > 0
}
