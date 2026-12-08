//! Reads of signed governance records verify each stored payload once per
//! process: a record created here, or read here before, is not canonicalised
//! again, while a changed stored record is verified afresh and fails closed.
//! A restarted process verifies once on first read.

use cognigraph_governance::pass_counters;

use super::*;
use crate::artifact_attestations::ARTIFACT_ATTESTATIONS_COLLECTION;
use crate::promotions::EVIDENCE_COLLECTION;
use crate::semantic_repairs::SEMANTIC_REPAIR_REVISIONS_COLLECTION;

/// A second process on the same store, with the same trust root.
pub(super) fn restarted(raw: &Arc<dyn GraphBackend>, root: &SigningKeyMaterial) -> AppState {
    let state = AppState::new_shared(raw.clone());
    state
        .promotions
        .configure_governance_root(Some(&root.public_key))
        .unwrap();
    state
}

/// Canonical passes `read` makes on this thread, in the server's canonical
/// form and in the governance crate's (statements and their signatures).
pub(super) async fn passes<T, F: std::future::Future<Output = T>>(read: F) -> (T, u64) {
    let server = || crate::promotions::canonical::CANONICAL_PASSES.with(std::cell::Cell::get);
    pass_counters::reset();
    let before = server();
    let value = read.await;
    (value, pass_counters::canonical_passes() + server() - before)
}

/// Replace one stored document with `change` applied to its JSON.
async fn tamper(
    raw: &Arc<dyn GraphBackend>,
    collection: &str,
    key: &str,
    change: impl Fn(&mut Value),
) {
    let mut doc = raw.get_document(collection, key).await.unwrap().unwrap();
    change(&mut doc);
    raw.replace_document(collection, key, doc).await.unwrap();
}

#[test]
fn an_attestation_is_verified_once_per_process() {
    lifecycle(attestation_flow);
}

async fn attestation_flow() {
    let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
    let state = AppState::new_shared(raw.clone());
    let (binding, _promoter, root) = governed_policy_binding(&state).await;
    let attestor = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::ArtifactAttestor,
        Role::ArtifactAttestor,
        "verified-reads-attestor-principal",
        "verified-reads-attestor-user",
    )
    .await;
    let context = governed_context("verified-reads", &binding);
    let record = store_signed_artifact_attestation(
        &state,
        &attestor,
        ArtifactKind::Corpus,
        "verified-reads-corpus",
        ArtifactSubject::Corpus {
            revision: context.revisions.corpus.clone(),
            preprocessing_digest: context.effective_configuration.preprocessing_digest.clone(),
        },
    )
    .await;
    let manager = &state.promotions;
    let id = record.attestation_id.as_str();

    // Created here: neither a read nor a listing canonicalises it again.
    let (read, spent) = passes(manager.get_artifact_attestation(TENANT, INCARNATION, id)).await;
    assert_eq!(read.unwrap(), record);
    assert_eq!(spent, 0, "a read of an attestation created in this process");
    let (page, spent) =
        passes(manager.list_artifact_attestations(TENANT, INCARNATION, 10, None)).await;
    assert_eq!(page.unwrap().records.len(), 1);
    assert_eq!(
        spent, 0,
        "a listing of attestations verified in this process"
    );

    // Another process verifies on its first read and then reuses it.
    let other = restarted(&raw, &root);
    let (read, first) = passes(
        other
            .promotions
            .get_artifact_attestation(TENANT, INCARNATION, id),
    )
    .await;
    assert_eq!(read.unwrap(), record);
    assert!(first > 0, "the first read in a new process verifies");
    let (_, again) = passes(
        other
            .promotions
            .get_artifact_attestation(TENANT, INCARNATION, id),
    )
    .await;
    assert_eq!(again, 0);

    // Another trust root is another verification of the attestor's key.
    let stranger = SigningKeyMaterial::generate(KeyPurpose::TrustRoot).unwrap();
    other
        .promotions
        .configure_governance_root(Some(&stranger.public_key))
        .unwrap();
    assert!(
        other
            .promotions
            .get_artifact_attestation(TENANT, INCARNATION, id)
            .await
            .is_err(),
        "a key verified under one root is not trusted under another"
    );
    other
        .promotions
        .configure_governance_root(Some(&root.public_key))
        .unwrap();

    // A changed manifest entry fails closed on a read in both processes. A
    // listing shows only the summary, which the change leaves as verified.
    tamper(&raw, ARTIFACT_ATTESTATIONS_COLLECTION, &record.key, |doc| {
        doc["manifest"]["entries"][0]["blob_digest"] = json!(digest("tampered-entry"));
    })
    .await;
    for manager in [&state.promotions, &other.promotions] {
        assert!(
            manager
                .get_artifact_attestation(TENANT, INCARNATION, id)
                .await
                .is_err()
        );
    }
    let fresh = restarted(&raw, &root);
    assert!(
        fresh
            .promotions
            .list_artifact_attestations(TENANT, INCARNATION, 10, None)
            .await
            .is_err(),
        "a listing in a process that never verified it fails closed"
    );

    // A changed summary field fails the listing too.
    let fresh = restarted(&raw, &root);
    tamper(&raw, ARTIFACT_ATTESTATIONS_COLLECTION, &record.key, |doc| {
        doc["manifest"]["entries"][0]["blob_digest"] =
            json!(record.manifest.entries[0].blob_digest);
        doc["signed_at_ms"] = json!(record.signed_at_ms - 1);
    })
    .await;
    for manager in [&state.promotions, &other.promotions, &fresh.promotions] {
        assert!(
            manager
                .list_artifact_attestations(TENANT, INCARNATION, 10, None)
                .await
                .is_err()
        );
    }
}

#[test]
fn a_listing_rechecks_the_attestor_history() {
    lifecycle(attestor_history_flow);
}

async fn attestor_history_flow() {
    let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
    let state = AppState::new_shared(raw.clone());
    let (binding, _promoter, root) = governed_policy_binding(&state).await;
    let attestor = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::ArtifactAttestor,
        Role::ArtifactAttestor,
        "history-attestor-principal",
        "history-attestor-user",
    )
    .await;
    let context = governed_context("history", &binding);
    let record = store_signed_artifact_attestation(
        &state,
        &attestor,
        ArtifactKind::Corpus,
        "history-corpus",
        ArtifactSubject::Corpus {
            revision: context.revisions.corpus.clone(),
            preprocessing_digest: context.effective_configuration.preprocessing_digest.clone(),
        },
    )
    .await;
    let manager = &state.promotions;

    // Revoking the attestor afterwards leaves the attestation valid.
    tokio::time::sleep(Duration::from_millis(2)).await;
    let revoked_at = now_millis();
    let revocation_id = key_revocation_id(TENANT, INCARNATION, &attestor.record.registration_id);
    let statement = GovernanceStatement::new(
        KEY_REVOCATION_DOMAIN,
        TENANT,
        INCARNATION,
        KeyRevocationPayload {
            revocation_id: revocation_id.clone(),
            registration_id: attestor.record.registration_id.clone(),
            key_id: attestor.record.verification_key.key_id.clone(),
            public_key_digest: attestor.record.public_key_digest.clone(),
            reason: "rotate the history attestor".into(),
            signed_at_ms: revoked_at,
            effective_at_ms: revoked_at,
        },
    );
    manager
        .revoke_governance_key(
            TENANT,
            INCARNATION,
            GovernanceActor::from_user(governance_user(Role::Admin, "governance-admin")),
            "revoke-history-attestor",
            RevokeGovernanceKeyRequest {
                root_signature: root.sign(&statement).unwrap(),
                statement,
            },
        )
        .await
        .unwrap();
    let page = manager
        .list_artifact_attestations(TENANT, INCARNATION, 10, None)
        .await
        .unwrap();
    assert_eq!(page.records.len(), 1);

    // A revocation that predates the acceptance fails a listing that answers
    // from the verified summary.
    let revocation_key = scoped_key(TENANT, INCARNATION, "gkr", &revocation_id);
    tamper(
        &raw,
        crate::governance::GOVERNANCE_KEY_REVOCATIONS_COLLECTION,
        &revocation_key,
        |doc| {
            doc["recorded_at_ms"] = json!(record.accepted_at_ms);
            doc["effective_at_ms"] = json!(record.accepted_at_ms);
        },
    )
    .await;
    assert!(
        manager
            .list_artifact_attestations(TENANT, INCARNATION, 10, None)
            .await
            .is_err(),
        "a warm listing still checks the attestor's revocation"
    );
}

#[test]
fn a_repair_revision_is_verified_once_per_process() {
    lifecycle(revision_flow);
}

async fn revision_flow() {
    let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
    let state = AppState::new_shared(raw.clone());
    let (binding, _promoter, root) = governed_policy_binding(&state).await;
    let author = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::PolicyAuthor,
        Role::PolicyAuthor,
        "verified-reads-author-principal",
        "verified-reads-author-user",
    )
    .await;
    let target = PromotionTarget {
        space_type: SPACE.into(),
        channel: "stable".into(),
    };
    let (_, candidate) = governed_semantic_context("verified-reads-revision", &binding);
    let record =
        create_test_semantic_repair_revision(&state, &author, &target, None, candidate, "vr-rev")
            .await;
    let id = record.semantic_repair_revision_id.as_str();

    let (read, spent) = passes(state.promotions.get_semantic_repair_revision(
        TENANT,
        INCARNATION,
        id,
    ))
    .await;
    assert_eq!(read.unwrap(), record);
    assert_eq!(spent, 0, "a read of a revision created in this process");

    let other = restarted(&raw, &root);
    let (read, first) = passes(other.promotions.get_semantic_repair_revision(
        TENANT,
        INCARNATION,
        id,
    ))
    .await;
    assert_eq!(read.unwrap(), record);
    assert!(first > 0);
    let (_, again) = passes(
        other
            .promotions
            .get_semantic_repair_revision(TENANT, INCARNATION, id),
    )
    .await;
    assert_eq!(again, 0);

    tamper(
        &raw,
        SEMANTIC_REPAIR_REVISIONS_COLLECTION,
        &record.key,
        |doc| {
            doc["signed_at_ms"] = json!(record.signed_at_ms - 1);
        },
    )
    .await;
    for manager in [&state.promotions, &other.promotions] {
        assert!(
            manager
                .get_semantic_repair_revision(TENANT, INCARNATION, id)
                .await
                .is_err()
        );
    }
}

#[test]
fn promotion_evidence_is_verified_once_per_process() {
    lifecycle(evidence_flow);
}

async fn evidence_flow() {
    let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
    raw.ensure_collection("facts", CollectionType::Edge)
        .await
        .unwrap();
    raw.create_edge(
        "facts",
        json!({
            "_key": "vr-expected-fact",
            "_from": "entities/meridian",
            "_to": "entities/compound-x",
            "relation_type": "SUPPLIES",
            "space_id": SPACE,
            "evidence_chunk_id": "vr-chunk-1",
        }),
    )
    .await
    .unwrap();
    let state = AppState::new_shared(raw.clone());
    let manager = state.promotions.clone();
    let (binding, promoter, root) = governed_policy_binding(&state).await;
    let baseline = governed_context("vr-baseline", &binding);
    let candidate = governed_context("vr-candidate", &binding);
    let baseline_original =
        submit_evaluation(&state, "vr-baseline-original", baseline.clone()).await;
    let baseline_replay = submit_evaluation(&state, "vr-baseline-replay", baseline).await;
    let candidate_original =
        submit_evaluation(&state, "vr-candidate-original", candidate.clone()).await;
    let candidate_replay = submit_evaluation(&state, "vr-candidate-replay", candidate).await;
    let evidence = manager
        .register_evidence(
            TENANT,
            INCARNATION,
            promoter_actor(&promoter),
            "vr-evidence",
            RegisterEvidenceRequest {
                candidate_original_job_id: candidate_original,
                candidate_replay_job_id: candidate_replay,
                baseline_original_job_id: baseline_original,
                baseline_replay_job_id: baseline_replay,
                expected_head_decision_id: None,
            },
        )
        .await
        .unwrap()
        .record;

    let (read, spent) = passes(manager.get_evidence(TENANT, INCARNATION, &evidence.id)).await;
    assert_eq!(read.unwrap(), evidence);
    assert_eq!(spent, 0, "a read of evidence registered in this process");
    let (page, spent) = passes(manager.list_evidence(TENANT, INCARNATION, 10, None)).await;
    assert_eq!(page.unwrap().records.len(), 1);
    assert_eq!(spent, 0);

    let other = restarted(&raw, &root);
    let (read, first) = passes(
        other
            .promotions
            .get_evidence(TENANT, INCARNATION, &evidence.id),
    )
    .await;
    assert_eq!(read.unwrap(), evidence);
    assert!(first > 0);
    let (_, again) = passes(
        other
            .promotions
            .get_evidence(TENANT, INCARNATION, &evidence.id),
    )
    .await;
    assert_eq!(again, 0);

    tamper(&raw, EVIDENCE_COLLECTION, &evidence.key, |doc| {
        doc["created_at_ms"] = json!(evidence.created_at_ms + 1);
    })
    .await;
    for manager in [&state.promotions, &other.promotions] {
        assert!(
            manager
                .get_evidence(TENANT, INCARNATION, &evidence.id)
                .await
                .is_err()
        );
    }
}
