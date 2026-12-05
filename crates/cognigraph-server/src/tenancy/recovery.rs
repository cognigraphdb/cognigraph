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

use std::collections::HashMap;
use std::sync::Mutex;

use super::*;
use crate::state::AppState;

/// Tenants whose recovery startup deferred, with the incarnation it saw.
#[derive(Default)]
pub struct RecoveryLedger {
    deferred: Mutex<HashMap<String, String>>,
}

impl RecoveryLedger {
    fn defer(&self, tenant: &str, incarnation: &str) {
        self.deferred
            .lock()
            .expect("recovery ledger lock")
            .insert(tenant.to_string(), incarnation.to_string());
    }

    /// The tenant was recovered by other means (activation after suspension).
    pub fn forget(&self, tenant: &str) {
        self.deferred
            .lock()
            .expect("recovery ledger lock")
            .remove(tenant);
    }

    fn deferred_incarnation(&self, tenant: &str) -> Option<String> {
        self.deferred
            .lock()
            .expect("recovery ledger lock")
            .get(tenant)
            .cloned()
    }

    /// Tenants still waiting for their first admission.
    pub fn deferred(&self) -> Vec<String> {
        self.deferred
            .lock()
            .expect("recovery ledger lock")
            .keys()
            .cloned()
            .collect()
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

/// Recover one tenant's durable jobs and promotion heads now, and bring its
/// marker in line with what is left. Returns the recovered job count.
async fn recover_now(state: &AppState, tenant: &str, incarnation: &str) -> Result<usize> {
    let count = state
        .jobs
        .recover_tenant(state.clone(), tenant.to_string(), incarnation.to_string())
        .await
        .map_err(|error| {
            CogniGraphError::BackendError(format!(
                "durable job recovery failed for tenant `{tenant}`: {error}"
            ))
        })?;
    if count > 0 {
        tracing::info!(tenant, count, "recovered durable jobs");
    }
    let repaired = CURRENT_TENANT
        .scope(
            tenant.to_string(),
            state.promotions.recover_tenant(tenant, incarnation),
        )
        .await
        .map_err(|error| {
            CogniGraphError::BackendError(format!(
                "promotion recovery failed for tenant `{tenant}`: {error}"
            ))
        })?;
    if repaired > 0 {
        tracing::info!(tenant, count = repaired, "repaired derived promotion heads");
    }
    if let Some(auth) = keeps_markers(state) {
        if count > 0 {
            auth.mark_pending_work(tenant).await?;
        } else {
            auth.clear_pending_work(tenant).await?;
        }
    }
    Ok(count)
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
/// recovered now. Returns the tenants recovered now with their job counts,
/// in the order recovered.
pub async fn recover_at_startup(state: &AppState) -> Result<Vec<(String, usize)>> {
    let marked = match keeps_markers(state) {
        Some(auth) => auth.pending_work().await?,
        None => None,
    };
    let mut recovered = Vec::new();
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
            let count = recover_now(state, &tenant, &incarnation).await?;
            recovered.push((tenant, count));
        } else {
            state.tenant_recovery.defer(&tenant, &incarnation);
        }
    }
    if marked.is_none()
        && let Some(auth) = keeps_markers(state)
    {
        auth.pending_work_complete().await?;
    }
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
    recover_now(state, tenant, incarnation).await?;
    state.tenant_recovery.forget(tenant);
    Ok(())
}
