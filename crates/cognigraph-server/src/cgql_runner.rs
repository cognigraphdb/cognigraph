//! Runs CGQL off the async runtime workers.
//!
//! A query fetches its sources and then joins, groups and sorts without
//! yielding. On a runtime worker that makes every other request scheduled on
//! the worker wait, health checks included. Both query routes therefore hand
//! the whole query to a blocking thread, a bounded number at a time, and the
//! query stops when the request that asked for it is dropped. Lua scripts run
//! the same way and take their places from the same number.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use cognigraph_core::{CogniGraphError, ScriptErrorKind};
use cognigraph_query::{Cancellation, Control, ExecutionBudget, QueryMode};
use serde_json::Value;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::answer::Answer;
use crate::error::AppError;
use crate::request_time::RequestTime;
use crate::sending::Sending;
use crate::state::AppState;
use crate::system_collections::allow_cgql;
use crate::tenancy::{TenantContext, current_tenant};

/// How many CGQL queries and Lua scripts execute at once. One beyond the limit
/// waits for a slot until its request has no time left to run it. The queries
/// of a script run in the script's slot.
///
/// It also waits while the answers that are being sent hold as much as all
/// slots together may.
#[derive(Clone)]
pub struct CgqlSlots {
    permits: Arc<Semaphore>,
    limit: usize,
    sending: Arc<Sending>,
}

/// A place to execute in.
pub(crate) struct Slot {
    _permit: OwnedSemaphorePermit,
    sending: Arc<Sending>,
    request: Option<RequestTime>,
    /// What may be used here.
    pub budget: ExecutionBudget,
    /// That is less than the whole, because the request had less time left.
    short: Option<Short>,
}

struct Short {
    used: Duration,
    ends: Instant,
}

impl Slot {
    /// The work starts now, and may use this much: the whole budget, unless
    /// the request has less time left than that.
    pub fn start(&mut self) -> ExecutionBudget {
        if let Some(request) = self.request
            && let Some(budget) = request.shorten(self.budget)
        {
            self.budget = budget;
            let left = Duration::from_millis(budget.time_budget_ms.unwrap_or_default());
            self.short = Some(Short {
                used: request.used(),
                ends: Instant::now() + left,
            });
        }
        self.budget
    }

    /// Count the answer that was made here among those being sent. To be done
    /// before the slot is given back, or the next one would not know of it.
    pub fn send(&self, answer: Answer) -> Answer {
        answer.counted(&self.sending)
    }

    /// The error to answer for `error`. A query or script that ended only
    /// because its request had too little time left is not at fault: as long
    /// as it has not tried to write, it can be sent again.
    pub fn judge(&self, error: CogniGraphError, wrote: bool) -> CogniGraphError {
        let Some(short) = &self.short else {
            return error;
        };
        let stopped = match error.innermost() {
            CogniGraphError::QueryBudgetExceeded { budget, .. } => *budget == "time",
            CogniGraphError::ScriptError { kind, .. } => {
                matches!(kind, ScriptErrorKind::Limit) && Instant::now() >= short.ends
            }
            _ => false,
        };
        if wrote || !stopped {
            return error;
        }
        // It has waited here, or its client was slow to send it.
        CogniGraphError::CapacityExceeded(format!(
            "it started late: {:.1} s of the request's time had passed, and the {:.1} s that were left were not enough; nothing was written",
            short.used.as_secs_f64(),
            self.budget.time_budget_ms.unwrap_or_default() as f64 / 1000.0
        ))
    }
}

impl CgqlSlots {
    /// `max_memory_bytes` is what each may hold. `None` is no limit, neither
    /// for one nor for the answers that are being sent.
    pub fn new(limit: usize, max_memory_bytes: Option<u64>) -> Self {
        let limit = limit.clamp(1, Semaphore::MAX_PERMITS);
        let most_unsent = max_memory_bytes
            .and_then(|bytes| usize::try_from(bytes).ok())
            .and_then(|bytes| bytes.checked_mul(limit));
        Self {
            permits: Arc::new(Semaphore::new(limit)),
            limit,
            sending: Arc::new(Sending::new(most_unsent)),
        }
    }

    #[cfg(test)]
    pub(crate) fn most_unsent(&self) -> Option<usize> {
        self.sending.most()
    }

    pub fn limit(&self) -> usize {
        self.limit
    }

    /// Wait for a slot. Move it to the thread that does the work, so that it
    /// is free when the work has really stopped, not when the request is gone.
    ///
    /// What it may use of `whole` is known when it [starts](Slot::start).
    pub(crate) async fn take(&self, whole: ExecutionBudget) -> Result<Slot, AppError> {
        let turn = async {
            let permit = self
                .permits
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| unfinished("the execution slots are closed"))?;
            // With the slot in hand: no more than there are slots go on at once
            // when there is room again.
            self.sending.room().await;
            Ok::<_, AppError>(permit)
        };
        let request = RequestTime::current();
        let permit = match request.and_then(|request| request.last_start()) {
            Some(last) => tokio::time::timeout_at(last.into(), turn)
                .await
                .map_err(|_| {
                    AppError(CogniGraphError::CapacityExceeded(
                        "the server is busy: no place to run became free in time; nothing was run"
                            .into(),
                    ))
                })??,
            None => turn.await?,
        };
        Ok(Slot {
            _permit: permit,
            sending: self.sending.clone(),
            request,
            budget: whole,
            short: None,
        })
    }

    /// Slots nothing holds right now.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn free(&self) -> usize {
        self.permits.available_permits()
    }
}

impl Default for CgqlSlots {
    fn default() -> Self {
        Self::new(default_concurrency(), None)
    }
}

/// The limit when `COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES` is unset. One
/// query per CPU: the work is CPU-bound, so more would only take turns.
pub(crate) fn default_concurrency() -> usize {
    std::thread::available_parallelism().map_or(1, std::num::NonZero::get)
}

/// Dropping the request future tells its running query to stop.
struct CancelOnDrop(Cancellation);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Execute one CGQL query for an HTTP request, under the server's budget, and
/// write its rows as the answer. A query that names a system collection is
/// refused. All of it happens in the query's slot: what a result
/// takes in memory is then bounded by the number of slots, and what waits to be
/// sent by the same amount again.
///
/// The time budget starts when the query starts, not while it waits for a
/// slot, but ends before the request does. A query that tried to write sweeps
/// cached results when it ends, whatever the outcome and whether or not the
/// request is still there: it may have written before it failed or was
/// cancelled.
pub(crate) async fn run(
    state: &AppState,
    query: String,
    bind_vars: HashMap<String, Value>,
    mode: QueryMode,
) -> Result<Answer, AppError> {
    let mut slot = state.cgql_slots.take(state.cgql_budget).await?;
    let cancellation = Cancellation::new();
    let _cancel = CancelOnDrop(cancellation.clone());
    // A blocking thread is outside the request's tenant scope; without the
    // captured context the query would read the default tenant's store.
    let context = TenantContext::capture(current_tenant());
    let worker_context = context.clone();
    let backend = state.backend.clone();
    let runtime = tokio::runtime::Handle::current();
    let attempted_write = Arc::new(AtomicBool::new(false));
    let worker_attempt = attempted_write.clone();
    let worker = tokio::task::spawn_blocking(move || {
        runtime.block_on(worker_context.scope(async move {
            // The thread may have been long in coming.
            let budget = slot.start();
            let rows = cognigraph_query::parse_and_execute_backend_controlled(
                &query,
                backend.as_ref(),
                &bind_vars,
                mode,
                budget,
                Control {
                    cancellation: Some(&cancellation),
                    attempted_write: Some(&worker_attempt),
                    allow: Some(&allow_cgql),
                },
            )
            .await
            .map_err(|error| {
                let AppError(error) = crate::cgql_errors::cgql_error(error, &budget);
                AppError(slot.judge(error, worker_attempt.load(Ordering::Relaxed)))
            })?;
            Answer::rows(rows)
                .map(|answer| slot.send(answer))
                .map_err(AppError)
        }))
    });
    if matches!(mode, QueryMode::ReadOnly) {
        // Nothing to sweep, and many small queries at once are answered about
        // a tenth faster without another task for each.
        return worker
            .await
            .map_err(|error| unfinished(&error.to_string()))?;
    }
    let supervisor_state = state.clone();
    // The supervisor outlives a dropped request, so that the sweep below
    // still runs after a cancelled or timed-out write.
    let supervisor = tokio::spawn(context.scope(async move {
        let worker = worker.await;
        if attempted_write.load(Ordering::Relaxed) {
            supervisor_state.invalidate_search_results().await;
        }
        worker
    }));
    supervisor
        .await
        .map_err(|error| unfinished(&error.to_string()))?
        .map_err(|error| unfinished(&error.to_string()))?
}

/// The worker panicked or the runtime is shutting down: a server failure.
fn unfinished(reason: &str) -> AppError {
    tracing::error!(reason, "CGQL query did not finish");
    AppError(CogniGraphError::QueryError(
        "the query did not finish".into(),
    ))
}

#[cfg(test)]
#[path = "cgql_runner_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "cgql_runner_answers_tests.rs"]
mod answers_tests;

#[cfg(test)]
#[path = "cgql_runner_late_tests.rs"]
mod late_tests;

#[cfg(all(test, feature = "enterprise"))]
#[path = "cgql_runner_tenant_tests.rs"]
mod tenant_tests;
