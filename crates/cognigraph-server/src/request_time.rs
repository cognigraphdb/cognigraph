//! What is left of a request's time when its query or script gets its turn.
//!
//! The request timeout counts from the arrival of a request, the time budget
//! of a query from its start. One that waited long could run into the timeout:
//! a write would be stored and answered with 408, and its client would send it
//! again. So it has only the time that is left, and near the end of it nothing
//! starts any more.

use std::time::{Duration, Instant};

use cognigraph_query::ExecutionBudget;
use tokio::task::futures::TaskLocalFuture;

tokio::task_local! {
    static CURRENT: RequestTime;
}

/// Read in the request's own task only: a task that it spawns has none.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RequestTime {
    arrived: Instant,
    timeout: Duration,
}

impl RequestTime {
    /// Of a request that arrives now.
    pub fn new(timeout: Duration) -> Self {
        Self::since(Instant::now(), timeout)
    }

    pub fn since(arrived: Instant, timeout: Duration) -> Self {
        Self { arrived, timeout }
    }

    pub fn scope<F: Future>(self, request: F) -> TaskLocalFuture<Self, F> {
        CURRENT.scope(self, request)
    }

    pub fn current() -> Option<Self> {
        CURRENT.try_get().ok()
    }

    pub fn used(&self) -> Duration {
        self.arrived.elapsed()
    }

    /// Nothing starts later than this: nine tenths of the timeout. `None` when
    /// it lies past the end of the clock.
    pub fn last_start(&self) -> Option<Instant> {
        self.arrived.checked_add(self.timeout / 10 * 9)
    }

    /// The budget of what starts now, if it cannot have the whole time of
    /// `budget`. What it answers then has a twentieth of the timeout to get
    /// out. A budget that leaves less than that by itself is meant to end with
    /// the request, and one without a time limit too.
    pub fn shorten(&self, budget: ExecutionBudget) -> Option<ExecutionBudget> {
        let end = self.timeout / 20 * 19;
        let whole = Duration::from_millis(budget.time_budget_ms?);
        let left = end.saturating_sub(self.used());
        (left < whole && whole < end).then(|| ExecutionBudget {
            time_budget_ms: Some(left.as_millis().try_into().unwrap_or(u64::MAX)),
            ..budget
        })
    }
}

#[cfg(test)]
#[path = "request_time_tests.rs"]
mod tests;
