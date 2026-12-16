//! Durable-work recovery per tenant without opening every tenant store at
//! startup.
//!
//! A tenant is marked in the control store before a durable job is written
//! for it (`mark_pending_work`), so after a crash the marker can be stale but
//! never missing. Startup recovers the marked tenants (their queued work must
//! resume without waiting for a request) and defers every other tenant to
//! its first admission, which runs the same recovery before the request.
//! When the markers are not known to be complete (a control store written
//! by an older version) startup recovers every tenant once, as before, and
//! then declares them complete.
//!
//! A tenant whose jobs or promotion records cannot be recovered is fenced,
//! not fatal: its durable jobs are refused and its promotion mutations
//! latched, health names it, its other requests are served, and so are the
//! other tenants. `retry_failed_recovery` (the Admin recover routes) runs the
//! recovery again and lifts the fences when it succeeds.

use crate::panic_boundary::Recover;
use std::collections::HashMap;
use std::sync::Mutex;

use super::*;
use crate::state::AppState;

/// Tenants whose recovery startup deferred, with the incarnation it saw.
#[derive(Default)]
pub struct RecoveryLedger {
    deferred: Mutex<HashMap<String, String>>,
    // Unlike unmarked, lazily opened tenants, these may own active slots.
    waiting_for_count: Mutex<std::collections::HashSet<String>>,
    /// Recovery errors by tenant and incarnation, until that incarnation is
    /// recovered or retired. A new tenant of the same name never meets them.
    failed: Mutex<HashMap<(String, String), String>>,
    /// Holds a recovery that counted no work just before it clears the marker.
    #[cfg(test)]
    before_clear: marker_race_tests::Hold,
}

impl RecoveryLedger {
    fn defer(&self, tenant: &str, incarnation: &str) {
        self.deferred
            .lock()
            .recover()
            .insert(tenant.to_string(), incarnation.to_string());
    }

    /// The tenant was recovered by other means (activation after suspension).
    pub fn forget(&self, tenant: &str) {
        self.deferred.lock().recover().remove(tenant);
        self.waiting_for_count.lock().recover().remove(tenant);
    }

    pub(crate) fn awaiting_job_count(&self) -> bool {
        !self.waiting_for_count.lock().recover().is_empty()
    }

    fn deferred_incarnation(&self, tenant: &str) -> Option<String> {
        self.deferred.lock().recover().get(tenant).cloned()
    }

    /// Tenants still waiting for their first admission.
    pub fn deferred(&self) -> Vec<String> {
        self.deferred.lock().recover().keys().cloned().collect()
    }

    /// The tenant was deleted: nothing recorded about it outlives it.
    pub fn retire(&self, tenant: &str) {
        self.forget(tenant);
        self.failed
            .lock()
            .recover()
            .retain(|(failed, _), _| failed != tenant);
    }

    fn record_failure(&self, tenant: &str, incarnation: &str, error: &CogniGraphError) {
        self.failed.lock().recover().insert(
            (tenant.to_string(), incarnation.to_string()),
            error.to_string(),
        );
    }

    /// This incarnation's jobs and promotions were both recovered.
    pub fn recovered(&self, tenant: &str, incarnation: &str) {
        self.failed
            .lock()
            .recover()
            .remove(&(tenant.to_string(), incarnation.to_string()));
    }

    /// The error that fenced this incarnation, while its recovery has not
    /// succeeded.
    pub fn failure(&self, tenant: &str, incarnation: &str) -> Option<String> {
        self.failed
            .lock()
            .recover()
            .get(&(tenant.to_string(), incarnation.to_string()))
            .cloned()
    }

    /// Tenants whose recovery failed, fenced until it succeeds, sorted.
    pub fn failed(&self) -> Vec<String> {
        let failed = self.failed.lock().recover();
        let mut tenants: Vec<String> = failed.keys().map(|(tenant, _)| tenant.clone()).collect();
        tenants.sort();
        tenants.dedup();
        tenants
    }
}

/// Markers are only kept where tenant stores are separate from the control
/// store; a single store is always opened and recovered at startup.
fn keeps_markers(state: &AppState) -> Option<&cognigraph_auth::AuthProvider> {
    state.tenant_registry.as_ref()?;
    state.auth.as_deref()
}

/// Mark `tenant` as holding recoverable work before its job is written.
pub async fn mark_pending_work(state: &AppState, tenant: &str) -> Result<()> {
    match keeps_markers(state) {
        Some(auth) => auth.mark_pending_work(tenant).await,
        None => Ok(()),
    }
}

/// Clear `tenant`'s marker. The caller holds the jobs' transition lock and
/// counted no work under it: every admission marks under the same lock.
pub async fn clear_pending_work(state: &AppState, tenant: &str) -> Result<()> {
    let Some(auth) = keeps_markers(state) else {
        return Ok(());
    };
    #[cfg(test)]
    state.tenant_recovery.before_clear.wait().await;
    auth.clear_pending_work(tenant).await
}

/// Recover one tenant's durable jobs and promotion heads now, fence what
/// fails, and bring its marker in line with what is left. Returns the
/// recovered job and repaired head counts, or the jobs' error before the
/// promotions', once the tenant is fenced. A busy worker, a store pool with
/// no free slot or a control-store error is not fenced: the recovery did not
/// run, or says nothing about the tenant's records.
async fn recover_tenant(
    state: &AppState,
    tenant: &str,
    incarnation: &str,
) -> Result<std::result::Result<(usize, usize), CogniGraphError>> {
    // Held to the end, so no later part finds the pool full. A store that
    // cannot be opened fails the recovery below, which reports it.
    let store = state
        .tenant_registry
        .as_ref()
        .map(|registry| registry.store(tenant));
    let _store = match store {
        Some(Err(error @ CogniGraphError::CapacityExceeded(_))) => return Err(error),
        store => store.and_then(Result::ok),
    };
    let (jobs, marker) = match state
        .jobs
        .recover_tenant_and_marker(state.clone(), tenant.to_string(), incarnation.to_string())
        .await
    {
        Ok(crate::jobs::JobRecovery::Busy) => {
            return Err(crate::jobs::JobManager::worker_busy(tenant));
        }
        Ok(crate::jobs::JobRecovery::Complete { count, marker }) => (Ok(count), marker),
        Err(error) => (Err(tenant_failure("durable job", tenant, error)), Ok(())),
    };
    match &jobs {
        Ok(count) if *count > 0 => tracing::info!(tenant, count, "recovered durable jobs"),
        Ok(_) => {}
        Err(error) => state.jobs.fence_unrecovered(tenant, error),
    }
    // Promotion recovery runs whatever the jobs did: its fence is separate.
    let promotions = CURRENT_TENANT
        .scope(
            tenant.to_string(),
            state.promotions.recover_tenant(tenant, incarnation),
        )
        .await
        .map_err(|error| {
            // A refused record latches, here also when it was refused before
            // validation. A store that could not be read or written does
            // not: nothing was found wrong with the records.
            state.promotions.record_integrity_error(tenant, &error);
            tenant_failure("promotion", tenant, error)
        });
    if let Ok(repaired) = &promotions
        && *repaired > 0
    {
        tracing::info!(tenant, count = repaired, "repaired derived promotion heads");
    }
    // Job recovery cleared the marker if it counted no work; by now a new
    // job may have set it again. Work that is left, or could not be
    // recovered, is marked for the next start.
    marker?;
    if !matches!(&jobs, Ok(0)) {
        mark_pending_work(state, tenant).await?;
    }
    let outcome = match (jobs, promotions) {
        (Ok(count), Ok(repaired)) => Ok((count, repaired)),
        (Err(jobs), Err(promotions)) => Err(both(jobs, promotions)),
        (Err(error), Ok(_)) | (Ok(_), Err(error)) => Err(error),
    };
    match &outcome {
        Ok(_) => state.tenant_recovery.recovered(tenant, incarnation),
        Err(error) => {
            tracing::error!(
                tenant,
                error = %error,
                "tenant recovery failed; the tenant is fenced until POST /api/admin/promotions/recover or POST /api/admin/jobs/recover succeeds"
            );
            state
                .tenant_recovery
                .record_failure(tenant, incarnation, error);
        }
    }
    Ok(outcome)
}

/// An import checked the promotion records and rebuilt the job queue, which
/// lifted the job fence of a failed recovery. The failure is over with it,
/// unless the promotion authority is still degraded: then that is what is
/// left of it.
pub fn jobs_recovered_by_import(state: &AppState, tenant: &str, incarnation: &str) {
    if state.tenant_recovery.failure(tenant, incarnation).is_none() {
        return;
    }
    match state.promotions.ensure_mutations_healthy(tenant) {
        Ok(()) => state.tenant_recovery.recovered(tenant, incarnation),
        Err(degraded) => state
            .tenant_recovery
            .record_failure(tenant, incarnation, &degraded),
    }
}

/// What the checks of a stored record refuse is a conflict with the stored
/// authority. Some of them serve requests too, where the same finding is the
/// caller's mistake (400) or a missing right (403); here the caller sent
/// neither.
pub fn stored_authority_error(error: CogniGraphError) -> CogniGraphError {
    match error {
        CogniGraphError::ValidationError(message)
        | CogniGraphError::Forbidden(message)
        | CogniGraphError::AuthError(message) => CogniGraphError::DocumentConflict(message),
        error => error,
    }
}

/// One part of a tenant's recovery failed, naming the tenant. A stored record
/// that does not parse is unreadable (503), an unavailable store stays
/// unavailable, records that contradict each other or their digests are a
/// conflict (409), and anything else is a backend error.
fn tenant_failure(part: &str, tenant: &str, error: CogniGraphError) -> CogniGraphError {
    let message = format!("{part} recovery failed for tenant `{tenant}`: {error}");
    match stored_authority_error(error) {
        CogniGraphError::SerializationError(_) | CogniGraphError::UnreadableRecord(_) => {
            CogniGraphError::UnreadableRecord(message)
        }
        CogniGraphError::DocumentConflict(_) => CogniGraphError::DocumentConflict(message),
        CogniGraphError::ConnectionError(_) => CogniGraphError::ConnectionError(message),
        _ => CogniGraphError::BackendError(message),
    }
}

/// The error of a tenant whose jobs and promotions both failed: the jobs'
/// kind, and both messages, the jobs' first.
fn both(jobs: CogniGraphError, promotions: CogniGraphError) -> CogniGraphError {
    match jobs {
        CogniGraphError::UnreadableRecord(message) => {
            CogniGraphError::UnreadableRecord(format!("{message}; {promotions}"))
        }
        CogniGraphError::ConnectionError(message) => {
            CogniGraphError::ConnectionError(format!("{message}; {promotions}"))
        }
        CogniGraphError::DocumentConflict(message) => {
            CogniGraphError::DocumentConflict(format!("{message}; {promotions}"))
        }
        CogniGraphError::BackendError(message) => {
            CogniGraphError::BackendError(format!("{message}; {promotions}"))
        }
        // `tenant_failure` makes no other kind.
        other => CogniGraphError::BackendError(format!("{other}; {promotions}")),
    }
}

async fn startup_targets(state: &AppState) -> Result<Vec<(String, String, bool)>> {
    let mut targets = Vec::new();
    let Some(auth) = &state.auth else {
        targets.push((
            DEFAULT_TENANT.to_string(),
            DEFAULT_TENANT.to_string(),
            false,
        ));
        return Ok(targets);
    };
    let mut saw_default = false;
    for tenant in auth.list_tenants().await? {
        if tenant.name == DEFAULT_TENANT {
            saw_default = true;
        }
        let paused = tenant.status == cognigraph_auth::TenantStatus::Suspended;
        let incarnation = if tenant.name == DEFAULT_TENANT {
            DEFAULT_TENANT.to_string()
        } else if tenant.incarnation.is_empty() {
            format!("legacy:{}", tenant.created_at)
        } else {
            tenant.incarnation
        };
        targets.push((tenant.name, incarnation, paused));
    }
    if !saw_default {
        targets.push((
            DEFAULT_TENANT.to_string(),
            DEFAULT_TENANT.to_string(),
            false,
        ));
    }
    Ok(targets)
}

/// Startup recovery. Suspended tenants are fenced whether or not they are
/// recovered now. A tenant that finds every store of the pool in use is
/// recovered later, by its first request or in the background. Returns the
/// tenants recovered now with their job counts, in the order recovered.
pub async fn recover_at_startup(state: &AppState) -> Result<Vec<(String, usize)>> {
    let marked = match keeps_markers(state) {
        Some(auth) => auth.pending_work().await?,
        None => None,
    };
    let mut recovered = Vec::new();
    let mut waiting = Vec::new();
    for (tenant, incarnation, paused) in startup_targets(state).await? {
        if paused {
            // Suspended work still consumes global admission capacity. Fence
            // it before rebuilding the authoritative active set so a later
            // activation cannot create an admission window.
            state.jobs.pause_tenant(&tenant).await;
        }
        let now = marked
            .as_ref()
            .is_none_or(|marked| marked.contains(&tenant));
        if now {
            match recover_tenant(state, &tenant, &incarnation).await {
                Ok(Ok((count, _))) => recovered.push((tenant, count)),
                // Fenced, and left out of the result.
                Ok(Err(_)) => {}
                Err(CogniGraphError::CapacityExceeded(error)) => {
                    tracing::warn!(tenant, error, "tenant recovery waits for a store");
                    // It may hold work: a restart before then must find it.
                    mark_pending_work(state, &tenant).await?;
                    state.tenant_recovery.defer(&tenant, &incarnation);
                    state
                        .tenant_recovery
                        .waiting_for_count
                        .lock()
                        .recover()
                        .insert(tenant.clone());
                    waiting.push((tenant, incarnation));
                }
                Err(error) => return Err(error),
            }
        } else {
            state.tenant_recovery.defer(&tenant, &incarnation);
        }
    }
    if marked.is_none()
        && let Some(auth) = keeps_markers(state)
    {
        auth.pending_work_complete().await?;
    }
    super::recovery_waiting::recover_when_open(state, waiting);
    Ok(recovered)
}

/// Run a deferred tenant's recovery before its first admitted request. The
/// caller holds the tenant lifecycle lock, so one admission recovers it.
pub async fn ensure_recovered(state: &AppState, tenant: &str, incarnation: &str) -> Result<()> {
    let Some(deferred) = state.tenant_recovery.deferred_incarnation(tenant) else {
        return Ok(());
    };
    if deferred != incarnation {
        // Deleted and recreated since startup: the old incarnation's records
        // were retired with its store; the new one starts empty.
        state.tenant_recovery.forget(tenant);
        return Ok(());
    }
    // A failed recovery fences the tenant; the request is still served. One
    // that could not run leaves the tenant deferred for the next request.
    let _ = recover_tenant(state, tenant, incarnation).await?;
    state.tenant_recovery.forget(tenant);
    Ok(())
}

/// Run again the recovery of a tenant fenced by a failed one, and lift the
/// fences when it succeeds.
/// Returns the repaired head count, or None when no retry was needed.
pub async fn retry_failed_recovery(
    state: &AppState,
    tenant: &str,
    incarnation: &str,
) -> Result<Option<usize>> {
    if state.tenant_recovery.failure(tenant, incarnation).is_none() {
        return Ok(None);
    }
    recover_tenant(state, tenant, incarnation)
        .await?
        .map(|(_, repaired)| Some(repaired))
}

#[cfg(test)]
#[path = "recovery_marker_race_tests.rs"]
mod marker_race_tests;

#[cfg(test)]
#[path = "recovery_poison_tests.rs"]
mod poison_tests;

#[cfg(test)]
#[path = "recovery_isolation_tests.rs"]
mod isolation_tests;

#[cfg(test)]
#[path = "recovery_diagnostics_tests.rs"]
mod diagnostics_tests;

#[cfg(all(test, feature = "enterprise"))]
#[path = "recovery_incarnation_tests.rs"]
mod incarnation_tests;

#[cfg(all(test, feature = "enterprise"))]
#[path = "recovery_preview_tests.rs"]
mod preview_tests;

#[cfg(all(test, feature = "enterprise"))]
#[path = "recovery_first_request_tests.rs"]
mod first_request_tests;

#[cfg(all(test, feature = "enterprise"))]
#[path = "recovery_capacity_tests.rs"]
mod capacity_tests;
