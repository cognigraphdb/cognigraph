//! The request of `POST /api/lua/execute`: a script and its parameters.

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;

async fn post_text(body: String) -> (StatusCode, String) {
    let state = AppState::new(NativeBackend::new());
    let request = Request::post("/execute")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap();
    let response = router().with_state(state).oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_reads_its_parameters() {
    let body = r#"{"script":"return params","params":{"n":1,"x":1.0,"none":null,"list":[]}}"#;
    let (status, answer) = post_text(body.into()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer,
        r#"{"result":{"list":[],"n":1,"none":null,"x":1.0}}"#
    );
    for body in [
        json!({ "script": "return params.limit or 10" }),
        json!({ "script": "return params.limit or 10", "params": null }),
    ] {
        let (status, answer) = post_text(body.to_string()).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer, r#"{"result":10}"#);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn parameters_are_bind_variables_too() {
    let script = r#"return graph.query("FOR n IN @list FILTER n > @least RETURN n", params)"#;
    let body = json!({ "script": script, "params": { "list": [1, 2, 3], "least": 1 } });
    let (status, answer) = post_text(body.to_string()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let answer: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(answer["result"], json!([2, 3]));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_field_is_refused_by_name() {
    for field in ["args", "bind_vars", "Params", "timeout_ms"] {
        let mut body = json!({ "script": "return 1" });
        body[field] = json!({ "a": 1 });
        let (status, answer) = post_text(body.to_string()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        assert!(
            answer.contains(&format!("unknown field `{field}`")),
            "{answer}"
        );
    }
}
