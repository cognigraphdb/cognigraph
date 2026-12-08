//! Creating a signed attestation or repair revision canonicalises its
//! manifest or candidate once: the canonical cost of a creation does not grow
//! with the number of records already stored, and every created record still
//! verifies in a process that never saw it created.

use super::verified_reads::{passes, restarted};
use super::*;

#[test]
fn creating_an_attestation_canonicalises_its_manifest_once() {
    lifecycle(creation_flow);
}

async fn creation_flow() {
    let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
    let state = AppState::new_shared(raw.clone());
    let (binding, _promoter, root) = governed_policy_binding(&state).await;
    let attestor = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::ArtifactAttestor,
        Role::ArtifactAttestor,
        "verified-create-attestor-principal",
        "verified-create-attestor-user",
    )
    .await;
    let mut created = Vec::new();
    let mut spent = Vec::new();
    for n in 0..6 {
        let label = format!("verified-create-{n}");
        let context = governed_context(&label, &binding);
        let request = signed_artifact_attestation_request(
            &attestor,
            ArtifactKind::Corpus,
            &label,
            ArtifactSubject::Corpus {
                revision: context.revisions.corpus.clone(),
                preprocessing_digest: digest(&format!("{label}-prep")),
            },
        );
        let (record, passes) = passes(state.promotions.create_artifact_attestation(
            TENANT,
            INCARNATION,
            attestor.actor.clone(),
            &format!("attest-{label}"),
            request,
        ))
        .await;
        created.push(record.unwrap().record);
        spent.push(passes);
    }
    // The first creation also verifies the attestor's key record once. After
    // that: the request digest, the signature over the statement and the
    // record digest each serialise a structure holding the manifest, once;
    // the manifest itself once, for its size bound, its digest and the
    // tenant's storage accounting; the subject digest and the natural
    // identity once each. Stored manifests are not measured again.
    let steady = &spent[1..];
    assert!(
        steady.iter().all(|passes| *passes == steady[0]),
        "creation cost grew with the stored attestations: {spent:?}"
    );
    assert!(steady[0] <= 6, "{spent:?}");

    // What was remembered as verified also verifies from scratch.
    let fresh = restarted(&raw, &root);
    for record in &created {
        let read = fresh
            .promotions
            .get_artifact_attestation(TENANT, INCARNATION, &record.attestation_id)
            .await
            .unwrap();
        assert_eq!(&read, record);
    }
    let page = restarted(&raw, &root)
        .promotions
        .list_artifact_attestations(TENANT, INCARNATION, 10, None)
        .await
        .unwrap();
    assert_eq!(page.records.len(), created.len());
}

#[test]
fn creating_a_repair_revision_canonicalises_its_candidate_once() {
    lifecycle(revision_creation_flow);
}

async fn revision_creation_flow() {
    let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
    let state = AppState::new_shared(raw.clone());
    let (binding, _promoter, root) = governed_policy_binding(&state).await;
    let author = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::PolicyAuthor,
        Role::PolicyAuthor,
        "verified-create-author-principal",
        "verified-create-author-user",
    )
    .await;
    let target = PromotionTarget {
        space_type: SPACE.into(),
        channel: "stable".into(),
    };
    let mut created = Vec::new();
    let mut spent = Vec::new();
    for n in 0..6 {
        let (_, candidate) = governed_semantic_context(&format!("vr-create-{n}"), &binding);
        let request = signed_semantic_repair_revision_request(&author, &target, None, candidate);
        let (record, passes) = passes(state.promotions.create_semantic_repair_revision(
            TENANT,
            INCARNATION,
            author.actor.clone(),
            &format!("vr-create-{n}"),
            request,
        ))
        .await;
        created.push(record.unwrap().record);
        spent.push(passes);
    }
    // The first creation also verifies the author's key and the policy
    // records once. After that, four passes hold the candidate: the
    // candidate itself once (its size bound, its digest and the tenant's
    // storage accounting), and the request digest, the signature over the
    // statement and the record digest once each. The natural identity and
    // the target's head and reconciliation records take the other four.
    // Stored candidates and stored authority are not measured again.
    let steady = &spent[1..];
    assert!(
        steady.iter().all(|passes| *passes == steady[0]),
        "creation cost grew with the stored revisions: {spent:?}"
    );
    assert!(steady[0] <= 8, "{spent:?}");

    let fresh = restarted(&raw, &root);
    for record in &created {
        let read = fresh
            .promotions
            .get_semantic_repair_revision(TENANT, INCARNATION, &record.semantic_repair_revision_id)
            .await
            .unwrap();
        assert_eq!(&read, record);
    }
}
