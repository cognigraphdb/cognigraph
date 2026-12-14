//! Accepted `relation_rank_hint` neurons reweight graph facts only when the
//! trace comes from the `facts` edge collection, where construct-built facts
//! live. On any other collection they weigh nothing and Enterprise says so
//! with the `inert_rank_hints` warning: the facts a response ranks first and
//! its warnings always agree. Community never applies hints and never warns.

use cognigraph_core::GraphBackend;
use serde_json::{Value, json};

use super::tests::{FixedEmbedder, seeded_backend};
use super::*;

/// The seeded store (SUPPLIES and MENTIONS from the seed in
/// `document_relations`) with the same two edges in `facts`.
async fn state() -> AppState {
    let backend = seeded_backend().await;
    for (from, to, relation, chunk) in [
        ("entities/a", "entities/b", "SUPPLIES", "c1"),
        ("entities/a", "entities/c", "MENTIONS", "c2"),
    ] {
        backend
            .upsert_edge(
                "facts",
                from,
                to,
                relation,
                json!({"evidence_chunk_id": chunk}),
            )
            .await
            .unwrap();
    }
    AppState::new(backend).with_embedder(FixedEmbedder)
}

/// One fact per response, so the hint decides which fact is the evidence.
async fn search(state: &AppState, edge_collection: &str) -> Value {
    let wire = json!({
        "query": "who supplies what",
        "collection": "embeddings",
        "edge_collection": edge_collection,
        "threshold": 0.0,
        "graph_facts_limit": 1,
    });
    graph_augmented_search(
        State(state.clone()),
        Json(serde_json::from_value(wire).unwrap()),
    )
    .await
    .unwrap_or_else(|_| panic!("graph-augmented search over {edge_collection} failed"))
    .0
}

/// The one fact's relation and the inert warning's hint count, if any.
fn outcome(response: &Value) -> (String, Option<u64>) {
    let facts = response["graph_facts"].as_array().unwrap();
    assert_eq!(facts.len(), 1, "{response}");
    let inert = response["warnings"].as_array().and_then(|warnings| {
        warnings
            .iter()
            .find(|warning| warning["code"] == "inert_rank_hints")
            .map(|warning| warning["accepted_rank_hints"].as_u64().unwrap())
    });
    (facts[0]["relation"].as_str().unwrap().to_string(), inert)
}

#[tokio::test]
async fn rank_hints_reweight_only_facts_and_the_warning_agrees() {
    for edge_collection in ["document_relations", "facts"] {
        let state = state().await;
        let expect = |label: &str, response: &Value, relation: &str, inert: Option<u64>| {
            assert_eq!(
                outcome(response),
                (relation.to_string(), inert),
                "{edge_collection}, {label}: {response}"
            );
        };

        // The base ranking: the configured relation beats MENTIONS.
        expect(
            "no hint",
            &search(&state, edge_collection).await,
            "SUPPLIES",
            None,
        );

        // A proposed hint is inert everywhere and is not counted.
        state
            .managed_backend
            .create_document(
                "neurons",
                json!({
                    "_key": "boost-mentions", "id": "boost-mentions",
                    "type": "relation_rank_hint", "status": "proposed",
                    "confidence": 0.9, "evidence": ["trace review"],
                    "relation": "MENTIONS", "boost": 200.0,
                }),
            )
            .await
            .unwrap();
        expect(
            "proposed hint",
            &search(&state, edge_collection).await,
            "SUPPLIES",
            None,
        );

        // The fixture models a completed governed acceptance through the
        // internal handle; the public backend refuses this direct update.
        state
            .managed_backend
            .update_document("neurons", "boost-mentions", json!({"status": "accepted"}))
            .await
            .unwrap();
        let accepted = search(&state, edge_collection).await;
        match edge_collection {
            "facts" if cfg!(feature = "enterprise") => {
                expect("accepted hint", &accepted, "MENTIONS", None)
            }
            _ if cfg!(feature = "enterprise") => {
                expect("accepted hint", &accepted, "SUPPLIES", Some(1))
            }
            _ => expect("accepted hint", &accepted, "SUPPLIES", None),
        }
    }
}
