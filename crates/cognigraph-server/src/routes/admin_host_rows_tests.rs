//! A single-store server keeps its control records (users, tokens, tenant
//! records) in the data store, so a snapshot route would hand a tenant Admin
//! the host-admin's credentials and let it write host-level rows. Export
//! leaves out host-level rows: host-admin users, their tokens, tenant
//! records and tenant work markers. Import refuses a snapshot that holds
//! one, or a user row that would replace the host-admin or take its
//! reserved name, with 400, naming the row and writing nothing. Tenant
//! users and their tokens still round-trip. The host-admin of a restored
//! server comes from its bootstrap variable.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use cognigraph_auth::{AuthProvider, BOOTSTRAP_HOST_ADMIN};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;

struct Server {
    state: AppState,
    auth: Arc<AuthProvider>,
    admin: User,
    host_key: String,
}

async fn server() -> Server {
    let backend = Arc::new(NativeBackend::new());
    let auth = Arc::new(AuthProvider::new(backend.clone()).await.unwrap());
    let mut state = AppState::new_shared(backend);
    state.auth = Some(auth.clone());
    let admin = auth
        .create_user("admin", "synthetic-admin-password", Role::Admin)
        .await
        .unwrap();
    auth.bootstrap_host_admin("synthetic-host-password", "HOST_VAR")
        .await
        .unwrap();
    let host_key = auth
        .list_users()
        .await
        .unwrap()
        .into_iter()
        .find(|user| user.role == Role::HostAdmin)
        .unwrap()
        .key;
    auth.create_token(&admin.key, "admin-token", None)
        .await
        .unwrap();
    auth.create_token(&host_key, "host-token", None)
        .await
        .unwrap();
    auth.create_tenant("acme", None).await.unwrap();
    state
        .backend
        .create_document("notes", json!({"_key": "n1", "text": "kept"}))
        .await
        .unwrap();
    Server {
        state,
        auth,
        admin,
        host_key,
    }
}

async fn finish(server: Server) {
    #[cfg(feature = "enterprise")]
    server.state.jobs.shutdown().await;
    let _ = server;
}

async fn send(state: &AppState, admin: &User, request: Request<Body>) -> (StatusCode, Value) {
    let app = router()
        .with_state(state.clone())
        .layer(Extension(admin.clone()));
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

async fn export(server: &Server) -> Value {
    let (status, body) = send(
        &server.state,
        &server.admin,
        Request::get("/export").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

async fn import(server: &Server, snapshot: &Value) -> (StatusCode, Value) {
    send(
        &server.state,
        &server.admin,
        Request::post("/import")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(snapshot).unwrap()))
            .unwrap(),
    )
    .await
}

fn documents<'a>(snapshot: &'a Value, collection: &str) -> Vec<&'a Value> {
    snapshot["collections"][collection]["documents"]
        .as_object()
        .map(|documents| documents.values().collect())
        .unwrap_or_default()
}

#[tokio::test]
async fn export_leaves_out_host_level_rows_and_keeps_tenant_credentials() {
    let server = server().await;
    let snapshot = export(&server).await;
    let users = documents(&snapshot, "_users");
    assert_eq!(users.len(), 1, "{users:?}");
    assert_eq!(users[0]["_key"], json!(server.admin.key));
    assert!(users[0]["password_hash"].is_string(), "tenant hashes stay");
    let tokens = documents(&snapshot, "_tokens");
    assert_eq!(tokens.len(), 1, "{tokens:?}");
    assert_eq!(tokens[0]["user_key"], json!(server.admin.key));
    assert_eq!(documents(&snapshot, "_tenants"), Vec::<&Value>::new());
    assert_eq!(documents(&snapshot, "notes").len(), 1);
    let text = snapshot.to_string();
    assert!(!text.contains(&server.host_key), "the host-admin is named");

    // The filtered export restores into a fresh single-store server, whose
    // own host-admin comes from its bootstrap variable.
    let target = self::server().await;
    let (status, body) = import(&target, &snapshot).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let restored = target.auth.list_users().await.unwrap();
    assert!(restored.iter().any(|user| user.role == Role::HostAdmin));
    assert_eq!(
        restored
            .iter()
            .filter(|user| user.role == Role::HostAdmin)
            .count(),
        1
    );
    finish(target).await;
    finish(server).await;
}

#[tokio::test]
async fn import_refuses_host_level_rows_and_writes_nothing() {
    let server = server().await;
    let host = server.host_key.clone();
    let replaced = format!("_users/{host}");
    let cases: Vec<(&str, Value)> = vec![
        (
            "_users/intruder",
            json!({"_users": {"type": "document", "documents": {"intruder": {
                "_key": "intruder", "username": "intruder", "role": "host-admin",
                "tenant": "default", "password_hash": "x"}}}}),
        ),
        (
            "_tokens/stolen",
            json!({"_tokens": {"type": "document", "documents": {"stolen": {
                "_key": "stolen", "name": "stolen", "user_key": host,
                "token_hash": "0000"}}}}),
        ),
        (
            "_tenants/evil",
            json!({"_tenants": {"type": "document", "documents": {"evil": {
                "_key": "evil", "name": "evil"}}}}),
        ),
        (
            "_tenant_work/acme",
            json!({"_tenant_work": {"type": "document", "documents": {"acme": {
                "_key": "acme"}}}}),
        ),
        (
            replaced.as_str(),
            json!({"_users": {"type": "document", "documents": {host.clone(): {
                "_key": host, "username": "demoted", "role": "admin",
                "tenant": "default", "password_hash": "x"}}}}),
        ),
        (
            "_users/squatter",
            json!({"_users": {"type": "document", "documents": {"squatter": {
                "_key": "squatter", "username": BOOTSTRAP_HOST_ADMIN, "role": "admin",
                "tenant": "default", "password_hash": "x"}}}}),
        ),
    ];
    let before = server.auth.list_users().await.unwrap().len();
    for (row, mut collections) in cases {
        collections["marker"] = json!({"type": "document", "documents": {"m": {"_key": "m"}}});
        let (status, body) = import(&server, &json!({ "collections": collections })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{row}: {body}");
        let error = body["error"].as_str().unwrap_or_default();
        assert!(error.contains(row), "{row}: {error}");
        assert_eq!(
            server
                .state
                .backend
                .get_document("marker", "m")
                .await
                .unwrap(),
            None,
            "{row}: something was written"
        );
    }
    assert_eq!(server.auth.list_users().await.unwrap().len(), before);
    let host_user = server
        .auth
        .get_user(&server.host_key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(host_user.role, Role::HostAdmin);
    finish(server).await;
}
