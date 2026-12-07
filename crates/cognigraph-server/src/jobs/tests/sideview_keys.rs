//! Side-view submission freezes the source keys without reading documents.

use super::sideviews::StubCompletion;
use super::*;
use crate::test_counting::CountingBackend;
use cognigraph_core::BatchOp;

struct UnitVectors;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for UnitVectors {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(texts.iter().map(|_| vec![1.0]).collect())
    }
}

/// A source collection of `count` documents of about 2.5 KiB each.
async fn source(count: usize) -> (Arc<CountingBackend>, AppState) {
    let raw = Arc::new(CountingBackend::default());
    seed_raw(&*raw).await;
    let text = "Meridian supplies Compound X. ".repeat(60);
    let embedding: Vec<f64> = (0..64).map(|n| n as f64 / 64.0).collect();
    raw.inner
        .ensure_collection("notes", CollectionType::Document)
        .await
        .unwrap();
    let ops = (0..count)
        .map(|n| BatchOp::Insert {
            collection: "notes".into(),
            doc: json!({"_key": format!("n{n:05}"), "text": text, "embedding": embedding}),
        })
        .collect();
    raw.inner.execute_batch(ops).await.unwrap();
    let state = AppState::new_shared(raw.clone())
        .with_sideviews_completion(Arc::new(StubCompletion))
        .with_embedder(UnitVectors);
    raw.reset();
    (raw, state)
}

#[tokio::test]
async fn an_over_cap_source_is_refused_after_reading_keys_only() {
    let (raw, state) = source(MAX_SIDEVIEW_DOCS + 5).await;
    let error = prepare_payload(
        &state,
        JobKind::SideviewsGenerate,
        &json!({"collection": "notes"}),
        8,
    )
    .await
    .expect_err("more than the cap must be refused");
    assert!(
        matches!(&error, CogniGraphError::ValidationError(message) if message.contains("at most")),
        "unexpected error: {error}"
    );
    let reads = raw.reads("notes");
    assert!(
        reads.documents <= MAX_SIDEVIEW_DOCS + 1,
        "read {} rows",
        reads.documents
    );
    assert!(
        reads.bytes < 64 * (MAX_SIDEVIEW_DOCS + 1),
        "read {} bytes: keys only, not documents",
        reads.bytes
    );
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_source_within_the_cap_freezes_every_key_from_keys_only() {
    let (raw, state) = source(3).await;
    let payload = prepare_payload(
        &state,
        JobKind::SideviewsGenerate,
        &json!({"collection": "notes"}),
        8,
    )
    .await
    .unwrap();
    let JobPayload::SideviewsGenerate { keys, .. } = payload else {
        panic!("wrong payload");
    };
    assert_eq!(keys, ["n00000", "n00001", "n00002"]);
    assert!(raw.reads("notes").bytes < 3 * 64);
    state.jobs.shutdown().await;
}
