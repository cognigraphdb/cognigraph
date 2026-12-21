//! Acceptance time. Live admission refuses what historical validation would
//! later reject, a revocation counts from its effective time, and acceptance
//! time never falls behind stored history.

use super::*;
use crate::governance::KeyUse;

#[test]
fn acceptance_time_never_moves_backwards_and_holds_at_stored_history() {
    let clock = AcceptanceClock::default();
    clock.set_wall(10_000);
    assert_eq!(clock.now(), 10_000);
    clock.set_wall(9_000);
    assert_eq!(clock.now(), 10_000, "a clock step back is not followed");
    clock.observe(12_000);
    assert_eq!(clock.now(), 12_000, "stored history holds the floor");
    clock.observe(11_000);
    assert_eq!(clock.now(), 12_000);
    clock.set_wall(15_000);
    assert_eq!(clock.now(), 15_000, "the wall clock leads once it is ahead");
}

#[test]
fn a_revocation_counts_from_its_effective_time_not_when_it_was_recorded() {
    lifecycle(revocation_effective);
}

#[test]
fn live_admission_refuses_policy_authority_from_after_its_moment() {
    lifecycle(policy_ordering);
}

#[test]
fn a_binding_is_refused_before_its_revision_even_when_approved_earlier() {
    lifecycle(revision_after_approval);
}

#[test]
fn live_admission_refuses_attestations_from_after_its_moment() {
    lifecycle(attestation_ordering);
}

#[test]
fn a_restart_behind_stored_history_refuses_until_that_history_is_read() {
    lifecycle(restart_behind_history);
}

#[test]
fn a_revocation_is_refused_while_the_clock_is_behind_the_key_registration() {
    lifecycle(revocation_behind_registration);
}

async fn revocation_effective() {
    let state = AppState::new_shared(Arc::new(NativeBackend::new()));
    let (_binding, _promoter, root) = governed_policy_binding(&state).await;
    let manager = &state.promotions;
    let key = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::ArtifactAttestor,
        Role::ArtifactAttestor,
        "effective-revocation-principal",
        "effective-revocation-user",
    )
    .await;
    // The moment asked about below is one millisecond before the revocation
    // was recorded. It must not fall before the key's own registration, or
    // the answer is "not yet active" instead of "revoked": registering and
    // revoking can both finish within one millisecond.
    while now_millis() <= key.record.registered_at_ms {
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    let now = now_millis();
    let statement = GovernanceStatement::new(
        KEY_REVOCATION_DOMAIN,
        TENANT,
        INCARNATION,
        KeyRevocationPayload {
            revocation_id: key_revocation_id(TENANT, INCARNATION, &key.record.registration_id),
            registration_id: key.record.registration_id.clone(),
            key_id: key.record.verification_key.key_id.clone(),
            public_key_digest: key.record.public_key_digest.clone(),
            reason: "effective a minute before it was recorded".into(),
            signed_at_ms: now,
            effective_at_ms: now - 60_000,
        },
    );
    let revocation = manager
        .revoke_governance_key(
            TENANT,
            INCARNATION,
            GovernanceActor::from_user(governance_user(Role::Admin, "governance-admin")),
            "revoke-effective-key",
            RevokeGovernanceKeyRequest {
                root_signature: root.sign(&statement).unwrap(),
                statement,
            },
        )
        .await
        .unwrap()
        .record;
    let between = revocation.recorded_at_ms - 1;
    assert!(revocation.effective_at_ms <= between);
    assert!(key.record.registered_at_ms <= between);
    let error = manager
        .require_key_locked(
            TENANT,
            INCARNATION,
            &key.record.registration_id,
            KeyPurpose::ArtifactAttestor,
            KeyUse::ActiveAt(between),
        )
        .await
        .expect_err("a key is revoked from its effective time");
    assert!(error.to_string().contains("revoked"), "{error}");
    manager
        .require_key_locked(
            TENANT,
            INCARNATION,
            &key.record.registration_id,
            KeyPurpose::ArtifactAttestor,
            KeyUse::AcceptedAt(between),
        )
        .await
        .expect("history still judges acceptances before the revocation was recorded");
    state.jobs.shutdown().await;
}

async fn policy_ordering() {
    let state = AppState::new_shared(Arc::new(NativeBackend::new()));
    let (binding, _promoter, _root) = governed_policy_binding(&state).await;
    let manager = &state.promotions;
    let revision = manager
        .get_policy_revision(TENANT, INCARNATION, &binding.policy_revision_id)
        .await
        .unwrap();
    let approval = manager
        .get_policy_approval(TENANT, INCARNATION, &binding.approval_id)
        .await
        .unwrap();
    let error = manager
        .validate_policy_binding_locked(
            TENANT,
            INCARNATION,
            &revision.target,
            &revision.resolved_policy,
            &binding,
            approval.approved_at_ms - 1,
        )
        .await
        .expect_err("an approval from after the admission is not yet authority");
    let message = error.to_string();
    assert!(message.contains("clock"), "{message}");
    assert!(
        message.contains(&approval.approved_at_ms.to_string()),
        "{message}"
    );
    manager
        .validate_policy_binding_locked(
            TENANT,
            INCARNATION,
            &revision.target,
            &revision.resolved_policy,
            &binding,
            approval.approved_at_ms,
        )
        .await
        .expect("the binding is authority from the moment it was approved");
    state.jobs.shutdown().await;
}

async fn attestation_ordering() {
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
        "ordering-attestor-principal",
        "ordering-attestor-user",
    )
    .await;
    let context =
        stored_consumed_context(&state, &cas_root.0, &attestor, "ordering", &binding, None).await;
    let set = context.artifact_attestations.as_ref().unwrap();
    let manager = &state.promotions;
    let newest = manager
        .artifact_attestations_for(
            TENANT,
            INCARNATION,
            &context,
            set,
            KeyUse::ActiveAt(manager.accepted_now()),
        )
        .await
        .unwrap();
    let newest = [
        &newest.corpus,
        &newest.graph,
        &newest.oracle,
        &newest.scorer,
        &newest.verifier,
    ]
    .iter()
    .map(|record| record.accepted_at_ms)
    .max()
    .unwrap();
    let error = manager
        .artifact_attestations_for(
            TENANT,
            INCARNATION,
            &context,
            set,
            KeyUse::ActiveAt(newest - 1),
        )
        .await
        .expect_err("an attestation from after the admission is not yet authority");
    let message = error.to_string();
    assert!(message.contains("clock"), "{message}");
    assert!(message.contains(&newest.to_string()), "{message}");
    state.jobs.shutdown().await;
}

async fn restart_behind_history() {
    let state = AppState::new_shared(Arc::new(NativeBackend::new()));
    let (binding, _promoter, _root) = governed_policy_binding(&state).await;
    let manager = &state.promotions;
    let revision = manager
        .get_policy_revision(TENANT, INCARNATION, &binding.policy_revision_id)
        .await
        .unwrap();
    let approval = manager
        .get_policy_approval(TENANT, INCARNATION, &binding.approval_id)
        .await
        .unwrap();
    // A restart on a host whose clock stepped back before the approval.
    manager.clock.forget_floor();
    manager.clock.set_wall(approval.approved_at_ms - 60_000);
    let error = manager
        .validate_policy_binding_active(
            TENANT,
            INCARNATION,
            &revision.target,
            &revision.resolved_policy,
            &binding,
        )
        .await
        .expect_err("admission refuses while the clock is behind its authority");
    assert!(error.to_string().contains("clock"), "{error}");
    // Reading the stored history holds acceptance time at or after it.
    manager
        .validate_historical_promotion_authority_locked(
            TENANT,
            INCARNATION,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .await
        .unwrap();
    assert!(manager.accepted_now() >= approval.approved_at_ms);
    // Artifact recovery plans read the same history without repair records.
    manager.clock.forget_floor();
    manager
        .validate_historical_promotion_authority_without_semantic_repairs_locked(
            TENANT,
            INCARNATION,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .await
        .unwrap();
    assert!(manager.accepted_now() >= approval.approved_at_ms);
    // Recovery at start reads the governance history the same way.
    manager.clock.forget_floor();
    manager
        .recover_governance_locked(TENANT, INCARNATION)
        .await
        .unwrap();
    assert!(manager.accepted_now() >= approval.approved_at_ms);
    manager
        .validate_policy_binding_active(
            TENANT,
            INCARNATION,
            &revision.target,
            &revision.resolved_policy,
            &binding,
        )
        .await
        .expect("admission proceeds once acceptance time has caught up with history");
    state.jobs.shutdown().await;
}

async fn revocation_behind_registration() {
    let state = AppState::new_shared(Arc::new(NativeBackend::new()));
    let (_binding, _promoter, root) = governed_policy_binding(&state).await;
    let manager = &state.promotions;
    let key = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::ArtifactAttestor,
        Role::ArtifactAttestor,
        "behind-registration-principal",
        "behind-registration-user",
    )
    .await;
    let behind = key.record.registered_at_ms - 1_000;
    manager.clock.forget_floor();
    manager.clock.set_wall(behind);
    let statement = GovernanceStatement::new(
        KEY_REVOCATION_DOMAIN,
        TENANT,
        INCARNATION,
        KeyRevocationPayload {
            revocation_id: key_revocation_id(TENANT, INCARNATION, &key.record.registration_id),
            registration_id: key.record.registration_id.clone(),
            key_id: key.record.verification_key.key_id.clone(),
            public_key_digest: key.record.public_key_digest.clone(),
            reason: "revoked on a clock behind the registration".into(),
            signed_at_ms: behind,
            effective_at_ms: behind,
        },
    );
    let error = manager
        .revoke_governance_key(
            TENANT,
            INCARNATION,
            GovernanceActor::from_user(governance_user(Role::Admin, "governance-admin")),
            "revoke-behind-registration",
            RevokeGovernanceKeyRequest {
                root_signature: root.sign(&statement).unwrap(),
                statement,
            },
        )
        .await
        .expect_err("a revocation cannot predate the registration it revokes");
    let message = error.to_string();
    assert!(message.contains("server clock"), "{message}");
    assert!(
        message.contains(&key.record.registered_at_ms.to_string()),
        "{message}"
    );
    state.jobs.shutdown().await;
}

async fn revision_after_approval() {
    let state = AppState::new_shared(Arc::new(NativeBackend::new()));
    let (_binding, _promoter, root) = governed_policy_binding(&state).await;
    let author = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::PolicyAuthor,
        Role::PolicyAuthor,
        "early-approval-author-principal",
        "early-approval-author-user",
    )
    .await;
    let approver = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::PolicyApprover,
        Role::PolicyApprover,
        "early-approval-approver-principal",
        "early-approval-approver-user",
    )
    .await;
    let manager = &state.promotions;
    // The revision is accepted two minutes ahead of the wall clock and,
    // after a restart, approved on the true wall clock.
    manager.clock.set_wall(now_millis() + 120_000);
    let mut resolved = policy();
    resolved.policy_revision = "approved-early".into();
    let revision = create_test_policy_revision(&state, author, resolved, "early").await;
    manager.clock.forget_floor();
    manager.clock.set_wall(0);
    let approval = approve_test_policy_revision(&state, approver, &revision, "early").await;
    assert!(approval.approved_at_ms < revision.created_at_ms);
    let error = manager
        .policy_binding(TENANT, INCARNATION, &approval.approval_id)
        .await
        .expect_err("a binding is not authority before its revision was accepted");
    let message = error.to_string();
    assert!(message.contains("signed policy revision"), "{message}");
    assert!(
        message.contains(&revision.created_at_ms.to_string()),
        "{message}"
    );
    state.jobs.shutdown().await;
}
