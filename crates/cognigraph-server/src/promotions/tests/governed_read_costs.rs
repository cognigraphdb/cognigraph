//! Governed reads that used to reload whole collections or one record per
//! item: a generation build reads stored generations only as projected
//! fields, the deployment head read checks its entities in one read, the
//! governance list pages by key, and evidence validation reads each job once.

use super::*;
use crate::governance::GOVERNANCE_KEYS_COLLECTION;
use crate::jobs::{JOB_ARCHIVE_COLLECTION, JOB_BODIES_COLLECTION, JOBS_COLLECTION};
use crate::materialized_repairs::{
    SEMANTIC_REPAIR_GENERATIONS_COLLECTION, SemanticRepairGenerationRecord,
};

/// Building generation B over a stored generation A reads no stored
/// generation in full: the only generation key read is B's own, probed for
/// its natural identity and by the immutable insert before it exists.
pub(super) fn assert_build_reads_no_stored_generation(
    faults: &StoreFaults,
    stored: &SemanticRepairGenerationRecord,
    built: &SemanticRepairGenerationRecord,
) {
    let reads = faults.document_reads(SEMANTIC_REPAIR_GENERATIONS_COLLECTION);
    assert!(
        !reads.contains_key(&stored.key),
        "the stored generation was read in full: {reads:?}"
    );
    assert!(
        reads.keys().all(|key| key == &built.key),
        "only the new generation's own key: {reads:?}"
    );
}

/// The deployment head read checks the deployed generation's entities
/// without one `get_document` per entity.
pub(super) fn assert_no_read_per_entity(
    faults: &StoreFaults,
    deployed: &SemanticRepairGenerationRecord,
) {
    assert!(!deployed.projection.entities.is_empty());
    let reads = faults.document_reads("entities");
    assert!(reads.is_empty(), "entities read one by one: {reads:?}");
}

/// A store whose reads are counted, with the expected fact of the fixture's
/// evaluation.
async fn counted(label: &str) -> (AppState, Arc<StoreFaults>) {
    let faults = Arc::new(StoreFaults::default());
    let raw: Arc<dyn GraphBackend> = Arc::new(FailNextBatchBackend {
        inner: Arc::new(NativeBackend::new()),
        fail_next_batch: Arc::new(AtomicBool::new(false)),
        faults: faults.clone(),
    });
    raw.ensure_collection("facts", CollectionType::Edge)
        .await
        .unwrap();
    raw.create_edge(
        "facts",
        json!({
            "_key": format!("{label}-fact"),
            "_from": "entities/meridian",
            "_to": "entities/compound-x",
            "relation_type": "SUPPLIES",
            "space_id": SPACE,
            "evidence_chunk_id": format!("{label}-chunk-1"),
        }),
    )
    .await
    .unwrap();
    (AppState::new_shared(raw), faults)
}

/// Two evidence bundles compared against the same baseline jobs: one
/// validation reads each job once, not once per run that names it.
#[test]
fn evidence_validation_reads_each_job_once() {
    lifecycle(|| async {
        let (state, faults) = counted("shared-baseline").await;
        let baseline = promotion_context("baseline-0", &eval_spec());
        let candidate = promotion_context("candidate-a", &eval_spec());
        let baseline_original = submit_evaluation(&state, "shared-b1", baseline.clone()).await;
        let baseline_replay = submit_evaluation(&state, "shared-b2", baseline).await;
        for bundle in ["first", "second"] {
            let request = RegisterEvidenceRequest {
                baseline_original_job_id: baseline_original.clone(),
                baseline_replay_job_id: baseline_replay.clone(),
                candidate_original_job_id: submit_evaluation(
                    &state,
                    &format!("shared-{bundle}-c1"),
                    candidate.clone(),
                )
                .await,
                candidate_replay_job_id: submit_evaluation(
                    &state,
                    &format!("shared-{bundle}-c2"),
                    candidate.clone(),
                )
                .await,
                expected_head_decision_id: None,
            };
            state
                .promotions
                .register_evidence(
                    TENANT,
                    INCARNATION,
                    admin(),
                    &format!("shared-{bundle}-evidence"),
                    request,
                )
                .await
                .unwrap();
        }
        faults.reset_document_reads();
        let status = state
            .promotions
            .operator_status(TENANT, INCARNATION)
            .await
            .unwrap();
        assert_eq!(status["evidence_bundles"], json!(2), "{status}");
        for collection in [
            JOBS_COLLECTION,
            JOB_ARCHIVE_COLLECTION,
            JOB_BODIES_COLLECTION,
        ] {
            let reads = faults.document_reads(collection);
            assert!(
                reads.values().all(|count| *count == 1),
                "{collection}: {reads:?}"
            );
            if collection == JOBS_COLLECTION {
                assert_eq!(reads.len(), 6, "six distinct jobs: {reads:?}");
            }
        }
    });
}

/// The governance list pages by key over the tenant's own range: no
/// whole-collection read, the same records in key order, and cursors that
/// chain across pages.
#[tokio::test]
async fn the_governance_list_pages_by_key() {
    let (state, faults) = counted("governance-list").await;
    let manager = state.promotions.clone();
    manager.ensure_governance_repository(TENANT).await.unwrap();
    let raw = manager.backend.clone();
    let row = |tenant: &str, incarnation: &str, kind: &str, id: &str| {
        json!({
            "_key": scoped_key(tenant, incarnation, kind, id),
            "tenant": tenant,
            "tenant_incarnation": incarnation,
        })
    };
    // Written out of order. Keys start with a digest of tenant and
    // incarnation, so the rows next to the range are the same scope's other
    // kinds ("gj" sorts just before "gk", "gl" just after); other tenants and
    // incarnations sort anywhere.
    for n in (0..250).rev() {
        raw.create_document(
            GOVERNANCE_KEYS_COLLECTION,
            row(TENANT, INCARNATION, "gk", &format!("{n:04}")),
        )
        .await
        .unwrap();
    }
    for (tenant, incarnation, kind) in [
        (TENANT, INCARNATION, "gj"),
        (TENANT, INCARNATION, "gl"),
        ("a-tenant", INCARNATION, "gk"),
        (TENANT, "zz-incarnation", "gk"),
    ] {
        raw.create_document(
            GOVERNANCE_KEYS_COLLECTION,
            row(tenant, incarnation, kind, "0001"),
        )
        .await
        .unwrap();
    }
    let mut seen = Vec::new();
    let mut cursor = None;
    loop {
        let page = manager
            .list_governance_records::<Value>(
                GOVERNANCE_KEYS_COLLECTION,
                TENANT,
                INCARNATION,
                "gk",
                100,
                cursor.as_deref(),
            )
            .await
            .unwrap();
        assert!(page.records.len() <= 100);
        seen.extend(
            page.records
                .iter()
                .map(|record| record["_key"].as_str().unwrap().to_string()),
        );
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    let expected = (0..250)
        .map(|n| scoped_key(TENANT, INCARNATION, "gk", &format!("{n:04}")))
        .collect::<Vec<_>>();
    assert_eq!(seen, expected);
    assert_eq!(faults.full_lists(GOVERNANCE_KEYS_COLLECTION), 0);
}

/// The generation summaries stop at the tenant quota and name a stored row
/// whose summary fields do not parse; capacity counts them with the
/// candidate.
#[tokio::test]
async fn generation_summaries_keep_the_quota_and_name_an_unreadable_row() {
    use crate::materialized_repairs::{
        GenerationSummary, MAX_M26_GENERATION_BYTES_PER_TENANT, MAX_M26_GENERATIONS_PER_TENANT,
    };
    let (state, _) = counted("summaries").await;
    let manager = state.promotions.clone();
    let raw = manager.backend.clone();
    raw.ensure_collection(
        SEMANTIC_REPAIR_GENERATIONS_COLLECTION,
        CollectionType::Document,
    )
    .await
    .unwrap();
    let row = |tenant: &str, n: usize| {
        json!({
            "_key": scoped_key(tenant, INCARNATION, "m26g", &format!("{n:04}")),
            "target": {"space_type": format!("space-{}", n % 8), "channel": "stable"},
            "idempotency_key_hash": format!("sha256:{n:064}"),
            "canonical_record_bytes": 10,
        })
    };
    for n in 0..MAX_M26_GENERATIONS_PER_TENANT {
        raw.create_document(SEMANTIC_REPAIR_GENERATIONS_COLLECTION, row(TENANT, n))
            .await
            .unwrap();
    }
    let summaries = manager
        .generation_summaries_locked(TENANT, INCARNATION)
        .await
        .unwrap();
    assert_eq!(summaries.len(), MAX_M26_GENERATIONS_PER_TENANT);
    assert_eq!(summaries[3].canonical_record_bytes, 10);

    // Capacity counts the stored generations with the candidate.
    let candidate = |n: usize, bytes: u64| GenerationSummary {
        key: "candidate".into(),
        space_type: "space-0".into(),
        idempotency_key_hash: format!("sha256:{n:064}"),
        canonical_record_bytes: bytes,
    };
    let fits = |stored: &[GenerationSummary], candidate: &GenerationSummary| {
        manager.ensure_generation_capacity_locked(stored, candidate)
    };
    fits(&summaries[..63], &candidate(999, 10)).unwrap();
    let full = fits(&summaries, &candidate(999, 10)).unwrap_err();
    assert!(
        full.to_string().contains("tenant generation limit"),
        "{full}"
    );
    let space = (0..16)
        .map(|n| GenerationSummary {
            key: format!("space-0-{n}"),
            space_type: "space-0".into(),
            idempotency_key_hash: format!("sha256:{:064}", 5000 + n),
            canonical_record_bytes: 10,
        })
        .collect::<Vec<_>>();
    let crowded = fits(&space, &candidate(999, 10)).unwrap_err();
    assert!(
        crowded.to_string().contains("space generation limit"),
        "{crowded}"
    );
    let repeated = fits(&summaries[..10], &candidate(3, 10)).unwrap_err();
    assert!(repeated.to_string().contains("duplicate"), "{repeated}");
    let heavy = fits(
        &summaries[..10],
        &candidate(999, (MAX_M26_GENERATION_BYTES_PER_TENANT - 50) as u64),
    )
    .unwrap_err();
    assert!(heavy.to_string().contains("bytes exceed"), "{heavy}");
    raw.create_document(
        SEMANTIC_REPAIR_GENERATIONS_COLLECTION,
        row(TENANT, MAX_M26_GENERATIONS_PER_TENANT),
    )
    .await
    .unwrap();
    let over = manager
        .generation_summaries_locked(TENANT, INCARNATION)
        .await
        .unwrap_err();
    assert!(over.to_string().contains("quota"), "{over}");

    let mut unreadable = row("other-tenant", 0);
    unreadable["canonical_record_bytes"] = json!("ten");
    raw.create_document(SEMANTIC_REPAIR_GENERATIONS_COLLECTION, unreadable.clone())
        .await
        .unwrap();
    let error = manager
        .generation_summaries_locked("other-tenant", INCARNATION)
        .await
        .unwrap_err();
    let message = error.to_string();
    assert!(
        matches!(error, CogniGraphError::UnreadableRecord(_))
            && message.contains(unreadable["_key"].as_str().unwrap()),
        "{message}"
    );
}
