//! Tenants with durable work that startup could not open, because every slot
//! of the store pool was in use. Their work must resume without waiting for a
//! request, so it is tried again until a slot is free.

use std::time::Duration;

use cognigraph_core::CogniGraphError;

use super::ensure_recovered;
use crate::state::AppState;

const FIRST_DELAY: Duration = Duration::from_millis(100);
const LAST_DELAY: Duration = Duration::from_secs(5);

/// Recover each tenant (with its incarnation) in the background. The first
/// request of a tenant can do it earlier.
pub(super) fn recover_when_open(state: &AppState, mut waiting: Vec<(String, String)>) {
    if waiting.is_empty() {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        let mut delay = FIRST_DELAY;
        while !waiting.is_empty() && !state.jobs.is_shutting_down() {
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(LAST_DELAY);
            let mut still = Vec::new();
            for (tenant, incarnation) in waiting {
                // As an admission does: one recovery of a tenant at a time.
                let _admission = state.tenant_lifecycle_lock.lock().await;
                match ensure_recovered(&state, &tenant, &incarnation).await {
                    Ok(()) => tracing::info!(tenant, "recovered a tenant that waited for a store"),
                    Err(error) => {
                        if !matches!(error, CogniGraphError::CapacityExceeded(_)) {
                            tracing::warn!(tenant, %error, "tenant recovery will be tried again");
                        }
                        still.push((tenant, incarnation));
                    }
                }
            }
            waiting = still;
        }
    });
}
