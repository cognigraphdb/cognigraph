//! A Lua script that fails for a reason in the script answers 4xx with a
//! stable `code`; only a fault of the server or its store answers 500. The
//! request trace logs only 5xx responses as failures, so a client's script
//! errors stay out of the server-error log.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use cognigraph_auth::Role;
use cognigraph_core::{
    CogniGraphError, CollectionType, Direction, DocumentId, GraphBackend, IndexDef, Result,
    SearchHit, TraversalOpts, TraversalPath, VectorSearchOpts,
};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use super::*;

fn user(role: Role) -> Extension<User> {
    Extension(User {
        key: format!("{role:?}"),
        username: format!("{role:?}"),
        role,
        tenant: "default".into(),
    })
}

async fn respond(
    state: &AppState,
    caller: Option<Extension<User>>,
    script: &str,
) -> (StatusCode, Value) {
    let response = match execute_script(
        State(state.clone()),
        caller,
        Json(ExecuteRequest {
            script: script.into(),
        }),
    )
    .await
    {
        Ok(json) => json.into_response(),
        Err(error) => error.into_response(),
    };
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

/// Assert the status, the `code` and that the message holds `needle`.
async fn expect(
    state: &AppState,
    caller: Option<Extension<User>>,
    script: &str,
    status: StatusCode,
    code: Option<&str>,
    needle: &str,
) {
    let (actual, body) = respond(state, caller, script).await;
    assert_eq!(actual, status, "{script}: {body}");
    assert_eq!(
        body.get("code").and_then(Value::as_str),
        code,
        "{script}: {body}"
    );
    let message = body["error"].as_str().unwrap_or_default();
    assert!(message.contains(needle), "{script}: {message}");
}

async fn state() -> AppState {
    let backend = NativeBackend::new();
    backend
        .create_document("vecs", json!({"_key": "v", "embedding": [1.0, 0.0]}))
        .await
        .unwrap();
    AppState::new(backend)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_that_does_not_parse_is_a_bad_request() {
    let state = state().await;
    for script in ["return (", "local = 1", "end"] {
        expect(
            &state,
            Some(user(Role::Editor)),
            script,
            StatusCode::BAD_REQUEST,
            Some("lua_syntax_error"),
            "syntax error",
        )
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_that_raises_an_error_is_unprocessable() {
    let state = state().await;
    for (script, needle) in [
        (r#"error("boom")"#, "boom"),
        ("local t = nil; return t.x", "attempt to index"),
        (
            r#"return graph.neighbors("vecs/v", "sideways")"#,
            "invalid direction",
        ),
        (r#"return graph.get_document("vecs")"#, "graph.get_document"),
        ("return function() end", "function"),
    ] {
        expect(
            &state,
            Some(user(Role::Editor)),
            script,
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("lua_script_error"),
            needle,
        )
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_stopped_at_a_limit_is_unprocessable() {
    let mut state = state().await;
    state.lua_instruction_limit = 50_000;
    expect(
        &state,
        Some(user(Role::Editor)),
        "while true do end",
        StatusCode::UNPROCESSABLE_ENTITY,
        Some("lua_limit_exceeded"),
        "instruction limit",
    )
    .await;

    state.lua_instruction_limit = u32::MAX;
    state.cgql_budget.time_budget_ms = Some(50);
    expect(
        &state,
        Some(user(Role::Editor)),
        "while true do end",
        StatusCode::UNPROCESSABLE_ENTITY,
        Some("lua_limit_exceeded"),
        "time budget",
    )
    .await;

    state.cgql_budget.time_budget_ms = None;
    state.cgql_budget.max_memory_bytes = Some(1 << 20);
    expect(
        &state,
        Some(user(Role::Editor)),
        r#"return #string.rep("x", 1e8)"#,
        StatusCode::UNPROCESSABLE_ENTITY,
        Some("lua_limit_exceeded"),
        "memory limit",
    )
    .await;
}

/// A binding that refuses its input answers as the same refusal does on the
/// HTTP route for it, with the binding named.
#[tokio::test(flavor = "multi_thread")]
async fn a_binding_refusal_keeps_its_own_status() {
    let mut state = state().await;
    for (script, status, code, needle) in [
        (
            r#"return graph.traverse("vecs/v", {edge_collection = "links", max_depth = 99})"#,
            StatusCode::BAD_REQUEST,
            None,
            "graph.traverse: Validation error: `max_depth` is 99",
        ),
        (
            r#"return graph.similarity("vecs", {1, 0, 0})"#,
            StatusCode::BAD_REQUEST,
            None,
            "graph.similarity: Validation error: the query vector's dimension is 3",
        ),
        (
            r#"return graph.find_documents("vecs", {limit = 1e12})"#,
            StatusCode::BAD_REQUEST,
            None,
            "graph.find_documents: Validation error: `limit` is 1000000000000; the maximum is 1000",
        ),
        (
            r#"return graph.query("FOR d IN")"#,
            StatusCode::BAD_REQUEST,
            None,
            "graph.query",
        ),
        (
            r#"return graph.query("FOR d IN missing RETURN d")"#,
            StatusCode::NOT_FOUND,
            None,
            "missing",
        ),
    ] {
        expect(
            &state,
            Some(user(Role::Editor)),
            script,
            status,
            code,
            needle,
        )
        .await;
    }

    state.cgql_budget.max_source_rows = Some(3);
    let (status, body) = respond(
        &state,
        Some(user(Role::Editor)),
        r#"return graph.query("FOR n IN [1,2,3,4,5] RETURN n")"#,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], json!("query_budget_exceeded"));
    assert_eq!(body["budget"], json!("source_rows"));
    assert_eq!(body["limit"], json!(3));
}

/// A Native store whose document reads fail with the given error, as a broken
/// or unreachable store would.
struct BrokenReads(NativeBackend, CogniGraphError);

#[async_trait]
impl GraphBackend for BrokenReads {
    fn backend_name(&self) -> &str {
        "broken-reads"
    }
    async fn create_document(&self, collection: &str, doc: Value) -> Result<DocumentId> {
        self.0.create_document(collection, doc).await
    }
    async fn get_document(&self, _: &str, _: &str) -> Result<Option<Value>> {
        Err(self.1.clone())
    }
    async fn update_document(&self, collection: &str, key: &str, patch: Value) -> Result<Value> {
        self.0.update_document(collection, key, patch).await
    }
    async fn replace_document(&self, collection: &str, key: &str, doc: Value) -> Result<Value> {
        self.0.replace_document(collection, key, doc).await
    }
    async fn delete_document(&self, collection: &str, key: &str) -> Result<bool> {
        self.0.delete_document(collection, key).await
    }
    async fn list_documents(
        &self,
        collection: &str,
        limit: Option<usize>,
        offset: Option<usize>,
    ) -> Result<Vec<Value>> {
        self.0.list_documents(collection, limit, offset).await
    }
    async fn create_edge(&self, collection: &str, edge: Value) -> Result<DocumentId> {
        self.0.create_edge(collection, edge).await
    }
    async fn upsert_edge(
        &self,
        collection: &str,
        from: &str,
        to: &str,
        relation: &str,
        props: Value,
    ) -> Result<Value> {
        self.0
            .upsert_edge(collection, from, to, relation, props)
            .await
    }
    async fn get_edges(&self, collection: &str, id: &str, dir: Direction) -> Result<Vec<Value>> {
        self.0.get_edges(collection, id, dir).await
    }
    async fn traverse(&self, start: &str, opts: &TraversalOpts) -> Result<Vec<TraversalPath>> {
        self.0.traverse(start, opts).await
    }
    async fn vector_search(
        &self,
        collection: &str,
        vector: &[f64],
        opts: &VectorSearchOpts,
    ) -> Result<Vec<SearchHit>> {
        self.0.vector_search(collection, vector, opts).await
    }
    async fn query(&self, query: &str, binds: HashMap<String, Value>) -> Result<Vec<Value>> {
        self.0.query(query, binds).await
    }
    async fn ensure_collection(&self, name: &str, kind: CollectionType) -> Result<()> {
        self.0.ensure_collection(name, kind).await
    }
    async fn ensure_index(&self, collection: &str, index: &IndexDef) -> Result<()> {
        self.0.ensure_index(collection, index).await
    }
    async fn drop_collection(&self, name: &str) -> Result<()> {
        self.0.drop_collection(name).await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_store_fault_inside_a_binding_is_still_a_server_error() {
    for (error, status, needle) in [
        (
            CogniGraphError::BackendError("injected store read failure".into()),
            StatusCode::INTERNAL_SERVER_ERROR,
            "injected store read failure",
        ),
        (
            CogniGraphError::ConnectionError("injected store outage".into()),
            StatusCode::SERVICE_UNAVAILABLE,
            "injected store outage",
        ),
    ] {
        let state = AppState::new_shared(Arc::new(BrokenReads(NativeBackend::new(), error)));
        let (actual, body) = respond(
            &state,
            Some(user(Role::Editor)),
            r#"return graph.get_document("vecs", "v")"#,
        )
        .await;
        assert_eq!(actual, status, "{body}");
        assert!(body.get("code").is_none(), "{body}");
        let message = body["error"].as_str().unwrap();
        assert!(message.contains("graph.get_document"), "{message}");
        assert!(message.contains(needle), "{message}");
    }
}

/// A fault of the engine, and a stop for a request that was dropped, are
/// not the caller's script: they stay 500.
#[test]
fn an_engine_fault_or_a_cancelled_run_is_a_server_error() {
    let budget = cognigraph_query::ExecutionBudget::default();
    for failure in [
        cognigraph_lua::ScriptFailure::Engine,
        cognigraph_lua::ScriptFailure::Stopped(cognigraph_lua::ScriptStop::Cancelled),
    ] {
        let error = super::super::lua_errors::script_error(failure, "fault".into(), false, &budget);
        assert!(
            matches!(&error, CogniGraphError::LuaError(m) if m == "fault"),
            "{error:?}"
        );
        assert_eq!(
            AppError(error).into_response().status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }
}

/// With authentication off the request has no user and Lua stays read-only;
/// the refusal says so instead of naming a scope nobody can hold.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_without_authentication_is_refused_as_read_only() {
    let state = state().await;
    for script in [
        r#"return graph.create_document("notes", {title = "x"})"#,
        r#"return graph.query('INSERT {title: "x"} INTO notes')"#,
    ] {
        let (status, body) = respond(&state, None, script).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{script}: {body}");
        let message = body["error"].as_str().unwrap();
        assert!(
            message.contains("Lua is read-only when authentication is disabled"),
            "{script}: {message}"
        );
    }
    // A signed-in caller without the write scope still hears which scope.
    expect(
        &state,
        Some(user(Role::ScriptRunner)),
        r#"return graph.create_document("notes", {title = "x"})"#,
        StatusCode::FORBIDDEN,
        None,
        "graph.create_document requires documents:write",
    )
    .await;
}
