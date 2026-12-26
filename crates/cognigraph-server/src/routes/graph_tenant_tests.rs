//! A path to a target in a server with tenants.

use std::sync::Arc;

use axum::http::StatusCode;
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use super::traverse_tests::post;
use crate::state::AppState;
use crate::tenancy::{RoutedBackend, TenantContext, TenantRegistry};

/// The same ids in two tenants, linked in one of them only.
#[tokio::test(flavor = "multi_thread")]
async fn a_path_is_searched_in_the_callers_tenant_only() {
    let registry = Arc::new(TenantRegistry::new(
        Box::new(|_| Ok(Arc::new(NativeBackend::new()) as Arc<dyn GraphBackend>)),
        None,
    ));
    for (tenant, steps) in [("acme", vec!["ab", "bc"]), ("globex", vec!["ab"])] {
        let store = registry.store(tenant).unwrap();
        for key in ["a", "b", "c"] {
            let vertex = json!({ "_key": key, "owner": tenant });
            store.create_document("v", vertex).await.unwrap();
        }
        for step in steps {
            let edge = json!({
                "_from": format!("v/{}", &step[..1]), "_to": format!("v/{}", &step[1..])
            });
            store.create_edge("knows", edge).await.unwrap();
        }
    }
    let state = AppState::new_shared(Arc::new(RoutedBackend::new(registry.clone())));
    let body = json!({ "start_vertex": "v/a", "target_vertex": "v/c", "edge_collection": "knows" });
    for (tenant, found) in [("acme", 1), ("globex", 0)] {
        let context =
            TenantContext::admitted(tenant.into(), "first".into(), Some(&registry)).unwrap();
        let (status, text) = context.scope(post(&state, &body)).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        let answer: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(answer["count"], json!(found), "{tenant}: {text}");
        let results = answer["results"].as_array().unwrap();
        for vertex in results
            .iter()
            .flat_map(|path| path["vertices"].as_array().unwrap())
        {
            assert_eq!(vertex["owner"], json!(tenant), "{text}");
        }
    }
}
