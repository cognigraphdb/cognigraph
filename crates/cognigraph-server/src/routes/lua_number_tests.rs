//! A script that moves an exact integer onto a key that held a whole float
//! writes and answers the integer, every digit of it, over the HTTP route.

use axum::http::StatusCode;
use axum::response::IntoResponse;
use cognigraph_auth::Role;
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use super::*;

async fn respond(state: &AppState, script: &str) -> (StatusCode, String) {
    let response = match execute_script(
        State(state.clone()),
        Some(Extension(User {
            key: "editor".into(),
            username: "editor".into(),
            role: Role::Editor,
            tenant: "default".into(),
        })),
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
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exact_integer_moved_onto_a_float_key_keeps_its_digits() {
    let backend = NativeBackend::new();
    backend
        .create_document(
            "c",
            json!({"_key": "a", "f": 1.0, "series": [1.0, 2.0], "big": 9_007_199_254_740_993_u64}),
        )
        .await
        .unwrap();
    let state = AppState::new(backend);
    let (status, body) = respond(
        &state,
        r#"local d = graph.get_document("c", "a")
           d.f = d.big
           d.series[1] = d.big
           d.series[2] = 3
           graph.replace_document("c", "a", d)
           return graph.get_document("c", "a")"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let answered: Value = serde_json::from_str(&body).unwrap();
    for doc in [
        &answered["result"],
        &state.backend.get_document("c", "a").await.unwrap().unwrap(),
    ] {
        assert_eq!(doc["f"].to_string(), "9007199254740993", "{doc}");
        assert_eq!(doc["series"].to_string(), "[9007199254740993,3.0]", "{doc}");
    }
    assert!(body.contains(r#""f":9007199254740993"#), "{body}");
}
