//! How a vector hit becomes a search result. A `document_id` field is a
//! chunk→source pointer only when it names an existing document in another
//! collection; any other value is an ordinary application field, and the hit
//! is returned as itself under its own `_id`.
use super::graph_augmented::GraphAugmentedRequest;
use super::hybrid::HybridSearchRequest;
use super::semantic::SemanticSearchRequest;
use super::*;
use axum::Json;
use axum::extract::State;
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

struct FixedEmbedder;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for FixedEmbedder {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(vec![vec![1.0, 0.0]; texts.len()])
    }
}

/// Inline-embedded notes whose `document_id` is application data, a chunk
/// collection that points at its sources, and one chunk whose source is gone.
async fn state() -> AppState {
    let backend = NativeBackend::new();
    for (key, document_id, text, embedding) in [
        ("plain", "source:123", "plain needle", [1.0, 0.0]),
        ("shaped", "other/key", "shaped needle", [0.99, 0.141]),
        ("same", "notes/plain", "same needle", [0.98, 0.199]),
    ] {
        backend
            .create_document(
                "notes",
                json!({"_key": key, "document_id": document_id, "text": text, "embedding": embedding}),
            )
            .await
            .unwrap();
    }
    backend
        .create_document("docs", json!({"_key": "src", "text": "the source"}))
        .await
        .unwrap();
    for (key, pointer, embedding) in [
        ("c1", "docs/src", [1.0, 0.0]),
        ("c2", "docs/gone", [0.99, 0.141]),
    ] {
        backend
            .create_document(
                "chunks",
                json!({"_key": key, "document_id": pointer, "embedding": embedding}),
            )
            .await
            .unwrap();
    }
    backend
        .upsert_edge(
            "document_relations",
            "notes/plain",
            "docs/src",
            "CITES",
            json!({}),
        )
        .await
        .unwrap();
    AppState::new(backend).with_embedder(FixedEmbedder)
}

fn semantic(collection: &str) -> SemanticSearchRequest {
    serde_json::from_value(json!({"query": "needle", "collection": collection, "threshold": 0.5}))
        .unwrap()
}

/// `(document_id, document._id)` per row, in response order.
fn identities(response: &Value) -> Vec<(String, String)> {
    response["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["document_id"].as_str().unwrap_or("<none>").to_string(),
                row["document"]["_id"]
                    .as_str()
                    .unwrap_or("<null>")
                    .to_string(),
            )
        })
        .collect()
}

fn own(ids: &[&str]) -> Vec<(String, String)> {
    ids.iter()
        .map(|id| (id.to_string(), id.to_string()))
        .collect()
}

#[tokio::test]
async fn semantic_returns_inline_documents_under_their_own_id_whatever_document_id_holds() {
    let response = semantic_search(State(state().await), Json(semantic("notes")))
        .await
        .unwrap()
        .0;
    assert_eq!(
        identities(&response),
        own(&["notes/plain", "notes/shaped", "notes/same"]),
        "{response}"
    );
    assert_eq!(response["results"][0]["document"]["text"], "plain needle");
    assert_eq!(
        response["results"][0]["document"]["document_id"],
        "source:123"
    );
}

#[tokio::test]
async fn semantic_still_resolves_a_chunk_to_its_source_and_returns_an_orphan_chunk_as_itself() {
    let response = semantic_search(State(state().await), Json(semantic("chunks")))
        .await
        .unwrap()
        .0;
    assert_eq!(
        identities(&response),
        vec![
            ("docs/src".to_string(), "docs/src".to_string()),
            ("chunks/c2".to_string(), "chunks/c2".to_string()),
        ],
        "{response}"
    );
    assert_eq!(response["results"][0]["document"]["text"], "the source");
}

#[tokio::test]
async fn hybrid_fuses_both_legs_of_an_inline_document_into_one_row() {
    let request: HybridSearchRequest = serde_json::from_value(json!({
        "query": "needle",
        "documents_collection": "notes",
        "embeddings_collection": "notes",
        "search_fields": ["text"],
        "threshold": 0.5,
    }))
    .unwrap();
    let response = hybrid_search(State(state().await), Json(request))
        .await
        .unwrap()
        .0;
    let mut rows = identities(&response);
    rows.sort();
    assert_eq!(
        rows,
        own(&["notes/plain", "notes/same", "notes/shaped"]),
        "{response}"
    );
}

#[tokio::test]
async fn hybrid_still_lands_a_chunk_match_on_its_source_document() {
    let request: HybridSearchRequest = serde_json::from_value(json!({
        "query": "source",
        "documents_collection": "docs",
        "embeddings_collection": "chunks",
        "search_fields": ["text"],
        "threshold": 0.5,
    }))
    .unwrap();
    let response = hybrid_search(State(state().await), Json(request))
        .await
        .unwrap()
        .0;
    let rows = identities(&response);
    assert_eq!(
        rows[0],
        ("docs/src".into(), "docs/src".into()),
        "{response}"
    );
    assert_eq!(
        rows.iter().filter(|(id, _)| id == "docs/src").count(),
        1,
        "{response}"
    );
}

#[tokio::test]
async fn graph_augmented_seeds_an_inline_document_by_its_own_id_and_traverses_from_it() {
    let request: GraphAugmentedRequest = serde_json::from_value(json!({
        "query": "needle",
        "collection": "notes",
        "threshold": 0.5,
        "seed_limit": 1,
    }))
    .unwrap();
    let response = graph_augmented_search(State(state().await), Json(request))
        .await
        .unwrap()
        .0;
    let rows = response["results"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{response}");
    assert_eq!(rows[0]["document_id"], "notes/plain");
    assert_eq!(rows[0]["source"], "semantic");
    assert_eq!(rows[0]["document"]["text"], "plain needle");
    assert_eq!(rows[1]["document_id"], "docs/src");
    assert_eq!(rows[1]["source"], "graph");
}

/// The owned and borrowed resolutions answer alike for every kind of hit,
/// and a hit without an `_id` resolves to nothing, so it is never a row.
#[tokio::test]
async fn owned_and_borrowed_resolution_agree_and_a_hit_without_an_id_is_dropped() {
    let backend = NativeBackend::new();
    backend
        .create_document("docs", json!({"_key": "src", "text": "the source"}))
        .await
        .unwrap();
    let source = backend.get_document("docs", "src").await.unwrap();
    for (hit, expected) in [
        (
            json!({"_id": "chunks/c1", "document_id": "docs/src"}),
            (Some("docs/src".to_string()), source.clone()),
        ),
        (
            json!({"_id": "chunks/c2", "document_id": "docs/gone"}),
            (
                Some("chunks/c2".to_string()),
                Some(json!({"_id": "chunks/c2", "document_id": "docs/gone"})),
            ),
        ),
        (
            json!({"_id": "docs/x", "document_id": "docs/src"}),
            (
                Some("docs/x".to_string()),
                Some(json!({"_id": "docs/x", "document_id": "docs/src"})),
            ),
        ),
        (
            json!({"_key": "no-id", "document_id": "source:1"}),
            (None, None),
        ),
        (
            json!({"_key": "no-id", "document_id": "docs/src"}),
            (Some("docs/src".to_string()), source.clone()),
        ),
    ] {
        assert_eq!(
            resolve_hit(&backend, &hit).await.unwrap(),
            expected,
            "{hit}"
        );
        assert_eq!(
            resolve_owned_hit(&backend, hit.clone()).await.unwrap(),
            expected,
            "{hit}"
        );
    }
}
