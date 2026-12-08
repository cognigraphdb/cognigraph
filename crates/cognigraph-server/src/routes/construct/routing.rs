//! Routing.

use super::*;

/// Routes that mutate the graph or spend model calls (write scope).
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/ingest", post(ingest))
        .route("/governed-ingest", post(governed_ingest))
        .route("/propose", post(propose))
        .route("/review", post(review))
        // `async: true` hands the whole corpus to the durable job framework, so
        // this route legitimately carries job-sized input. The larger limit is
        // scoped to /draft alone — every other construct route keeps the default
        // request ceiling.
        .route(
            "/draft",
            post(draft).layer(DefaultBodyLimit::max(
                crate::jobs::MAX_JOB_INPUT_BYTES + 64 * 1024,
            )),
        )
        .route("/draft/{id}/accept", post(draft_accept))
        .route("/directed", post(directed))
        // Asks the completion provider once or twice per question: it
        // spends model budget, so it needs write scope like the other
        // provider-backed routes.
        .route("/answer-eval", post(answer_eval_route))
}
/// The construct routes with their scopes, as the server mounts them.
pub fn guarded_router(state: &AppState) -> Router<AppState> {
    use crate::auth_middleware::{self, ScopePolicy};
    use cognigraph_auth::Scope;
    let guard = |read: Scope, write: Scope| {
        axum::middleware::from_fn_with_state(
            (state.clone(), ScopePolicy { read, write }),
            auth_middleware::check,
        )
    };
    router()
        .route_layer(guard(Scope::GraphRead, Scope::GraphWrite))
        // evaluate is a POST (spec in the body) but read-only in
        // effect — viewers may measure.
        .merge(eval_router().route_layer(guard(Scope::GraphRead, Scope::GraphRead)))
}

/// Read-effect routes that call no model (read scope, despite the POST verb).
pub fn eval_router() -> Router<AppState> {
    Router::new()
        .route("/evaluate", post(evaluate_space))
        .route("/advise", post(advise))
}
