//! Backend work off the runtime workers.
//!
//! The Native store answers its reads synchronously inside `async fn`s: a
//! scan, a traversal or an export holds the thread until it is done. Run on
//! a runtime worker, a few such requests leave no worker for anything else,
//! health probes included, and the request timeout cannot fire because the
//! future never yields. Routes hand that work to the blocking pool here, the
//! way the CGQL runner does, with the request's tenant context carried over:
//! a blocking thread is outside the request's tenant scope, and without the
//! captured context the work would read the default tenant's store.
//!
//! A request that times out or goes away stops waiting at once; the store
//! call itself runs to its end on the blocking thread, as it cannot be
//! interrupted.

use std::future::Future;

use cognigraph_core::CogniGraphError;

use crate::tenancy::{TenantContext, current_tenant};

/// Run `work` on the blocking pool under the current tenant context and
/// return its result.
pub(crate) async fn off_runtime<T, F, Fut>(work: F) -> Result<T, CogniGraphError>
where
    T: Send + 'static,
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<T, CogniGraphError>>,
{
    let context = TenantContext::capture(current_tenant());
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || runtime.block_on(context.scope(work())))
        .await
        .map_err(|error| {
            tracing::error!(%error, "backend work did not finish");
            CogniGraphError::BackendError("the backend call did not finish".into())
        })?
}

#[cfg(test)]
#[path = "offload_tests.rs"]
mod tests;
