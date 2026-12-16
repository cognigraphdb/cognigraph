//! A stored promotion record that does not parse is unreadable (503) and
//! names its collection and key on every read path that meets it, and the
//! tenant's mutation latch is still set where it was before.

use super::read_cost::{register, seeded};
use super::*;
use crate::jobs::JOB_BODIES_COLLECTION;

/// A well-formed record id, so the read reaches the store.
const PLANTED: &str = "ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01ab01";

/// A row in the tenant's scope that is not a record of its collection.
async fn plant(state: &AppState, collection: &str, kind: &str, id: &str) -> String {
    let key = scoped_key(TENANT, INCARNATION, kind, id);
    state.promotions.ensure_repository(TENANT).await.unwrap();
    state
        .promotions
        .backend
        .create_document(
            collection,
            json!({
                "_key": key,
                "tenant": TENANT,
                "tenant_incarnation": INCARNATION,
                "target": {"space_type": SPACE, "channel": "stable"},
                "garbage": true,
            }),
        )
        .await
        .unwrap();
    key
}

/// The error is `UnreadableRecord`, answers 503 and names collection and key.
fn assert_unreadable(error: CogniGraphError, collection: &str, key: &str) {
    let message = error.to_string();
    assert!(
        matches!(error, CogniGraphError::UnreadableRecord(_)),
        "{message}"
    );
    assert!(
        message.contains(&format!("`{collection}/{key}`")),
        "{message}"
    );
    let response = axum::response::IntoResponse::into_response(crate::error::AppError(error));
    assert_eq!(
        response.status(),
        axum::http::StatusCode::SERVICE_UNAVAILABLE
    );
}

#[test]
fn a_stored_revision_without_a_candidate_is_named_before_accounting() {
    lifecycle(|| async {
        let collection = crate::semantic_repairs::SEMANTIC_REPAIR_REVISIONS_COLLECTION;
        for candidate in [None, Some(json!({}))] {
            let state = AppState::new(NativeBackend::new());
            let manager = &state.promotions;
            manager
                .ensure_semantic_repair_repository(TENANT)
                .await
                .unwrap();
            let key = scoped_key(TENANT, INCARNATION, "srr", PLANTED);
            let mut item = json!({"_key":key,"schema_version":1});
            if let Some(candidate) = candidate {
                item["candidate"] = candidate;
            }
            manager
                .backend
                .create_document(collection, item)
                .await
                .unwrap();
            let error = manager
                .recover_tenant(TENANT, INCARNATION)
                .await
                .unwrap_err();
            assert_unreadable(error, collection, &key);
            let error = manager
                .list_semantic_repair_revisions(TENANT, INCARNATION, 1, None)
                .await
                .unwrap_err();
            assert_unreadable(error, collection, &key);
            let error = manager
                .import_snapshot(TENANT, INCARNATION, json!({"collections":{}}))
                .await
                .unwrap_err();
            assert_unreadable(error, collection, &key);
            state.jobs.shutdown().await;
        }
    });
}

fn latched(state: &AppState) -> bool {
    state.promotions.ensure_mutations_healthy(TENANT).is_err()
}

#[test]
fn status_names_an_unparseable_decision() {
    lifecycle(|| async {
        let state = seeded("unreadable-status").await;
        let key = plant(&state, DECISIONS_COLLECTION, "d", PLANTED).await;
        let error = state
            .promotions
            .operator_status(TENANT, INCARNATION)
            .await
            .unwrap_err();
        assert_unreadable(error, DECISIONS_COLLECTION, &key);
        assert!(latched(&state));
    });
}

#[test]
fn status_names_an_unparseable_head() {
    lifecycle(|| async {
        let state = seeded("unreadable-head").await;
        let key = plant(&state, HEADS_COLLECTION, "h", PLANTED).await;
        let error = state
            .promotions
            .operator_status(TENANT, INCARNATION)
            .await
            .unwrap_err();
        assert_unreadable(error, HEADS_COLLECTION, &key);
        assert!(latched(&state));
    });
}

#[test]
fn recovery_names_an_unparseable_evidence_bundle() {
    lifecycle(|| async {
        let state = seeded("unreadable-recover").await;
        let key = plant(&state, EVIDENCE_COLLECTION, "e", PLANTED).await;
        let error = state
            .promotions
            .recover_tenant(TENANT, INCARNATION)
            .await
            .unwrap_err();
        assert_unreadable(error, EVIDENCE_COLLECTION, &key);
        assert!(latched(&state));
    });
}

#[test]
fn import_validation_names_an_unparseable_stored_decision() {
    lifecycle(|| async {
        let state = seeded("unreadable-import").await;
        let key = plant(&state, DECISIONS_COLLECTION, "d", PLANTED).await;
        let error = state
            .promotions
            .preflight_snapshot_locked(TENANT, INCARNATION, &json!({"collections": {}}))
            .await
            .unwrap_err();
        assert_unreadable(error, DECISIONS_COLLECTION, &key);
        assert!(latched(&state));
    });
}

#[test]
fn registering_evidence_names_an_unparseable_bundle_of_its_target() {
    lifecycle(|| async {
        let state = seeded("unreadable-register").await;
        let key = plant(&state, EVIDENCE_COLLECTION, "e", PLANTED).await;
        let error = register(&state, "unreadable-register").await.unwrap_err();
        assert_unreadable(error, EVIDENCE_COLLECTION, &key);
        assert!(latched(&state));
    });
}

#[test]
fn promoting_names_an_unparseable_decision_of_its_target() {
    lifecycle(|| async {
        let state = seeded("unreadable-promote").await;
        let evidence = register(&state, "unreadable-promote").await.unwrap();
        let key = plant(&state, DECISIONS_COLLECTION, "d", PLANTED).await;
        let error = state
            .promotions
            .promote(
                TENANT,
                INCARNATION,
                &evidence.record.id,
                admin(),
                "unreadable-promote-promote",
                PromoteRequest {
                    expected_head_decision_id: None,
                    reason: "candidate A passed the frozen gates".into(),
                },
            )
            .await
            .unwrap_err();
        assert_unreadable(error, DECISIONS_COLLECTION, &key);
        assert!(latched(&state));
    });
}

#[test]
fn reading_one_record_names_it() {
    lifecycle(|| async {
        let state = seeded("unreadable-get").await;
        let key = plant(&state, DECISIONS_COLLECTION, "d", PLANTED).await;
        let error = state
            .promotions
            .get_decision(TENANT, INCARNATION, PLANTED)
            .await
            .unwrap_err();
        assert_unreadable(error, DECISIONS_COLLECTION, &key);
        assert!(latched(&state));
        let error = state
            .promotions
            .get_raw::<PromotionDecision>(DECISIONS_COLLECTION, &key)
            .await
            .unwrap_err();
        assert_unreadable(error, DECISIONS_COLLECTION, &key);
    });
}

#[test]
fn listing_names_an_unparseable_record() {
    lifecycle(|| async {
        let state = seeded("unreadable-list").await;
        let key = plant(&state, EVIDENCE_COLLECTION, "e", PLANTED).await;
        let error = state
            .promotions
            .list_evidence(TENANT, INCARNATION, 10, None)
            .await
            .unwrap_err();
        assert_unreadable(error, EVIDENCE_COLLECTION, &key);
        assert!(latched(&state));
    });
}

#[test]
fn listing_governance_keys_names_an_unparseable_record() {
    lifecycle(|| async {
        let state = seeded("unreadable-governance-list").await;
        let collection = crate::governance::GOVERNANCE_KEYS_COLLECTION;
        let key = plant(&state, collection, "gk", PLANTED).await;
        let error = state
            .promotions
            .list_governance_keys(TENANT, INCARNATION, 10, None)
            .await
            .unwrap_err();
        assert_unreadable(error, collection, &key);
        assert!(latched(&state));
    });
}

/// Evidence names its source jobs, and import validation reads the stored
/// ones. A damaged one is the store's problem, whatever the snapshot holds.
#[test]
fn import_validation_names_an_unparseable_stored_source_job() {
    lifecycle(|| async {
        for collection in [JOBS_COLLECTION, crate::jobs::JOB_BODIES_COLLECTION] {
            let state = seeded("unreadable-source").await;
            let evidence = register(&state, "unreadable-source").await.unwrap();
            let id = evidence.record.runs[0].source.job_id.clone();
            let backend = &state.promotions.backend;
            let mut document = backend
                .get_document(collection, &id)
                .await
                .unwrap()
                .unwrap();
            let field = if collection == JOBS_COLLECTION {
                "attempt"
            } else {
                "_execution"
            };
            document[field] = json!("Meridian pays 41 million");
            backend
                .replace_document(collection, &id, document)
                .await
                .unwrap();
            let error = state
                .promotions
                .preflight_snapshot_locked(TENANT, INCARNATION, &json!({"collections": {}}))
                .await
                .unwrap_err();
            assert!(!error.to_string().contains("Meridian"), "{error}");
            assert_unreadable(error, collection, &id);
        }
    });
}

/// A job that promotion evidence rests on is not repaired by an import: its
/// body has to be the one the evidence was registered from.
#[test]
fn an_import_does_not_replace_the_damaged_body_of_an_evidence_job() {
    lifecycle(|| async {
        let state = seeded("bound-body").await;
        let evidence = register(&state, "bound-body").await.unwrap().record;
        let id = evidence.runs[0].source.job_id.clone();
        let raw = state.promotions.backend.clone();
        let backup = raw.export_snapshot().await.unwrap();
        let stored = raw.get_document(JOB_BODIES_COLLECTION, &id).await;
        let mut damaged = stored.unwrap().unwrap();
        damaged["_execution"] = json!("garbage");
        for body in [Some(damaged), None] {
            raw.delete_document(JOB_BODIES_COLLECTION, &id)
                .await
                .unwrap();
            if let Some(body) = body {
                raw.create_document(JOB_BODIES_COLLECTION, body)
                    .await
                    .unwrap();
            }
            for names in [
                vec![JOBS_COLLECTION, JOB_BODIES_COLLECTION],
                vec![JOB_BODIES_COLLECTION],
            ] {
                let rows: serde_json::Map<String, Value> = names
                    .iter()
                    .map(|name| (name.to_string(), backup["collections"][name].clone()))
                    .collect();
                let before = raw.export_snapshot().await.unwrap();
                state
                    .promotions
                    .import_snapshot(TENANT, INCARNATION, json!({"collections": rows}))
                    .await
                    .unwrap_err();
                assert_eq!(raw.export_snapshot().await.unwrap(), before);
            }
        }
        state.jobs.shutdown().await;
    });
}
