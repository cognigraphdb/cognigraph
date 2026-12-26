//! What the stores of the process count for `GET /metrics`, all together: the
//! store of a tenant is opened and closed while the process runs.

use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) struct Counter {
    name: &'static str,
    total: AtomicU64,
}

impl Counter {
    const fn new(name: &'static str) -> Self {
        let total = AtomicU64::new(0);
        Self { name, total }
    }

    pub(crate) fn add_one(&self) {
        self.total.fetch_add(1, Ordering::Relaxed);
    }
}

/// Walks of a paged collection to find the documents that pass the filter of
/// a vector search.
pub(crate) static FILTER_WALKS: Counter = Counter::new("cognigraph_vector_filter_walks_total");
/// Vector searches that needed no such walk because an earlier one had found
/// them.
pub(crate) static FILTER_REUSES: Counter = Counter::new("cognigraph_vector_filter_reuses_total");

/// The counters in Prometheus text format.
pub fn metrics_text() -> String {
    let line = |counter: &Counter| {
        let (name, total) = (counter.name, counter.total.load(Ordering::Relaxed));
        format!("# TYPE {name} counter\n{name} {total}\n")
    };
    [&FILTER_WALKS, &FILTER_REUSES].map(line).concat()
}
