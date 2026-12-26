//! `GET /metrics`: the counters of the process and its stores in Prometheus
//! text format, with the job and promotion counters in Enterprise. They span
//! every tenant of the process, so with authentication on the route needs a
//! credential whose role grants the Admin scope, or in multi-tenant mode,
//! where an Admin administers one tenant, the host administrator's TenantAdmin
//! scope.

use std::sync::Arc;

use axum::Router;
use axum::routing::get;

use cognigraph_auth::Scope;

use crate::auth_middleware::{ScopePolicy, check};
use crate::hardening::Metrics;
use crate::state::AppState;

pub fn router(state: &AppState, metrics: Arc<Metrics>) -> Router<AppState> {
    #[cfg(feature = "enterprise")]
    let (jobs, promotions) = (state.jobs.clone(), state.promotions.clone());
    let scope = process_scope(state);
    let admin = ScopePolicy {
        read: scope,
        write: scope,
    };
    Router::new().route(
        "/metrics",
        get(move || {
            let metrics = metrics.clone();
            #[cfg(feature = "enterprise")]
            let (jobs, promotions) = (jobs.clone(), promotions.clone());
            async move {
                let text = metrics.render() + &cognigraph_native::metrics_text();
                #[cfg(feature = "enterprise")]
                let text = text + &jobs.metrics_text() + &promotions.metrics_text();
                text
            }
        })
        .route_layer(axum::middleware::from_fn_with_state(
            (state.clone(), admin),
            check,
        )),
    )
}

/// The scope that covers the whole process: Admin with one tenant,
/// TenantAdmin (the host administrator) with many.
fn process_scope(state: &AppState) -> Scope {
    #[cfg(feature = "enterprise")]
    if state.tenant_registry.is_some() {
        return Scope::TenantAdmin;
    }
    #[cfg(not(feature = "enterprise"))]
    let _ = state;
    Scope::Admin
}

#[cfg(test)]
#[path = "metrics_tests.rs"]
mod tests;
