//! The recent-errors ring behind `GET /api/admin/logs`.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use crate::panic_boundary::Recover;

/// A recorded non-2xx response — the raw material for the console's
/// server-logs panel and, later, an outbound webhook sink.
#[derive(Debug, Clone, Serialize)]
pub struct ErrorEvent {
    /// Monotonic per-process sequence — a stable unique id (timestamps
    /// collide within a second) for ordering, client keys, and dedup.
    pub seq: u64,
    /// Unix seconds when the response was recorded.
    pub at: u64,
    pub method: String,
    pub path: String,
    pub status: u16,
    pub latency_ms: u64,
    /// The response's `error` field when it was our JSON error body, else
    /// a short snippet; empty when the body had none.
    pub message: String,
    /// The tenant the request belongs to: set once the caller is identified,
    /// whether the request was then served or rejected. `None` when no caller
    /// could be identified (a missing or invalid token) and for routes outside
    /// the auth gate. Such an event still records the path that was asked
    /// for, so on a multi-tenant server it is shown to a tenant admin only
    /// with that path redacted.
    pub tenant: Option<String>,
}

/// Bounded in-memory ring of recent non-2xx events. Intentionally
/// process-local and lossy: it is an at-a-glance operational aid, not an
/// audit log. (A durable/streamed sink — e.g. forwarding each `record`
/// to a Datadog Vector or other HTTP consumer — is the natural next step
/// and would hang off `record`.)
///
/// Events of an identified caller and unattributed ones are kept in two
/// rings of `capacity` each, so anyone sending failing requests without a
/// credential cannot push a tenant's events out of its admins' view.
pub struct RecentErrors {
    pub(crate) events: Mutex<Rings>,
    capacity: usize,
    seq: AtomicU64,
}

#[derive(Default)]
pub(crate) struct Rings {
    attributed: VecDeque<ErrorEvent>,
    unattributed: VecDeque<ErrorEvent>,
}

impl RecentErrors {
    pub fn new(capacity: usize) -> Self {
        Self {
            events: Mutex::new(Rings::default()),
            capacity,
            seq: AtomicU64::new(0),
        }
    }

    /// Stamp the event with the next sequence number and store it. The
    /// caller leaves `seq` at its default (0); this owns it.
    pub fn record(&self, mut event: ErrorEvent) {
        event.seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let mut rings = self.events.lock().recover();
        let ring = if event.tenant.is_some() {
            &mut rings.attributed
        } else {
            &mut rings.unattributed
        };
        if ring.len() == self.capacity {
            ring.pop_front();
        }
        ring.push_back(event);
    }

    /// Newest first. With a `tenant`, only that tenant's events and the
    /// unattributed ones are returned; `None` means no filter (authentication
    /// disabled).
    ///
    /// `redact_unattributed` is set on a multi-tenant server: an unattributed
    /// event may be another tenant's request, so its path is cut down to the
    /// route it hit before a tenant admin sees it.
    pub fn snapshot(&self, tenant: Option<&str>, redact_unattributed: bool) -> Vec<ErrorEvent> {
        let rings = self.events.lock().recover();
        let mut events: Vec<&ErrorEvent> = rings
            .attributed
            .iter()
            .chain(rings.unattributed.iter())
            .collect();
        events.sort_unstable_by_key(|event| std::cmp::Reverse(event.seq));
        events
            .into_iter()
            .filter_map(|event| match (tenant, &event.tenant) {
                (Some(caller), Some(event_tenant)) => {
                    (caller == event_tenant).then(|| event.clone())
                }
                (Some(_), None) if redact_unattributed => Some(ErrorEvent {
                    path: redacted_path(&event.path),
                    ..event.clone()
                }),
                (Some(_), None) | (None, _) => Some(event.clone()),
            })
            .collect()
    }
}

/// Keep the route, drop what was asked of it: `/api/documents/patients/p-1`
/// becomes `/api/documents/…`. Paths of one or two segments are routes
/// already and stay as they are.
fn redacted_path(path: &str) -> String {
    let mut segments = path.split('/').filter(|segment| !segment.is_empty());
    let kept: Vec<&str> = segments.by_ref().take(2).collect();
    if segments.next().is_none() {
        return path.to_string();
    }
    format!("/{}/…", kept.join("/"))
}

#[cfg(test)]
#[path = "recent_errors_tests.rs"]
mod tests;
