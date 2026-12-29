//! The defaults that the OpenAPI specification gives for a traversal: a client
//! made from it may fill them in, whatever else it asks for.

use axum::http::StatusCode;
use serde_json::{Map, Value, json};

use super::traverse_tests::{line, post};

#[tokio::test]
async fn a_client_may_send_every_default() {
    let spec: Value = serde_json::from_str(crate::openapi_drift::SPEC).unwrap();
    let request = &spec["paths"]["/api/graph/traverse"]["post"]["requestBody"];
    let schema = &request["content"]["application/json"]["schema"];
    let fields = schema["properties"].as_object().unwrap();
    let mut body: Map<String, Value> = fields
        .iter()
        .filter_map(|(name, field)| Some((name.clone(), field.get("default")?.clone())))
        .collect();
    assert!(body.contains_key("path_decay"), "{body:?}");
    body.insert("start_vertex".into(), json!("v/n0"));
    body.insert("edge_collection".into(), json!("next"));

    let state = line().await;
    for given in [
        json!({}),
        json!({"target_vertex": "v/n3"}),
        json!({"target_vertex": "v/n3", "prefer": "score"}),
        json!({"target_vertex": "v/n3", "k": 3}),
    ] {
        let mut body = body.clone();
        body.extend(given.as_object().unwrap().clone());
        let (status, text) = post(&state, &Value::Object(body)).await;
        assert_eq!(status, StatusCode::OK, "{given}: {text}");
    }
}
