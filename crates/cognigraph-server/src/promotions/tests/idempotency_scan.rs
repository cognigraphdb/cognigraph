//! The shared Idempotency-Key check scans only the tenant's own key range.

use super::*;

/// The shared Idempotency-Key check of every signed record reads only the
/// tenant's own key range of each collection, projected to the fields it
/// compares, and never loads a whole collection.
#[tokio::test]
async fn the_idempotency_check_reads_only_projected_tenant_ranges() {
    use crate::artifact_attestations::ARTIFACT_ATTESTATIONS_COLLECTION;
    use crate::governance::{
        GOVERNANCE_KEY_REVOCATIONS_COLLECTION, GOVERNANCE_KEYS_COLLECTION,
        POLICY_APPROVALS_COLLECTION, POLICY_REVISIONS_COLLECTION,
    };
    use crate::semantic_repairs::{
        SEMANTIC_REPAIR_REVIEWS_COLLECTION, SEMANTIC_REPAIR_REVISIONS_COLLECTION,
    };
    let faults = Arc::new(StoreFaults::default());
    let raw: Arc<dyn GraphBackend> = Arc::new(FailNextBatchBackend {
        inner: Arc::new(NativeBackend::new()),
        fail_next_batch: Arc::new(AtomicBool::new(false)),
        faults: faults.clone(),
    });
    let manager = AppState::new_shared(raw.clone()).promotions.clone();
    let collections = [
        GOVERNANCE_KEYS_COLLECTION,
        GOVERNANCE_KEY_REVOCATIONS_COLLECTION,
        POLICY_REVISIONS_COLLECTION,
        POLICY_APPROVALS_COLLECTION,
        SEMANTIC_REPAIR_REVISIONS_COLLECTION,
        SEMANTIC_REPAIR_REVIEWS_COLLECTION,
        ARTIFACT_ATTESTATIONS_COLLECTION,
    ];
    for collection in collections {
        raw.ensure_collection(collection, CollectionType::Document)
            .await
            .unwrap();
    }
    let row = |tenant: &str, incarnation: &str, segment: &str, hash: &str| {
        json!({
            "_key": scoped_key(tenant, incarnation, segment, "record"),
            "tenant": tenant,
            "tenant_incarnation": incarnation,
            "idempotency_key_hash": hash,
        })
    };
    let spent = format!("sha256:{}", "a".repeat(64));
    let foreign = format!("sha256:{}", "b".repeat(64));
    let retired = format!("sha256:{}", "c".repeat(64));
    let fresh = format!("sha256:{}", "d".repeat(64));
    raw.create_document(
        POLICY_APPROVALS_COLLECTION,
        row(TENANT, INCARNATION, "pa", &spent),
    )
    .await
    .unwrap();
    raw.create_document(
        GOVERNANCE_KEYS_COLLECTION,
        row("other-tenant", INCARNATION, "gk", &foreign),
    )
    .await
    .unwrap();
    raw.create_document(
        ARTIFACT_ATTESTATIONS_COLLECTION,
        row(TENANT, "retired-incarnation", "aa", &retired),
    )
    .await
    .unwrap();
    // More rows than one scan page (256), the spent hash on the last one.
    let deep = format!("sha256:{}", "e".repeat(64));
    for n in 0..300 {
        let hash = if n == 299 {
            deep.clone()
        } else {
            format!("sha256:{n:064}")
        };
        let mut record = row(TENANT, INCARNATION, "gk", &hash);
        record["_key"] = json!(scoped_key(TENANT, INCARNATION, "gk", &format!("{n:04}")));
        raw.create_document(GOVERNANCE_KEYS_COLLECTION, record)
            .await
            .unwrap();
    }
    assert!(matches!(
        manager
            .ensure_authority_idempotency_available_locked(TENANT, INCARNATION, &deep)
            .await,
        Err(CogniGraphError::DocumentConflict(_))
    ));

    let refused = manager
        .ensure_authority_idempotency_available_locked(TENANT, INCARNATION, &spent)
        .await;
    assert!(
        matches!(&refused, Err(CogniGraphError::DocumentConflict(message))
            if message.contains("Idempotency-Key was already used")),
        "{refused:?}"
    );
    for hash in [&foreign, &retired, &fresh] {
        manager
            .ensure_authority_idempotency_available_locked(TENANT, INCARNATION, hash)
            .await
            .unwrap_or_else(|error| panic!("{hash} belongs to no record of this tenant: {error}"));
    }
    for collection in collections {
        assert_eq!(faults.full_lists(collection), 0, "{collection}");
    }
}
