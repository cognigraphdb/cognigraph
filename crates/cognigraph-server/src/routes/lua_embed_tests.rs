//! `graph.embed` gives a script the vector the search routes make of the same
//! text: the same provider, the same cache and the same refusals.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use cognigraph_cache::{CacheConfig, InMemoryCache};
use cognigraph_core::GraphBackend;
use cognigraph_embeddings::EmbeddingProvider;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;

/// Counts its calls; answers `answer`, or fails without one.
struct Provider {
    calls: Arc<AtomicUsize>,
    answer: Option<Vec<f64>>,
}

#[async_trait::async_trait]
impl EmbeddingProvider for Provider {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let answer = self.answer.clone();
        let answer = answer.ok_or_else(|| anyhow::anyhow!("the secret of the provider"))?;
        Ok(texts.iter().map(|_| answer.clone()).collect())
    }
    fn dimension(&self) -> Option<usize> {
        Some(2)
    }
    fn model_name(&self) -> &str {
        "counting"
    }
}

fn caching() -> CacheConfig {
    CacheConfig {
        enabled: true,
        ..CacheConfig::default()
    }
}

async fn seeded() -> NativeBackend {
    let backend = NativeBackend::new();
    for (key, vector) in [("near", [1.0, 0.0]), ("far", [0.0, 1.0])] {
        let document = json!({ "_key": key, "embedding": vector });
        backend.create_document("docs", document).await.unwrap();
    }
    backend
}

async fn post(state: &AppState, path: &str, body: Value) -> (StatusCode, Value) {
    let app = Router::new()
        .nest("/lua", router())
        .nest("/search", crate::routes::search::router())
        .with_state(state.clone());
    let request = Request::post(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

const FIND: &str = r#"
    local vector = graph.embed("what is near?")
    return graph.similarity("docs", vector, { limit = 1 })[1].document._key"#;

#[tokio::test(flavor = "multi_thread")]
async fn a_script_shares_the_vectors_of_the_search_routes() {
    let calls = Arc::new(AtomicUsize::new(0));
    let state = AppState::new(seeded().await)
        .with_cache(InMemoryCache::new(caching()))
        .with_embedder(Provider {
            calls: calls.clone(),
            answer: Some(vec![1.0, 0.0]),
        });
    for _ in 0..2 {
        let (status, body) = post(&state, "/lua/execute", json!({ "script": FIND })).await;
        assert_eq!(
            (status, &body["result"]),
            (StatusCode::OK, &json!("near")),
            "{body}"
        );
    }
    let search = json!({ "query": "what is near?", "collection": "docs", "limit": 1 });
    let (status, body) = post(&state, "/search/semantic", search).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "one text, one call");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_or_missing_provider_answers_as_on_the_search_route() {
    let failing = AppState::new(seeded().await).with_embedder(Provider {
        calls: Arc::default(),
        answer: None,
    });
    let missing = AppState::new(seeded().await);
    for (state, status) in [
        (failing, StatusCode::BAD_GATEWAY),
        (missing, StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let search = json!({ "query": "x", "collection": "docs" });
        let (expected, route) = post(&state, "/search/semantic", search).await;
        let script = json!({ "script": "return graph.embed('x')" });
        let (actual, body) = post(&state, "/lua/execute", script).await;
        assert_eq!((actual, expected), (status, status), "{body}");
        assert_eq!(body["code"], route["code"]);
        assert_eq!(
            body["error"],
            format!("graph.embed: {}", route["error"].as_str().unwrap())
        );
    }
}

/// The script runs outside the request's task, so the tenant has to be
/// entered again for the cache of the right tenant.
#[cfg(feature = "enterprise")]
#[tokio::test(flavor = "multi_thread")]
async fn a_tenants_text_stays_in_that_tenants_cache() {
    use crate::tenancy::{RoutedBackend, RoutedCache, TenantContext, TenantRegistry};
    use cognigraph_cache::QueryCache;

    let registry = Arc::new(TenantRegistry::new(
        Box::new(|_| Ok(Arc::new(NativeBackend::new()) as Arc<dyn GraphBackend>)),
        Some(caching()),
    ));
    let state = AppState::new_shared(Arc::new(RoutedBackend::new(registry.clone())))
        .with_cache(RoutedCache::new(registry.clone(), caching()))
        .with_embedder(Provider {
            calls: Arc::default(),
            answer: Some(vec![1.0, 0.0]),
        });
    let identity = state.embedder.as_ref().unwrap().query_identity();
    let acme = TenantContext::admitted("acme".into(), "first".into(), Some(&registry)).unwrap();
    let script = json!({ "script": "return #graph.embed('private')" });
    let (status, body) = acme.scope(post(&state, "/lua/execute", script)).await;
    assert_eq!(
        (status, &body["result"]),
        (StatusCode::OK, &json!(2)),
        "{body}"
    );

    for (tenant, kept) in [("acme", true), (cognigraph_auth::DEFAULT_TENANT, false)] {
        let cache = RoutedCache::new(registry.clone(), caching());
        let found = TenantContext::capture(tenant.into())
            .scope(async { cache.get_embedding("private", &identity).await.is_some() })
            .await;
        assert_eq!(found, kept, "{tenant}");
    }
    state.jobs.shutdown().await;
}
