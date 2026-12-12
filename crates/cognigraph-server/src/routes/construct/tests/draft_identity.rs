//! A space type is addressed by its key and executed under its embedded
//! `id`; the two must agree on every path that can write evidence, or an
//! edited draft could direct ingestion into another space.

use super::*;

/// Every row ingestion can write, in key order, as one comparable value.
async fn evidence_snapshot(state: &AppState) -> Value {
    let mut snapshot = serde_json::Map::new();
    for collection in ["chunks", "mentions", "facts", "fact_semantics"] {
        let mut rows = state
            .backend
            .list_documents(collection, None, None)
            .await
            .unwrap_or_default();
        rows.sort_by(|a, b| a["_key"].to_string().cmp(&b["_key"].to_string()));
        snapshot.insert(collection.into(), Value::Array(rows));
    }
    Value::Object(snapshot)
}

/// `acme` holding chunk `c1` with one grounded fact.
async fn grounded_acme() -> AppState {
    let state = seeded_state().await;
    let Json(response) = ingest(
        State(state.clone()),
        Json(IngestRequest {
            space_type: "acme".into(),
            chunks: chunks("Everyone knows DataCloud runs on Nimbus these days."),
        }),
    )
    .await
    .unwrap();
    assert_eq!(response["facts_grounded"], 1);
    state
}

fn space_named(key: &str, id: &str) -> Value {
    json!({
        "_key": key,
        "id": id,
        "entities": [
            {"name": "Nimbus", "type": "vendor", "aliases": []},
            {"name": "DataCloud", "type": "platform", "aliases": []}
        ],
        "relation_rules": [
            {"source": "Nimbus", "relation": "SUPPLIES", "target": "DataCloud",
             "when_any": ["datacloud runs on nimbus"]}
        ]
    })
}

#[tokio::test]
async fn accept_refuses_a_draft_whose_id_names_another_space() {
    let state = grounded_acme().await;
    let mut draft = space_named("alpha", "acme");
    draft["status"] = json!("draft");
    state
        .backend
        .create_document(SPACE_TYPE_DRAFTS, draft)
        .await
        .unwrap();

    let refused = draft_accept(
        State(state.clone()),
        axum::extract::Path("alpha".to_string()),
        None,
    )
    .await;

    let error = refused.expect_err("a mismatched draft is refused").0;
    assert!(error.to_string().contains("acme"), "{error}");
    assert!(
        state
            .backend
            .get_document(SPACE_TYPES, "alpha")
            .await
            .unwrap()
            .is_none()
    );
    let stored = state
        .backend
        .get_document(SPACE_TYPE_DRAFTS, "alpha")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored["status"], "draft");
}

#[tokio::test]
async fn accept_keeps_a_draft_whose_id_matches_its_key() {
    let state = grounded_acme().await;
    let mut draft = space_named("alpha", "alpha");
    draft["status"] = json!("draft");
    state
        .backend
        .create_document(SPACE_TYPE_DRAFTS, draft)
        .await
        .unwrap();
    let before = evidence_snapshot(&state).await;

    let Json(accepted) = draft_accept(
        State(state.clone()),
        axum::extract::Path("alpha".to_string()),
        None,
    )
    .await
    .unwrap();
    assert_eq!(accepted["space_type"], "alpha");
    let Json(grounded) = ingest(
        State(state.clone()),
        Json(IngestRequest {
            space_type: "alpha".into(),
            chunks: chunks("DataCloud runs on Nimbus for the alpha space."),
        }),
    )
    .await
    .unwrap();
    assert_eq!(grounded["facts_grounded"], 1);

    let after = evidence_snapshot(&state).await;
    let acme_rows = |snapshot: &Value| {
        ["chunks", "mentions", "facts"]
            .iter()
            .flat_map(|collection| snapshot[collection].as_array().cloned().unwrap_or_default())
            .filter(|row| row["space_id"] == "acme")
            .collect::<Vec<_>>()
    };
    assert_eq!(acme_rows(&before), acme_rows(&after));
}

#[tokio::test]
async fn synchronous_ingest_refuses_a_stored_space_whose_id_differs_from_its_key() {
    let state = grounded_acme().await;
    // A record accepted before acceptance checked the identity.
    state
        .managed_backend
        .create_document(SPACE_TYPES, space_named("alpha", "acme"))
        .await
        .unwrap();
    let before = evidence_snapshot(&state).await;

    let refused = ingest(
        State(state.clone()),
        Json(IngestRequest {
            space_type: "alpha".into(),
            chunks: chunks("Nothing about suppliers any more."),
        }),
    )
    .await;

    let error = refused.expect_err("a mismatched space is refused").0;
    assert!(error.to_string().contains("alpha"), "{error}");
    assert_eq!(before, evidence_snapshot(&state).await);
}
