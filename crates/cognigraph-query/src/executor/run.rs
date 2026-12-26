//! The shared v2 pipeline: both engines execute the SAME synchronous body
//! walk; everything engine-specific happened earlier, in materialization
//! (see `materialize.rs`). Site numbering: every `PlanOp::For` consumes one
//! site id in pre-order (subquery plans included); materializer and runner
//! walk identically, so ids line up by construction.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use cognigraph_core::{FieldPredicate, IndexLookup, SortOrder};
use serde_json::Value;

use crate::planner::{LogicalPlan, PlanOp, PlanSource};

use super::eval::eval_expr;
use super::join_index::JoinIndex;
use super::memory::{MemoryMeter, binding_weight, env_weight, weight};
use super::pipeline::{apply_projection, apply_sort_limit, collect_rows};
use super::summary;
use super::traversal_ends::{EndIds, Route};
use super::{BindVars, Binding, Deadline, Env, ExecutionBudget, ExecutionError};

/// Materialized rows per For site.
#[derive(Clone)]
pub(super) enum SiteRows {
    /// Collection scan results (documents; site-specific pushdown applied).
    Docs(Vec<Value>),
    /// The same documents held by pointer, so the rows a join builds share
    /// each document instead of each holding a copy. A site becomes this the
    /// first time it is expanded without being moved. The documents were
    /// charged when they were fetched; the rows that point at them are
    /// charged for the binding only.
    SharedDocs(Vec<Arc<Value>>),
    /// The same documents plus a hash index on ONE attribute path, built the
    /// first time a correlated equality filters this site.
    ///
    /// A correlated subquery re-runs its body per outer row against a site that
    /// was materialized once. Without this, each outer row expanded every
    /// document into an environment before the FILTER discarded almost all of
    /// them — O(outer x site) environment clones. Grouping once turns the
    /// per-row cost into a hash lookup.
    ///
    /// Keys of every type are looked up; see [`JoinIndex`].
    IndexedDocs {
        docs: Vec<Arc<Value>>,
        index: JoinIndex,
    },
    /// Search / traversal results — full environments because those
    /// sources bind more than one variable (score, edge/path vars).
    Envs(Vec<Env>),
    /// No documents: the results of the COLLECT that they were wanted for, in
    /// the order of [`super::summary::asked`].
    Summary(Arc<Vec<Value>>),
    /// A traversal with an end that depends on the enclosing row (D2), so it cannot
    /// be materialized before the run. The site carries only its parameters;
    /// the rows are resolved per outer row against a `TraversalSource`.
    ///
    /// `bind_path` is false when the query never named a path variable. The
    /// path value is a whole serialized path per hit, so not building one that
    /// nothing can read is worth the flag.
    CorrelatedTraversal {
        route: Route,
        bind_edge: bool,
        bind_path: bool,
    },
}

/// One traversal result, already shaped into the variables a traversal binds,
/// held by pointer so the rows that bind it share it. The edge and the path
/// are absent when the query does not name them. Kept separate from `Env` so
/// a source can be shared by both engines.
pub(super) struct TraversalHit {
    pub vertex: Arc<Value>,
    pub edge: Option<Arc<Value>>,
    pub path: Option<Arc<Value>>,
}

/// Approximate memory of what `hits` hold for the variables the query names.
/// A value several of them point at is held, and counted, once.
pub(super) fn hits_weight(hits: &[TraversalHit], bind_edge: bool, bind_path: bool) -> u64 {
    let mut counted = std::collections::HashSet::new();
    hits.iter()
        .flat_map(|hit| {
            [
                Some(&hit.vertex),
                hit.edge.as_ref().filter(|_| bind_edge),
                hit.path.as_ref().filter(|_| bind_path),
            ]
        })
        .flatten()
        .filter(|value| counted.insert(Arc::as_ptr(value)))
        .fold(0u64, |total, value| total.saturating_add(weight(value)))
}

/// Resolves a correlated traversal for the ends it has in one row.
///
/// The in-memory engine answers immediately (it holds the whole dataset). The
/// backend engine cannot — `traverse` is async and row evaluation is not — so it
/// records a miss, the misses are fetched in one batch, and the run repeats,
/// exactly as `DOCUMENT()` does.
pub(super) trait TraversalSource: Send + Sync {
    fn get(
        &self,
        site: usize,
        ends: &EndIds,
        route: &Route,
    ) -> Result<Option<Arc<Vec<TraversalHit>>>, ExecutionError>;
    fn miss(&self, _site: usize, _ends: &EndIds) {}
    /// Whether the source keeps what it returns and has counted it against
    /// the memory budget. Rows are then charged for their bindings only.
    fn counts_hits(&self) -> bool {
        false
    }
}

/// Hold each document by pointer. Moves the documents; copies none.
fn share_docs(docs: Vec<Value>) -> Vec<Arc<Value>> {
    docs.into_iter().map(Arc::new).collect()
}

/// The scan site's documents held by pointer, converted the first time.
fn shared_docs(materialized: &mut Materialized, site: usize) -> Option<&[Arc<Value>]> {
    if let Some(entry) = materialized.get_mut(&site)
        && let SiteRows::Docs(docs) = entry
    {
        let shared = share_docs(std::mem::take(docs));
        *entry = SiteRows::SharedDocs(shared);
    }
    match materialized.get(&site)? {
        SiteRows::SharedDocs(docs) | SiteRows::IndexedDocs { docs, .. } => Some(docs),
        SiteRows::Docs(_)
        | SiteRows::Envs(_)
        | SiteRows::Summary(_)
        | SiteRows::CorrelatedTraversal { .. } => None,
    }
}

/// Value at `path` inside `doc`, mirroring `identifier_ref`: a missing
/// segment yields null rather than an error.
pub(super) type Materialized = HashMap<usize, SiteRows>;

/// Per-stage execution statistics: rows/runs from settled phases, plus all
/// attempted work including speculative backend-resolution passes. Correlated
/// subquery invocations are summed in both pairs of counters.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct StageStat {
    pub rows: u64,
    pub runs: u64,
    pub attempted_rows: u64,
    pub attempted_runs: u64,
}

/// Per-source statistics: rows materialized, fetch count, and fetch duration.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct SiteStat {
    pub rows: u64,
    pub fetch_ms: f64,
    pub fetches: u64,
}

/// What a collection was read by.
#[derive(Debug, Default)]
pub(super) struct SiteFilter {
    pub predicates: Vec<FieldPredicate>,
    /// How many of them, the last ones, came from rows read before.
    pub joined: usize,
    /// The index that gave the first rows of a SORT, and the order.
    pub in_order: Option<(IndexLookup, SortOrder)>,
    /// The results known without the documents, with their indexes.
    pub known: Vec<(String, IndexLookup)>,
}

impl SiteFilter {
    pub fn joined(&self) -> &[FieldPredicate] {
        &self.predicates[self.predicates.len() - self.joined..]
    }
}

#[derive(Debug, Default)]
pub(super) struct AnalyzeState {
    pub sites: HashMap<usize, SiteStat>,
    pub filters: HashMap<usize, SiteFilter>,
    pub stages: Vec<StageStat>,
    pub document_fetches: u64,
    pub document_fetch_ms: f64,
}

/// Shared execution context: bind variables, deadline, and the one
/// incremental row budget the whole query (subqueries included) draws from.
#[derive(Clone)]
pub(super) struct RunCx<'a> {
    pub bind_vars: &'a BindVars,
    /// One clock sample for this execution, shared across resolution rounds.
    now: Arc<std::sync::OnceLock<Value>>,
    /// Documents `DOCUMENT()` may read, when the caller supplies them.
    pub documents: Option<&'a dyn super::eval::DocumentSource>,
    /// Resolver for correlated traversals, when the caller supplies one.
    pub traversals: Option<&'a dyn TraversalSource>,
    pub deadline: Deadline,
    pub max_source_rows: Option<u64>,
    pub used_rows: std::sync::Arc<AtomicU64>,
    /// Rows produced by `FOR` and read by `COLLECT`/`SORT`.
    pub max_intermediate_rows: Option<u64>,
    pub used_intermediate_rows: std::sync::Arc<AtomicU64>,
    /// What the query has built and kept, against its memory budget.
    pub memory: MemoryMeter,
    /// `IN` lists hashed once for the whole query.
    pub lists: std::sync::Arc<super::eval::ListCache>,
    /// Present under EXPLAIN ANALYZE; None costs one branch per stage.
    pub analyze: Option<std::sync::Arc<std::sync::Mutex<AnalyzeState>>>,
    /// Set once this round met a read it could not resolve yet.
    pub provisional: Option<&'a std::sync::atomic::AtomicBool>,
}

impl<'a> RunCx<'a> {
    pub fn new(bind_vars: &'a BindVars, deadline: Deadline, budget: &ExecutionBudget) -> Self {
        Self {
            bind_vars,
            now: Arc::default(),
            documents: None,
            traversals: None,
            deadline,
            max_source_rows: budget.max_source_rows,
            used_rows: std::sync::Arc::new(AtomicU64::new(0)),
            max_intermediate_rows: budget.max_intermediate_rows,
            used_intermediate_rows: std::sync::Arc::new(AtomicU64::new(0)),
            memory: MemoryMeter::new(budget.max_memory_bytes),
            lists: std::sync::Arc::default(),
            analyze: None,
            provisional: None,
        }
    }

    /// The context to compute a row of a mutation again: with row budgets of
    /// its own, and a `later` time if the statement has no other row. The
    /// memory in use and the deadline stay the statement's.
    pub fn again(&self, later: bool) -> Self {
        Self {
            now: match later {
                true => Arc::default(),
                false => self.now.clone(),
            },
            used_rows: Arc::default(),
            used_intermediate_rows: Arc::default(),
            lists: Arc::default(),
            ..self.clone()
        }
    }

    /// Let this run's values stand on reads not fetched yet: the backend
    /// read loop sets the flag when a read misses, and runs the round again.
    pub fn with_provisional(mut self, flag: &'a std::sync::atomic::AtomicBool) -> Self {
        self.provisional = Some(flag);
        self
    }

    pub fn with_documents(mut self, source: &'a dyn super::eval::DocumentSource) -> Self {
        self.documents = Some(source);
        self
    }

    pub fn with_traversals(mut self, source: &'a dyn TraversalSource) -> Self {
        self.traversals = Some(source);
        self
    }

    /// The context expressions evaluate against.
    pub fn eval(&self) -> super::eval::EvalCtx<'_> {
        super::eval::EvalCtx {
            bind_vars: self.bind_vars,
            now: &self.now,
            documents: self.documents,
            memory: self.memory.enabled().then_some(&self.memory),
            lists: Some(&self.lists),
            provisional: self.provisional,
            deadline: &self.deadline,
            within: None,
        }
    }

    pub fn with_analyze(mut self, plan: &LogicalPlan) -> Self {
        self.analyze = Some(std::sync::Arc::new(std::sync::Mutex::new(AnalyzeState {
            stages: vec![StageStat::default(); stage_count(plan)],
            ..AnalyzeState::default()
        })));
        self
    }

    /// Only logical stage counts roll back on an unresolved read round. Source
    /// accounting and attempted stage work always retain every pass.
    pub fn stage_checkpoint(&self) -> Option<Vec<StageStat>> {
        self.analyze
            .as_ref()
            .and_then(|state| state.lock().ok())
            .map(|state| state.stages.clone())
    }

    pub fn discard_speculative_stages(&self, checkpoint: Option<Vec<StageStat>>) {
        if let (Some(analyze), Some(previous)) = (&self.analyze, checkpoint)
            && let Ok(mut state) = analyze.lock()
        {
            for (current, old) in state.stages.iter_mut().zip(previous) {
                current.rows = old.rows;
                current.runs = old.runs;
            }
        }
    }

    pub fn record_document_fetch(&self, fetch_ms: f64) {
        if let Some(analyze) = &self.analyze
            && let Ok(mut state) = analyze.lock()
        {
            state.document_fetches += 1;
            state.document_fetch_ms += fetch_ms;
        }
    }

    pub fn record_site(&self, site: usize, rows: usize, fetch_ms: f64) {
        if let Some(analyze) = &self.analyze
            && let Ok(mut state) = analyze.lock()
        {
            let stat = state.sites.entry(site).or_default();
            stat.rows += rows as u64;
            stat.fetch_ms += fetch_ms;
            stat.fetches += 1;
        }
    }

    pub fn record_filter(&self, site: usize, filter: SiteFilter) {
        if let Some(analyze) = &self.analyze
            && let Ok(mut state) = analyze.lock()
        {
            state.filters.insert(site, filter);
        }
    }

    pub(super) fn record_stage(&self, stage: usize, rows: usize) {
        if let Some(analyze) = &self.analyze
            && let Ok(mut state) = analyze.lock()
            && let Some(stat) = state.stages.get_mut(stage)
        {
            stat.rows += rows as u64;
            stat.runs += 1;
            stat.attempted_rows += rows as u64;
            stat.attempted_runs += 1;
        }
    }

    /// Charge produced/materialized source rows against the budget.
    pub fn charge(&self, rows: usize) -> Result<(), ExecutionError> {
        let used = self
            .used_rows
            .fetch_add(rows as u64, Ordering::Relaxed)
            .saturating_add(rows as u64);
        if let Some(max) = self.max_source_rows
            && used > max
        {
            return Err(ExecutionError::RowBudgetExceeded(max));
        }
        Ok(())
    }

    /// Called before a scan, a traversal or an `UPSERT` search starts. A
    /// read in progress cannot be interrupted, so a query that ran out of
    /// time or was cancelled during one stops here instead of starting the
    /// next. (A search is always the query's first source, so no read
    /// comes before it.) Returns how many rows the read may fetch: `wanted`,
    /// the read's own limit, but no more than [`Self::fetch_allowance`].
    pub fn begin_source_read(
        &self,
        wanted: Option<usize>,
    ) -> Result<Option<usize>, ExecutionError> {
        self.deadline.check()?;
        Ok(match (wanted, self.fetch_allowance()) {
            (Some(wanted), Some(allowed)) => Some(wanted.min(allowed)),
            (wanted, allowed) => wanted.or(allowed),
        })
    }

    /// How many rows a scan may fetch: what the source-row cap has left
    /// plus one, the row that shows the cap was exceeded. `None` uncapped.
    pub fn fetch_allowance(&self) -> Option<usize> {
        let max = self.max_source_rows?;
        let left = max.saturating_sub(self.used_rows.load(Ordering::Relaxed));
        Some(usize::try_from(left.saturating_add(1)).unwrap_or(usize::MAX))
    }

    /// Count a materialized source against the memory budget: its rows are
    /// held until the query ends.
    pub fn retain_site(&self, rows: &SiteRows) -> Result<(), ExecutionError> {
        if !self.memory.enabled() {
            return Ok(());
        }
        let bytes = match rows {
            SiteRows::Docs(docs) => docs_weight(docs),
            SiteRows::SharedDocs(docs) | SiteRows::IndexedDocs { docs, .. } => docs_weight(docs),
            SiteRows::Envs(envs) => envs
                .iter()
                .fold(0u64, |total, env| total.saturating_add(env_weight(env))),
            // Counted with the group that is made of it.
            SiteRows::Summary(_) | SiteRows::CorrelatedTraversal { .. } => 0,
        };
        self.memory.retain(bytes)
    }

    /// Charge rows a `FOR` is about to produce, or rows `COLLECT`/`SORT` are
    /// about to read, against the intermediate row budget. Called before the
    /// rows exist, so an over-budget join allocates nothing.
    pub fn charge_rows(&self, rows: u64) -> Result<(), ExecutionError> {
        let used = self
            .used_intermediate_rows
            .fetch_add(rows, Ordering::Relaxed)
            .saturating_add(rows);
        if let Some(max) = self.max_intermediate_rows
            && used > max
        {
            return Err(ExecutionError::IntermediateRowBudgetExceeded(max));
        }
        Ok(())
    }

    /// Charge the rows one outer row expands into: `produced` rows, each a
    /// copy of `outer`, plus `binding_bytes` for what they bind beyond it:
    /// the values when those are copies, or only the bindings when the
    /// values are moved out of their source or held by pointer.
    pub fn charge_joined(
        &self,
        outer: &Env,
        produced: usize,
        binding_bytes: u64,
    ) -> Result<(), ExecutionError> {
        self.charge_rows(produced as u64)?;
        if self.memory.enabled() && produced > 0 {
            self.memory.retain(
                env_weight(outer)
                    .saturating_mul(produced as u64)
                    .saturating_add(binding_bytes),
            )?;
        }
        Ok(())
    }

    /// Charge a full cross product of `rows` with `inner` bindings of
    /// `inner_bytes` in total, before any of it is allocated.
    pub fn charge_product(
        &self,
        rows: &[Env],
        inner: usize,
        inner_bytes: impl FnOnce() -> u64,
    ) -> Result<(), ExecutionError> {
        self.charge_rows((rows.len() as u64).saturating_mul(inner as u64))?;
        if self.memory.enabled() && inner > 0 {
            let outer = rows
                .iter()
                .fold(0u64, |total, env| total.saturating_add(env_weight(env)));
            self.memory.retain(
                outer
                    .saturating_mul(inner as u64)
                    .saturating_add(inner_bytes().saturating_mul(rows.len() as u64)),
            )?;
        }
        Ok(())
    }
}

/// Rows reserved up front for a join result; the rest grows as it fills.
const JOIN_RESERVE_ROWS: usize = 1 << 16;

pub(super) fn docs_weight<D: std::borrow::Borrow<Value>>(docs: &[D]) -> u64 {
    docs.iter().fold(0u64, |total, doc| {
        total.saturating_add(weight(doc.borrow()))
    })
}

/// Number of pipeline stages a plan contributes: one per body op (a LET
/// subquery adds its nested plan's stages after its own entry) plus the
/// tail clauses. Explain's stage labels are built in the same order.
pub(super) fn stage_count(plan: &LogicalPlan) -> usize {
    let body: usize = plan
        .body
        .iter()
        .map(|op| match op {
            PlanOp::LetSubquery { plan, .. } => 1 + stage_count(plan),
            _ => 1,
        })
        .sum();
    body + usize::from(plan.sort.is_some())
        + usize::from(plan.limit.is_some())
        + usize::from(plan.projection.is_some())
}

/// Number of For sites a plan consumes, nested subqueries included — used
/// to keep site numbering aligned across per-row subquery re-executions.
pub(super) fn count_sites(plan: &LogicalPlan) -> usize {
    plan.body.iter().map(count_op_sites).sum()
}

/// The sites one op of a body consumes.
pub(super) fn count_op_sites(op: &PlanOp) -> usize {
    match op {
        PlanOp::For { .. } => 1,
        PlanOp::LetSubquery { plan, .. } => count_sites(plan),
        _ => 0,
    }
}

/// Execute a full plan (body + tail) from an initial environment.
/// `single_pass` marks a body that executes exactly once for the query —
/// its sites may be consumed by move; a correlated subquery body re-runs
/// per outer row and must leave sites intact.
pub(super) fn run_plan(
    plan: &LogicalPlan,
    initial: Env,
    materialized: &mut Materialized,
    site: &mut usize,
    cx: &RunCx<'_>,
    single_pass: bool,
) -> Result<Vec<Value>, ExecutionError> {
    let mut stage = 0usize;
    run_plan_staged(
        plan,
        initial,
        materialized,
        site,
        &mut stage,
        cx,
        single_pass,
    )
}

fn run_plan_staged(
    plan: &LogicalPlan,
    initial: Env,
    materialized: &mut Materialized,
    site: &mut usize,
    stage: &mut usize,
    cx: &RunCx<'_>,
    single_pass: bool,
) -> Result<Vec<Value>, ExecutionError> {
    let head = run_plan_head_staged(plan, initial, materialized, site, stage, cx, single_pass)?;
    run_plan_deferred_tail(plan, head, materialized, cx, single_pass)
}

/// Rows that survived the head of a plan — the body before the deferred
/// suffix, then SORT/LIMIT — plus the positional counters the
/// deferred suffix and the projection will use. Splitting the plan here lets
/// the backend fetch-and-retry loop repeat only the phase that actually
/// recorded a miss.
#[derive(Clone)]
pub(super) struct HeadRows {
    pub rows: Vec<Env>,
    deferred_site: usize,
    deferred_stage: usize,
    projection_stage: usize,
}

/// Run a plan's head from a standing start (site and stage 0) — the entry
/// point the retry loop uses.
pub(super) fn run_plan_head(
    plan: &LogicalPlan,
    materialized: &mut Materialized,
    cx: &RunCx<'_>,
    single_pass: bool,
) -> Result<HeadRows, ExecutionError> {
    let mut site = 0usize;
    let mut stage = 0usize;
    run_plan_head_staged(
        plan,
        Env::new(),
        materialized,
        &mut site,
        &mut stage,
        cx,
        single_pass,
    )
}

fn run_plan_head_staged(
    plan: &LogicalPlan,
    initial: Env,
    materialized: &mut Materialized,
    site: &mut usize,
    stage: &mut usize,
    cx: &RunCx<'_>,
    single_pass: bool,
) -> Result<HeadRows, ExecutionError> {
    let split = deferred_split(plan);
    let main_ops = &plan.body[..split];
    let mut rows = run_ops(
        main_ops,
        plan,
        vec![initial],
        materialized,
        site,
        stage,
        cx,
        single_pass,
    )?;
    // The deferred ops keep their positional stage and site ids (the
    // materializer and stage_count both walk the body in order), so their
    // ranges are reserved here and used when they actually run — after the
    // tail has decided which rows survive.
    let deferred_site = *site;
    let deferred_stage = *stage;
    for op in &plan.body[split..] {
        *site += count_op_sites(op);
        *stage += 1;
        if let PlanOp::LetSubquery { plan: subplan, .. } = op {
            *stage += stage_count(subplan);
        }
    }
    apply_sort_limit(plan, &mut rows, cx, stage)?;
    Ok(HeadRows {
        rows,
        deferred_site,
        deferred_stage,
        projection_stage: *stage,
    })
}

/// Run the deferred suffix and the projection over a head's surviving rows.
///
/// Takes the head by value so the ordinary single-run path moves the rows
/// through without a copy. The retry loop, which needs to call this more
/// than once, clones the head itself — and passes `single_pass: false` so
/// the deferred sites are borrowed rather than moved out of `materialized`.
pub(super) fn run_plan_deferred_tail(
    plan: &LogicalPlan,
    head: HeadRows,
    materialized: &mut Materialized,
    cx: &RunCx<'_>,
    single_pass: bool,
) -> Result<Vec<Value>, ExecutionError> {
    let split = deferred_split(plan);
    let deferred_ops = &plan.body[split..];
    let mut rows = head.rows;
    if !deferred_ops.is_empty() {
        let mut d_site = head.deferred_site;
        let mut d_stage = head.deferred_stage;
        rows = run_ops(
            deferred_ops,
            plan,
            rows,
            materialized,
            &mut d_site,
            &mut d_stage,
            cx,
            single_pass,
        )?;
    }
    let mut stage = head.projection_stage;
    apply_projection(plan, &mut rows, cx, &mut stage)
}

/// Where the part of the body that runs after `LIMIT` starts.
pub(super) fn deferred_split(plan: &LogicalPlan) -> usize {
    plan.deferred_start
        .unwrap_or(plan.body.len())
        .min(plan.body.len())
}

/// Execute the positional body, producing the row environments the tail
/// clauses consume.
pub(super) fn run_body(
    plan: &LogicalPlan,
    initial: Env,
    materialized: &mut Materialized,
    site: &mut usize,
    cx: &RunCx<'_>,
    single_pass: bool,
) -> Result<Vec<Env>, ExecutionError> {
    let mut stage = 0usize;
    run_body_staged(
        plan,
        initial,
        materialized,
        site,
        &mut stage,
        cx,
        single_pass,
    )
}

fn run_body_staged(
    plan: &LogicalPlan,
    initial: Env,
    materialized: &mut Materialized,
    site: &mut usize,
    stage: &mut usize,
    cx: &RunCx<'_>,
    single_pass: bool,
) -> Result<Vec<Env>, ExecutionError> {
    run_ops(
        &plan.body,
        plan,
        vec![initial],
        materialized,
        site,
        stage,
        cx,
        single_pass,
    )
}

/// Execute a slice of body ops over a set of rows. The full body and the
/// deferred suffix both come through here, so the semantics of every op are
/// defined exactly once.
#[allow(clippy::too_many_arguments)]
fn run_ops(
    ops: &[PlanOp],
    plan: &LogicalPlan,
    initial_rows: Vec<Env>,
    materialized: &mut Materialized,
    site: &mut usize,
    stage: &mut usize,
    cx: &RunCx<'_>,
    single_pass: bool,
) -> Result<Vec<Env>, ExecutionError> {
    let mut rows = initial_rows;
    // What the COLLECT will find of documents that were not read.
    let mut known = None;
    for op in ops {
        cx.deadline.check()?;
        match op {
            PlanOp::For { var, source } => {
                let this_site = *site;
                *site += 1;
                if let Some(SiteRows::Summary(values)) = materialized.get(&this_site) {
                    known = Some(Arc::clone(values));
                    rows.clear();
                    cx.record_stage(*stage, 0);
                    *stage += 1;
                    continue;
                }
                let hint = rows
                    .first()
                    .and_then(|row| correlated_eq_hint(plan, var, row));
                rows = expand_for(
                    var,
                    source,
                    this_site,
                    rows,
                    materialized,
                    cx,
                    ExpandOpts {
                        single_pass,
                        correlated_eq: hint.as_ref(),
                    },
                )?;
                cx.record_stage(*stage, rows.len());
                *stage += 1;
            }
            PlanOp::Let(let_clause) => {
                for env in rows.iter_mut() {
                    cx.deadline.check()?;
                    let value = eval_expr(&let_clause.expr, env, &cx.eval())?;
                    cx.memory.retain_value(&value)?;
                    env.insert(let_clause.name.clone(), value.into());
                }
                cx.record_stage(*stage, rows.len());
                *stage += 1;
            }
            PlanOp::LetSubquery {
                name,
                plan: subplan,
                correlated,
            } => {
                let sub_start = *site;
                let let_stage = *stage;
                let sub_stage_start = let_stage + 1;
                if *correlated {
                    // Per-row execution; every run consumes the same site
                    // and stage ids (stats aggregate across runs), so sites
                    // must survive: never single-pass.
                    for env in rows.iter_mut() {
                        cx.deadline.check()?;
                        let mut sub_site = sub_start;
                        let mut sub_stage = sub_stage_start;
                        // The rows a run builds are gone when it returns;
                        // only its result stays charged.
                        let mark = cx.memory.mark();
                        let value = Value::Array(run_plan_staged(
                            subplan,
                            env.clone(),
                            materialized,
                            &mut sub_site,
                            &mut sub_stage,
                            cx,
                            false,
                        )?);
                        cx.memory.release_to(mark);
                        cx.memory.retain_value(&value)?;
                        env.insert(name.clone(), value.into());
                    }
                } else {
                    // Runs once per enclosing execution — single-pass iff
                    // the enclosing body is.
                    let mut sub_site = sub_start;
                    let mut sub_stage = sub_stage_start;
                    let mark = cx.memory.mark();
                    let value = Value::Array(run_plan_staged(
                        subplan,
                        Env::new(),
                        materialized,
                        &mut sub_site,
                        &mut sub_stage,
                        cx,
                        single_pass,
                    )?);
                    cx.memory.release_to(mark);
                    // One result, shared by every row and held once.
                    if !rows.is_empty() {
                        cx.memory.retain_value(&value)?;
                    }
                    let shared = Binding::Shared(std::sync::Arc::new(value));
                    for env in rows.iter_mut() {
                        env.insert(name.clone(), shared.clone());
                    }
                }
                cx.record_stage(let_stage, rows.len());
                *site = sub_start + count_sites(subplan);
                *stage = sub_stage_start + stage_count(subplan);
            }
            PlanOp::Filter(filter) => {
                rows = std::mem::take(&mut rows)
                    .into_iter()
                    .filter_map(|env| {
                        match cx
                            .deadline
                            .check()
                            .and_then(|()| eval_expr(filter, &env, &cx.eval()))
                        {
                            Ok(Value::Bool(true)) => Some(Ok(env)),
                            // Null is falsy in filters so missing attributes
                            // exclude the row instead of failing the query.
                            Ok(Value::Bool(false)) | Ok(Value::Null) => None,
                            // The value may stand on a read not fetched yet;
                            // the round runs again once it is.
                            Ok(_) if super::eval::is_provisional(cx.provisional) => None,
                            Ok(_) => Some(Err(ExecutionError::ExpectedBool)),
                            Err(err) => Some(Err(err)),
                        }
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                cx.record_stage(*stage, rows.len());
                *stage += 1;
            }
            PlanOp::Collect(collect) => {
                rows = match known.take() {
                    Some(values) => vec![summary::group(collect, &values, cx)?],
                    None => collect_rows(collect, &rows, cx)?,
                };
                cx.record_stage(*stage, rows.len());
                *stage += 1;
            }
        }
    }
    Ok(rows)
}

/// Convert a scan site to `IndexedDocs` keyed by `path`, if it is not already.
fn index_site(
    materialized: &mut Materialized,
    site: usize,
    path: &[String],
    collection: &str,
    deadline: &Deadline,
) -> Result<(), ExecutionError> {
    if let Some(SiteRows::IndexedDocs { index, .. }) = materialized.get(&site)
        && index.is_on(path)
    {
        return Ok(());
    }
    let Some(entry) = materialized.remove(&site) else {
        return Err(ExecutionError::CollectionNotFound(collection.to_string()));
    };
    let docs = match entry {
        SiteRows::Docs(docs) => share_docs(docs),
        SiteRows::SharedDocs(docs) | SiteRows::IndexedDocs { docs, .. } => docs,
        other => {
            materialized.insert(site, other);
            return Err(ExecutionError::CollectionNotFound(collection.to_string()));
        }
    };
    let index = JoinIndex::build(&docs, path, deadline)?;
    materialized.insert(site, SiteRows::IndexedDocs { docs, index });
    Ok(())
}

/// `var.path == <expr>` (either side) among this plan's filters, where `<expr>`
/// does not itself reference `var` and reads only names the rows reaching this
/// `FOR` already bind (`row` is one of them; they all bind the same names) —
/// i.e. a value fixed by the enclosing row. A conjunct over a variable bound
/// by a later `FOR` is not a hint here.
///
/// Restricted to a top-level conjunct so the surviving FILTER still applies the
/// whole expression: the index only narrows candidates, it never decides.
///
/// The expression is the plan's own, not a copy: see [`super::eval::ListCache`].
fn correlated_eq_hint<'p>(
    plan: &'p LogicalPlan,
    var: &str,
    row: &Env,
) -> Option<(Vec<String>, &'p crate::ast::Expr)> {
    for op in plan.row_ops() {
        if let PlanOp::Filter(filter) = op
            && let Some(hint) = eq_conjunct(filter, var, row)
        {
            return Some(hint);
        }
    }
    None
}

fn eq_conjunct<'p>(
    expr: &'p crate::ast::Expr,
    var: &str,
    row: &Env,
) -> Option<(Vec<String>, &'p crate::ast::Expr)> {
    use crate::ast::{BinaryOp, Expr};
    match expr {
        Expr::Binary {
            left,
            op: BinaryOp::And,
            right,
        } => eq_conjunct(left, var, row).or_else(|| eq_conjunct(right, var, row)),
        Expr::Binary {
            left,
            op: BinaryOp::Eq,
            right,
        } => scan_path(left, var)
            .filter(|_| !mentions_var(right, var) && bound_in(right, row))
            .map(|path| (path, right.as_ref()))
            .or_else(|| {
                scan_path(right, var)
                    .filter(|_| !mentions_var(left, var) && bound_in(left, row))
                    .map(|path| (path, left.as_ref()))
            }),
        _ => None,
    }
}

fn scan_path(expr: &crate::ast::Expr, var: &str) -> Option<Vec<String>> {
    let crate::ast::Expr::Identifier(parts) = expr else {
        return None;
    };
    (parts.len() >= 2 && parts[0] == var).then(|| parts[1..].to_vec())
}

/// Whether every name `expr` reads is bound in `row`. Conservative like
/// [`mentions_var`]: a subquery counts as unbound, and every variant is
/// classified so none falls through.
fn bound_in(expr: &crate::ast::Expr, row: &Env) -> bool {
    use crate::ast::Expr;
    match expr {
        Expr::Identifier(parts) => parts.first().is_some_and(|p| row.contains_key(p)),
        Expr::BindVar(_)
        | Expr::String(_)
        | Expr::Number(_)
        | Expr::Bool(_)
        | Expr::Null
        | Expr::Current => true,
        Expr::Array(items) => items.iter().all(|i| bound_in(i, row)),
        Expr::Object(fields) => fields.iter().all(|f| bound_in(&f.value, row)),
        Expr::Unary { expr, .. } => bound_in(expr, row),
        Expr::Binary { left, right, .. } => bound_in(left, row) && bound_in(right, row),
        Expr::FunctionCall { args, .. } => args.iter().all(|a| bound_in(a, row)),
        Expr::Field { base, .. } => bound_in(base, row),
        Expr::Index { base, index: part } | Expr::Expand { base, each: part } => {
            bound_in(base, row) && bound_in(part, row)
        }
        Expr::Conditional {
            condition,
            then_branch,
            else_branch,
        } => bound_in(condition, row) && bound_in(then_branch, row) && bound_in(else_branch, row),
        Expr::Subquery(_) => false,
    }
}

/// Whether `expr` may read `var`. Conservative: a mention anywhere, or a
/// subquery (which may close over anything), counts. A false positive only
/// costs an optimization; a false negative would evaluate `expr` without
/// `var` bound, so every variant is classified and none falls through.
pub(super) fn mentions_var(expr: &crate::ast::Expr, var: &str) -> bool {
    use crate::ast::Expr;
    match expr {
        Expr::Identifier(parts) => parts.first().is_some_and(|p| p == var),
        Expr::BindVar(_)
        | Expr::String(_)
        | Expr::Number(_)
        | Expr::Bool(_)
        | Expr::Null
        | Expr::Current => false,
        Expr::Array(items) => items.iter().any(|i| mentions_var(i, var)),
        Expr::Object(fields) => fields.iter().any(|f| mentions_var(&f.value, var)),
        Expr::Unary { expr, .. } => mentions_var(expr, var),
        Expr::Binary { left, right, .. } => mentions_var(left, var) || mentions_var(right, var),
        Expr::FunctionCall { args, .. } => args.iter().any(|a| mentions_var(a, var)),
        Expr::Field { base, .. } => mentions_var(base, var),
        Expr::Index { base, index: part } | Expr::Expand { base, each: part } => {
            mentions_var(base, var) || mentions_var(part, var)
        }
        Expr::Conditional {
            condition,
            then_branch,
            else_branch,
        } => {
            mentions_var(condition, var)
                || mentions_var(then_branch, var)
                || mentions_var(else_branch, var)
        }
        Expr::Subquery(_) => true,
    }
}

/// How one `FOR` site may be expanded.
struct ExpandOpts<'a> {
    /// The site may be consumed by move (body runs exactly once).
    single_pass: bool,
    /// `var.path == <row-fixed expr>` to serve from a hash index (D1b).
    correlated_eq: Option<&'a (Vec<String>, &'a crate::ast::Expr)>,
}

/// Hold each value `env` owns by pointer, so the rows a `FOR` builds from it
/// share the value instead of each holding a copy. The value was charged when
/// it was bound; the rows that share it are not charged for it again.
fn share_row(env: &mut Env) {
    for binding in env.values_mut() {
        if let Binding::Owned(value) = binding {
            *binding = Binding::Row(std::sync::Arc::new(std::mem::take(value)));
        }
    }
}

fn expand_for(
    var: &str,
    source: &PlanSource,
    this_site: usize,
    mut rows: Vec<Env>,
    materialized: &mut Materialized,
    cx: &RunCx<'_>,
    opts: ExpandOpts<'_>,
) -> Result<Vec<Env>, ExecutionError> {
    let ExpandOpts {
        single_pass,
        correlated_eq,
    } = opts;
    // Every source below copies the outer row into each row it produces.
    rows.iter_mut().for_each(share_row);
    match source {
        PlanSource::CollectionScan { collection } => {
            // Single-pass bodies consume the site by move: the common
            // single-FOR scan binds each fetched document without cloning
            // it.
            if single_pass && rows.len() == 1 {
                let Some(SiteRows::Docs(docs)) = materialized.remove(&this_site) else {
                    return Err(ExecutionError::CollectionNotFound(collection.clone()));
                };
                let base = &rows[0];
                // Moved out of the site, so only the outer bindings are copies.
                cx.charge_joined(base, docs.len(), 0)?;
                return Ok(docs
                    .into_iter()
                    .map(|doc| {
                        let mut next = base.clone();
                        next.insert(var.to_string(), doc.into());
                        next
                    })
                    .collect());
            }
            // A correlated equality against this site: index it once, then
            // serve each outer row by hash lookup instead of expanding the
            // whole site and letting FILTER throw it away.
            if let Some((path, expr)) = correlated_eq {
                index_site(materialized, this_site, path, collection, &cx.deadline)?;
                let Some(SiteRows::IndexedDocs { docs, index }) = materialized.get(&this_site)
                else {
                    return Err(ExecutionError::CollectionNotFound(collection.clone()));
                };
                // Each row binds a pointer to a document the site holds.
                let per_row = binding_weight(var);
                let mut out = Vec::new();
                let mut ticks = 0u32;
                for env in &rows {
                    cx.deadline.check()?;
                    let matches = index.candidates(&eval_expr(expr, env, &cx.eval())?);
                    cx.charge_joined(
                        env,
                        matches.len(),
                        per_row.saturating_mul(matches.len() as u64),
                    )?;
                    for &at in matches {
                        cx.deadline.check_every(&mut ticks)?;
                        let mut next = env.clone();
                        next.insert(var.to_string(), Binding::Row(Arc::clone(&docs[at])));
                        out.push(next);
                    }
                }
                return Ok(out);
            }
            let Some(docs) = shared_docs(materialized, this_site) else {
                return Err(ExecutionError::CollectionNotFound(collection.clone()));
            };
            // The whole product is charged before a row of it exists. Each
            // row binds a pointer to a document the site holds.
            cx.charge_product(&rows, docs.len(), || {
                binding_weight(var).saturating_mul(docs.len() as u64)
            })?;
            let mut out =
                Vec::with_capacity(rows.len().saturating_mul(docs.len()).min(JOIN_RESERVE_ROWS));
            let mut ticks = 0u32;
            for env in &rows {
                cx.deadline.check()?;
                for doc in docs {
                    cx.deadline.check_every(&mut ticks)?;
                    let mut next = env.clone();
                    next.insert(var.to_string(), Binding::Row(Arc::clone(doc)));
                    out.push(next);
                }
            }
            Ok(out)
        }
        PlanSource::Traversal {
            edge_var,
            path_var,
            ends,
            ..
        } if matches!(
            materialized.get(&this_site),
            Some(SiteRows::CorrelatedTraversal { .. })
        ) =>
        {
            let Some(SiteRows::CorrelatedTraversal {
                route,
                bind_edge,
                bind_path,
            }) = materialized.get(&this_site)
            else {
                unreachable!("guarded by the match arm")
            };
            let Some(source) = cx.traversals else {
                return Err(ExecutionError::Backend(
                    "a correlated traversal needs a traversal source".into(),
                ));
            };
            // Each row binds pointers to the hits.
            let per_row = binding_weight(var)
                .saturating_add(if *bind_edge {
                    binding_weight(edge_var)
                } else {
                    0
                })
                .saturating_add(if *bind_path {
                    binding_weight(path_var)
                } else {
                    0
                });
            let mut out = Vec::new();
            for env in &rows {
                cx.deadline.check()?;
                let Some(ids) = EndIds::of_row(ends, env, &cx.eval())? else {
                    continue;
                };
                let Some(hits) = source.get(this_site, &ids, route)? else {
                    source.miss(this_site, &ids);
                    continue;
                };
                cx.charge(hits.len())?;
                let values = if cx.memory.enabled() && !source.counts_hits() {
                    hits_weight(&hits, *bind_edge, *bind_path)
                } else {
                    0
                };
                cx.charge_joined(
                    env,
                    hits.len(),
                    per_row
                        .saturating_mul(hits.len() as u64)
                        .saturating_add(values),
                )?;
                for hit in hits.iter() {
                    let mut next = env.clone();
                    next.insert(var.to_string(), Binding::Row(Arc::clone(&hit.vertex)));
                    if *bind_edge && let Some(edge) = &hit.edge {
                        next.insert(edge_var.to_string(), Binding::Row(Arc::clone(edge)));
                    }
                    if *bind_path && let Some(path) = &hit.path {
                        next.insert(path_var.to_string(), Binding::Row(Arc::clone(path)));
                    }
                    out.push(next);
                }
            }
            Ok(out)
        }
        PlanSource::VectorSearch { .. }
        | PlanSource::TextSearch { .. }
        | PlanSource::Traversal { .. } => {
            // An uncorrelated traversal (and every search) is
            // materialized before the run. In the first-FOR case `rows` is the
            // single synthetic env, and the site moves out without a clone.
            let outermost = rows.len() == 1 && rows[0].is_empty();
            if outermost && single_pass {
                let Some(SiteRows::Envs(envs)) = materialized.remove(&this_site) else {
                    return Err(ExecutionError::Backend(
                        "special source was not materialized".into(),
                    ));
                };
                cx.charge_rows(envs.len() as u64)?;
                return Ok(envs);
            }
            let Some(SiteRows::Envs(envs)) = materialized.get_mut(&this_site) else {
                return Err(ExecutionError::Backend(
                    "special source was not materialized".into(),
                ));
            };
            // Hold the site's values by pointer, so the rows below share them;
            // they were charged when the site was materialized.
            envs.iter_mut().for_each(share_row);
            let envs = &*envs;
            let envs_weight = || {
                envs.iter()
                    .fold(0u64, |total, env| total.saturating_add(env_weight(env)))
            };
            cx.charge_product(&rows, envs.len(), envs_weight)?;
            if outermost {
                return Ok(envs.clone());
            }
            // Since D2 an uncorrelated traversal may also sit in a non-first
            // FOR, where it joins against the rows above it. Merging rather
            // than replacing is what keeps those outer bindings visible.
            let mut out =
                Vec::with_capacity(rows.len().saturating_mul(envs.len()).min(JOIN_RESERVE_ROWS));
            let mut ticks = 0u32;
            for env in &rows {
                cx.deadline.check()?;
                for site_env in envs {
                    cx.deadline.check_every(&mut ticks)?;
                    let mut next = env.clone();
                    next.extend(site_env.iter().map(|(k, v)| (k.clone(), v.clone())));
                    out.push(next);
                }
            }
            Ok(out)
        }
        PlanSource::VarRef(name) => {
            let mut out = Vec::new();
            for env in &rows {
                cx.deadline.check()?;
                let value = env.get(name).map_or(Value::Null, |b| Value::clone(b));
                expand_array(var, value, env, &mut out, cx)?;
            }
            Ok(out)
        }
        PlanSource::Expression(expr) => {
            let mut out = Vec::new();
            for env in &rows {
                cx.deadline.check()?;
                let value = eval_expr(expr, env, &cx.eval())?;
                expand_array(var, value, env, &mut out, cx)?;
            }
            Ok(out)
        }
    }
}

/// Iterate an array value into per-element environments. Null iterates as
/// empty (missing fields are common in documents); any other non-array is
/// an error rather than a silent skip, except in a round that met a read not
/// fetched yet: there the value may stand on that read's placeholder, so the
/// source iterates as empty and the round runs again once the read is
/// fetched. In the settled round the same scalar is final.
fn expand_array(
    var: &str,
    value: Value,
    base: &Env,
    out: &mut Vec<Env>,
    cx: &RunCx<'_>,
) -> Result<(), ExecutionError> {
    match value {
        Value::Array(items) => {
            cx.charge(items.len())?;
            // The elements move into the rows; this array is their only
            // charge as row bindings.
            let bytes = if cx.memory.enabled() {
                docs_weight(&items)
            } else {
                0
            };
            cx.charge_joined(base, items.len(), bytes)?;
            for item in items {
                let mut next = base.clone();
                next.insert(var.to_string(), item.into());
                out.push(next);
            }
            Ok(())
        }
        Value::Null => Ok(()),
        _ if super::eval::is_provisional(cx.provisional) => Ok(()),
        _ => Err(ExecutionError::ExpectedArraySource),
    }
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod tests;
