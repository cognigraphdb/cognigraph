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
            ..Default::default()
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
    code: &str,
    needle: &str,
) {
    let (actual, body) = respond(state, caller, script).await;
    assert_eq!(actual, status, "{script}: {body}");
    assert_eq!(body["code"], code, "{script}: {body}");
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
            "lua_syntax_error",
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
        (r#"return graph.get_document("vecs")"#, "graph.get_document"),
        ("return function() end", "function"),
    ] {
        expect(
            &state,
            Some(user(Role::Editor)),
            script,
            StatusCode::UNPROCESSABLE_ENTITY,
            "lua_script_error",
            needle,
        )
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_stopped_at_a_limit_is_unprocessable() {
    let mut state = state().await;
    state.lua_instruction_limit = Some(50_000);
    expect(
        &state,
        Some(user(Role::Editor)),
        "while true do end",
        StatusCode::UNPROCESSABLE_ENTITY,
        "lua_limit_exceeded",
        "instruction limit",
    )
    .await;

    state.lua_instruction_limit = None;
    state.cgql_budget.time_budget_ms = Some(50);
    expect(
        &state,
        Some(user(Role::Editor)),
        "while true do end",
        StatusCode::UNPROCESSABLE_ENTITY,
        "lua_limit_exceeded",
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
        "lua_limit_exceeded",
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
            "validation_error",
            "graph.traverse: Validation error: `max_depth` is 99",
        ),
        (
            r#"return graph.neighbors("vecs/v", {direction = "sideways"})"#,
            StatusCode::BAD_REQUEST,
            "validation_error",
            "graph.neighbors: Validation error: `direction` must be",
        ),
        (
            r#"return graph.neighbors("vecs/v", {limt = 5})"#,
            StatusCode::BAD_REQUEST,
            "validation_error",
            "graph.neighbors: Validation error: there is no option `limt`",
        ),
        (
            r#"return graph.similarity("vecs", {1, 0, 0})"#,
            StatusCode::BAD_REQUEST,
            "validation_error",
            "graph.similarity: Validation error: the query vector's dimension is 3",
        ),
        (
            r#"return graph.find_documents("vecs", {limit = 1e12})"#,
            StatusCode::BAD_REQUEST,
            "validation_error",
            "graph.find_documents: Validation error: `limit` is 1000000000000; the maximum is 1000",
        ),
        (
            r#"return graph.query("FOR d IN")"#,
            StatusCode::BAD_REQUEST,
            "validation_error",
            "graph.query",
        ),
        (
            r#"return graph.query("FOR d IN missing RETURN d")"#,
            StatusCode::NOT_FOUND,
            "collection_not_found",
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
/// or unreachable store would, or panic when it is `PANIC`.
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
        let error = self.1.clone();
        assert!(!error.to_string().contains(PANIC), "{error}");
        Err(error)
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
    for (error, status, code, needle) in [
        (
            CogniGraphError::BackendError("injected store read failure".into()),
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "injected store read failure",
        ),
        (
            CogniGraphError::ConnectionError("injected store outage".into()),
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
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
        assert_eq!(body["code"], code, "{body}");
        let message = body["error"].as_str().unwrap();
        assert!(message.contains("graph.get_document"), "{message}");
        assert!(message.contains(needle), "{message}");
    }
}

const PANIC: &str = "panic with an internal detail";

/// What a panic says is for the log, not for the caller.
#[tokio::test(flavor = "multi_thread")]
async fn a_panic_under_a_script_does_not_send_its_text() {
    let error = CogniGraphError::BackendError(PANIC.into());
    let state = AppState::new_shared(Arc::new(BrokenReads(NativeBackend::new(), error)));
    let script = r#"return pcall(graph.get_document, "vecs", "v")"#;
    let (status, body) = respond(&state, Some(user(Role::Editor)), script).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert!(!body.to_string().contains(PANIC), "{body}");
    let text = body["error"].as_str().unwrap();
    assert!(text.ends_with("the script did not finish"), "{text}");
}

/// A fault of the engine, and a stop for a request that was dropped, are
/// not the caller's script: they stay 500.
#[test]
fn an_engine_fault_or_a_cancelled_run_is_a_server_error() {
    for failure in [
        cognigraph_lua::ScriptFailure::Engine,
        cognigraph_lua::ScriptFailure::Stopped(cognigraph_lua::ScriptStop::Cancelled),
    ] {
        let failed = cognigraph_lua::ScriptError {
            failure,
            message: "fault".into(),
            line: Some(3),
            traceback: None,
            raised: None,
        };
        let error = super::super::lua_errors::script_error(failed, false);
        assert!(
            matches!(error.innermost(), CogniGraphError::LuaError(m) if m == "fault"),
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
        "forbidden",
        "graph.create_document requires documents:write",
    )
    .await;
}

/// The place is in fields of its own, and the text has neither a traceback
/// nor, for a binding, a line that could be taken for the query's.
#[tokio::test(flavor = "multi_thread")]
async fn a_failure_says_where_in_the_script_it_was() {
    let state = state().await;
    for (script, error, line) in [
        (
            "local x = 1\nreturn (",
            "Lua script error: syntax error: script:2: unexpected symbol near '<eof>'",
            2,
        ),
        (
            "local x = 1\nerror('boom')",
            "Lua script error: runtime error: script:2: boom",
            2,
        ),
        (
            "local x = 1\n\nlocal d = graph.create_document('vecs', { _key = 'v' })",
            "graph.create_document: Document conflict: vecs/v",
            3,
        ),
        (
            "local x = 1\nlocal ok, e = pcall(function()\n graph.update_document('vecs', 'none', {})\nend)\nerror(e)",
            "graph.update_document: Document not found: vecs/none",
            3,
        ),
    ] {
        let (_, body) = respond(&state, Some(user(Role::Editor)), script).await;
        assert_eq!(body["error"], error, "{script}");
        assert_eq!(body["line"], line, "{script}: {body}");
        assert!(body.get("data").is_none(), "{body}");
    }
    let script = "local function check(d)\n  error('no title')\nend\ncheck({})";
    let (_, body) = respond(&state, Some(user(Role::Editor)), script).await;
    assert_eq!(
        body["traceback"],
        "script:2: in local 'check'\nscript:4: in main chunk"
    );
}

/// Caught and raised again, an error answers as it would have at once.
#[tokio::test(flavor = "multi_thread")]
async fn an_error_raised_again_keeps_its_status() {
    let mut state = state().await;
    state.cgql_budget.max_source_rows = Some(3);
    for call in [
        r#"graph.create_document("vecs", {_key = "v"})"#,
        r#"graph.update_document("vecs", "none", {})"#,
        r#"graph.find_documents("vecs", {limt = 1})"#,
        r#"graph.get_document()"#,
        r#"graph.query("FOR d IN missing RETURN d")"#,
        r#"graph.query("FOR n IN [1,2,3,4,5] RETURN n")"#,
        r#"graph.query("FOR u IN _users RETURN u")"#,
        r#"graph.embed("text")"#,
    ] {
        let (status, at_once) = respond(&state, Some(user(Role::Editor)), call).await;
        assert!(!status.is_success(), "{call}");
        let script = format!("local ok, e = pcall(function() {call} end) error(e)");
        let (again, body) = respond(&state, Some(user(Role::Editor)), &script).await;
        assert_eq!(again, status, "{call}: {body}");
        for field in ["error", "code", "line", "budget", "limit", "unit"] {
            assert_eq!(body.get(field), at_once.get(field), "{call}: {field}");
        }
        // What the script saw is what the client is told.
        let script = format!("local ok, e = pcall(function() {call} end) return e.code");
        let (_, seen) = respond(&state, Some(user(Role::Editor)), &script).await;
        assert_eq!(seen["result"], at_once["code"], "{call}");
    }
    // The same for what the caller may not do.
    for call in [
        r#"graph.create_document("vecs", {})"#,
        r#"graph.query('REMOVE "v" IN vecs')"#,
    ] {
        let script = format!("local ok, e = pcall(function() {call} end) error(e)");
        let (status, body) = respond(&state, Some(user(Role::ScriptRunner)), &script).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{call}: {body}");
        assert_eq!(body["code"], "forbidden");
    }
}

/// A script can answer with an error of its own making.
#[tokio::test(flavor = "multi_thread")]
async fn a_raised_table_reaches_the_client_as_data() {
    let state = state().await;
    let script = r#"error({ code = "out_of_stock", message = "nothing left", items = { "a" } })"#;
    let (status, body) = respond(&state, Some(user(Role::Viewer)), script).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        body,
        json!({
            "error": "Lua script error: runtime error: nothing left",
            "code": "lua_script_error",
            "line": 1,
            "traceback": "script:1: in main chunk",
            "data": { "code": "out_of_stock", "message": "nothing left", "items": ["a"] },
        })
    );
}
