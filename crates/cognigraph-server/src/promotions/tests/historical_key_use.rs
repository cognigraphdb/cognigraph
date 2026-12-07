//! Authority judged as of an acceptance: a key's history at that moment,
//! and only attestations that existed by then.

use super::*;
use crate::governance::KeyUse;

#[test]
fn accepted_at_key_use_follows_the_key_history() {
    lifecycle(key_history);
}

#[test]
fn an_attestation_accepted_after_the_judged_moment_is_refused() {
    lifecycle(attestation_history);
}

async fn pause() {
    tokio::time::sleep(Duration::from_millis(5)).await;
}

async fn key_history() {
    let state = AppState::new_shared(Arc::new(NativeBackend::new()));
    let (_binding, _promoter, root) = governed_policy_binding(&state).await;
    let manager = &state.promotions;
    let revoked = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::ArtifactAttestor,
        Role::ArtifactAttestor,
        "history-revoked-principal",
        "history-revoked-user",
    )
    .await;
    let expiring_until = now_millis() + 50;
    let expiring = register_expiring_governance_principal(
        &state,
        &root,
        KeyPurpose::ArtifactAttestor,
        Role::ArtifactAttestor,
        "history-expiring-principal",
        "history-expiring-user",
        Some(expiring_until),
    )
    .await;
    pause().await;
    let before_revocation = now_millis();
    pause().await;
    let now = now_millis();
    let statement = GovernanceStatement::new(
        KEY_REVOCATION_DOMAIN,
        TENANT,
        INCARNATION,
        KeyRevocationPayload {
            revocation_id: key_revocation_id(TENANT, INCARNATION, &revoked.record.registration_id),
            registration_id: revoked.record.registration_id.clone(),
            key_id: revoked.record.verification_key.key_id.clone(),
            public_key_digest: revoked.record.public_key_digest.clone(),
            reason: "history test".into(),
            signed_at_ms: now,
            effective_at_ms: now,
        },
    );
    manager
        .revoke_governance_key(
            TENANT,
            INCARNATION,
            GovernanceActor::from_user(governance_user(Role::Admin, "governance-admin")),
            "revoke-history-key",
            RevokeGovernanceKeyRequest {
                root_signature: root.sign(&statement).unwrap(),
                statement,
            },
        )
        .await
        .unwrap();
    pause().await;
    let after_revocation = now_millis();
    let check = |id: &str, purpose: KeyPurpose, key_use: KeyUse| {
        let id = id.to_string();
        async move {
            manager
                .require_key_locked(TENANT, INCARNATION, &id, purpose, key_use)
                .await
        }
    };
    let revoked_id = &revoked.record.registration_id;
    check(
        revoked_id,
        KeyPurpose::ArtifactAttestor,
        KeyUse::AcceptedAt(before_revocation),
    )
    .await
    .expect("a key is usable for acceptances before its revocation");
    let error = check(
        revoked_id,
        KeyPurpose::ArtifactAttestor,
        KeyUse::AcceptedAt(after_revocation),
    )
    .await
    .unwrap_err();
    assert!(
        error.to_string().contains("after its key was revoked"),
        "{error}"
    );
    let error = check(
        revoked_id,
        KeyPurpose::Promoter,
        KeyUse::AcceptedAt(before_revocation),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("validity interval"), "{error}");

    let expiring_id = &expiring.record.registration_id;
    check(
        expiring_id,
        KeyPurpose::ArtifactAttestor,
        KeyUse::AcceptedAt(expiring_until - 1),
    )
    .await
    .expect("a key is usable for acceptances inside its window");
    let error = check(
        expiring_id,
        KeyPurpose::ArtifactAttestor,
        KeyUse::AcceptedAt(expiring_until),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("validity interval"), "{error}");
    let error = check(
        expiring_id,
        KeyPurpose::ArtifactAttestor,
        KeyUse::AcceptedAt(expiring.record.registered_at_ms - 1),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("validity interval"), "{error}");
    state.jobs.shutdown().await;
}

async fn attestation_history() {
    let cas_root = TestArtifactCasRoot::new();
    let mut state = AppState::new_shared(Arc::new(NativeBackend::new()));
    state.artifact_cas = Some(Arc::new(
        LocalArtifactCas::open(&cas_root.0, 1_u64 << 30).unwrap(),
    ));
    let binaries = tempfile::tempdir().unwrap();
    let executable = binaries.path().join("cognigraph-server");
    fs::write(&executable, b"cognigraph server build\n").unwrap();
    pin_executable(executable);
    state.artifact_executable_digest = Some(current_executable_digest().await.unwrap());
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
    pause().await;
    let before_attestation = now_millis();
    pause().await;
    let context =
        stored_consumed_context(&state, &cas_root.0, &attestor, "history", &binding, None).await;
    let set = context.artifact_attestations.as_ref().unwrap();
    let manager = &state.promotions;
    let error = manager
        .artifact_attestations_for(
            TENANT,
            INCARNATION,
            &context,
            set,
            KeyUse::AcceptedAt(before_attestation),
        )
        .await
        .expect_err("attestations accepted later are not part of that history");
    assert!(
        error.to_string().contains("accepted after the evidence"),
        "{error}"
    );
    manager
        .artifact_attestations_for(
            TENANT,
            INCARNATION,
            &context,
            set,
            KeyUse::AcceptedAt(now_millis()),
        )
        .await
        .expect("the same set is valid as of now");
    state.jobs.shutdown().await;
}
