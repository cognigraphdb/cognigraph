//! A channel survives the keys bound into its head lapsing: rollback judges
//! the target evidence by the authority it was accepted under, and the next
//! promotion runs on rotated keys.

use super::executable_upgrade::{evaluate, promote, register};
use super::*;

/// How the first keys stop being usable.
#[derive(Clone, Copy, Debug)]
enum Lapse {
    Revoked,
    Expired,
}

/// The expired keys' validity window: long enough for two promotions on a
/// loaded machine.
const EXPIRY_WINDOW_MS: u64 = 15_000;

#[test]
fn rollback_and_the_next_promotion_survive_revoked_keys() {
    lifecycle(|| flow(Lapse::Revoked));
}

#[test]
fn rollback_and_the_next_promotion_survive_expired_keys() {
    lifecycle(|| flow(Lapse::Expired));
}

async fn revoke(state: &AppState, root: &SigningKeyMaterial, key: &GovernanceKeyRecord) {
    let now = now_millis();
    let statement = GovernanceStatement::new(
        KEY_REVOCATION_DOMAIN,
        TENANT,
        INCARNATION,
        KeyRevocationPayload {
            revocation_id: key_revocation_id(TENANT, INCARNATION, &key.registration_id),
            registration_id: key.registration_id.clone(),
            key_id: key.verification_key.key_id.clone(),
            public_key_digest: key.public_key_digest.clone(),
            reason: "key rotated out of service".into(),
            signed_at_ms: now,
            effective_at_ms: now,
        },
    );
    state
        .promotions
        .revoke_governance_key(
            TENANT,
            INCARNATION,
            GovernanceActor::from_user(governance_user(Role::Admin, "governance-admin")),
            &format!("revoke-{}", key.principal_id),
            RevokeGovernanceKeyRequest {
                root_signature: root.sign(&statement).unwrap(),
                statement,
            },
        )
        .await
        .unwrap();
}

/// `context` under `binding`, its five artifacts attested again by
/// `attestor` from the same manifests and subjects.
async fn rotated(
    state: &AppState,
    attestor: &TestGovernancePrincipal,
    context: &PromotionContext,
    binding: &PolicyGovernanceBinding,
    policy: &ResolvedPromotionPolicy,
    label: &str,
) -> PromotionContext {
    let mut context = context.clone();
    context.governance = Some(binding.clone());
    context.policy = policy.clone();
    let previous = context.artifact_attestations.as_ref().unwrap();
    let mut ids = Vec::new();
    for (kind, binding) in [
        ("corpus", &previous.corpus),
        ("graph", &previous.graph),
        ("oracle", &previous.oracle),
        ("scorer", &previous.scorer),
        ("verifier", &previous.verifier),
    ] {
        let record = state
            .promotions
            .get_artifact_attestation(TENANT, INCARNATION, &binding.attestation_id)
            .await
            .unwrap();
        let rotated = store_signed_manifest_attestation(
            state,
            attestor,
            &format!("{label}-{kind}"),
            record.manifest,
            record.subject,
        )
        .await;
        ids.push(rotated.attestation_id);
    }
    let mut ids = ids.into_iter();
    let set = state
        .promotions
        .resolve_artifact_bindings(
            TENANT,
            INCARNATION,
            &ResolveArtifactBindingsRequest {
                corpus_attestation_id: ids.next().unwrap(),
                graph_attestation_id: ids.next().unwrap(),
                oracle_attestation_id: ids.next().unwrap(),
                scorer_attestation_id: ids.next().unwrap(),
                verifier_attestation_id: ids.next().unwrap(),
            },
        )
        .await
        .unwrap();
    context.artifact_attestations = Some(set);
    context
}

async fn flow(lapse: Lapse) {
    let cas_root = TestArtifactCasRoot::new();
    let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
    let mut state = AppState::new_shared(raw.clone());
    state.artifact_cas = Some(Arc::new(
        LocalArtifactCas::open(&cas_root.0, 1_u64 << 30).unwrap(),
    ));
    let binaries = tempfile::tempdir().unwrap();
    let executable = binaries.path().join("cognigraph-server");
    fs::write(&executable, b"cognigraph server build\n").unwrap();
    pin_executable(executable);
    state.artifact_executable_digest = Some(current_executable_digest().await.unwrap());
    let root = SigningKeyMaterial::generate(KeyPurpose::TrustRoot).unwrap();
    state
        .promotions
        .configure_governance_root(Some(&root.public_key))
        .unwrap();
    let lapse_at = matches!(lapse, Lapse::Expired).then(|| now_millis() + EXPIRY_WINDOW_MS);
    let principal = |purpose, role, name: &str, until| {
        let (state, root) = (&state, &root);
        let name = name.to_string();
        async move {
            register_expiring_governance_principal(
                state,
                root,
                purpose,
                role,
                &format!("{name}-principal"),
                &format!("{name}-user"),
                until,
            )
            .await
        }
    };
    let promoter = principal(KeyPurpose::Promoter, Role::Promoter, "promoter", None).await;
    let author = principal(
        KeyPurpose::PolicyAuthor,
        Role::PolicyAuthor,
        "author-1",
        lapse_at,
    )
    .await;
    let approver = principal(
        KeyPurpose::PolicyApprover,
        Role::PolicyApprover,
        "approver-1",
        lapse_at,
    )
    .await;
    let attestor = principal(
        KeyPurpose::ArtifactAttestor,
        Role::ArtifactAttestor,
        "attestor-1",
        lapse_at,
    )
    .await;
    let lapsing = [
        author.record.clone(),
        approver.record.clone(),
        attestor.record.clone(),
    ];
    let binding = approved_policy_binding(&state, author, approver, policy(), "policy-1").await;
    let root_dir = &cas_root.0;

    // Two promotions under the first keys: A over the initial baseline, then
    // B over A.
    let baseline =
        stored_consumed_context(&state, root_dir, &attestor, "rotation-base", &binding, None).await;
    let shared = baseline.artifact_attestations.clone().unwrap();
    let a = stored_consumed_context(
        &state,
        root_dir,
        &attestor,
        "rotation-a",
        &binding,
        Some(&shared),
    )
    .await;
    let a_set = a.artifact_attestations.clone().unwrap();
    let first = register(
        &state,
        &promoter,
        "rotation-evidence-1",
        evaluate(&state, "rotation-a", &a).await,
        evaluate(&state, "rotation-base", &baseline).await,
        None,
    )
    .await
    .unwrap();
    let first_decision = promote(&state, &promoter, &first, "rotation-promote-1").await;
    let b = stored_consumed_context(
        &state,
        root_dir,
        &attestor,
        "rotation-b",
        &binding,
        Some(&a_set),
    )
    .await;
    let second = register(
        &state,
        &promoter,
        "rotation-evidence-2",
        evaluate(&state, "rotation-b", &b).await,
        evaluate(&state, "rotation-a-again", &a).await,
        Some(first_decision.id.clone()),
    )
    .await
    .unwrap();
    let second_decision = promote(&state, &promoter, &second, "rotation-promote-2").await;

    // The policy author, approver and attestor keys lapse.
    match lapse {
        Lapse::Revoked => {
            for key in &lapsing {
                revoke(&state, &root, key).await;
            }
        }
        Lapse::Expired => {
            let until = lapse_at.unwrap();
            let now = now_millis();
            assert!(now < until, "the two promotions outlasted the key window");
            tokio::time::sleep(Duration::from_millis(until - now + 5)).await;
        }
    }

    // Rollback to the first evidence is judged by the authority it was
    // accepted under, not by whether its signers are still active.
    let rollback_key = "rotation-rollback";
    let rollback = state
        .promotions
        .rollback_signed(
            TENANT,
            INCARNATION,
            &first.target,
            promoter_actor(&promoter),
            rollback_key,
            signed_rollback_intent(
                &promoter,
                &first,
                &second_decision.id,
                rollback_key,
                "return to the last known good head",
            ),
        )
        .await
        .unwrap_or_else(|error| panic!("{lapse:?}: rollback refused: {error}"))
        .record;
    assert_eq!(rollback.action, PromotionAction::Rollback);
    let head = state
        .promotions
        .current(TENANT, INCARNATION, &first.target)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(head.selection.evidence_id, first.id);

    // The channel continues on rotated keys: a new revision of the same
    // policy, and the same artifacts attested again.
    let author = principal(
        KeyPurpose::PolicyAuthor,
        Role::PolicyAuthor,
        "author-2",
        None,
    )
    .await;
    let approver = principal(
        KeyPurpose::PolicyApprover,
        Role::PolicyApprover,
        "approver-2",
        None,
    )
    .await;
    let attestor = principal(
        KeyPurpose::ArtifactAttestor,
        Role::ArtifactAttestor,
        "attestor-2",
        None,
    )
    .await;
    let mut rotated_policy = policy();
    rotated_policy.policy_revision = "rotated-keys".into();
    let rotated_binding =
        approved_policy_binding(&state, author, approver, rotated_policy.clone(), "policy-2").await;
    let rebaseline = rotated(
        &state,
        &attestor,
        &a,
        &rotated_binding,
        &rotated_policy,
        "rotated-a",
    )
    .await;
    let candidate = rotated(
        &state,
        &attestor,
        &b,
        &rotated_binding,
        &rotated_policy,
        "rotated-b",
    )
    .await;
    let third = register(
        &state,
        &promoter,
        "rotation-evidence-3",
        evaluate(&state, "rotated-b", &candidate).await,
        evaluate(&state, "rotated-a", &rebaseline).await,
        Some(rollback.id.clone()),
    )
    .await
    .unwrap_or_else(|error| panic!("{lapse:?}: next evidence refused: {error}"));
    assert!(third.gates.overall_passed, "{:?}", third.gates);
    let third_decision = promote(&state, &promoter, &third, "rotation-promote-3").await;
    assert_eq!(
        third_decision.predecessor_decision_id.as_deref(),
        Some(rollback.id.as_str())
    );

    // A live check imports the revoked case's store into a real server.
    if let (Lapse::Revoked, Some(export_root)) = (
        lapse,
        std::env::var_os("COGNIGRAPH_PROMOTION_LIVE_FIXTURE_DIR"),
    ) {
        let export_root = PathBuf::from(export_root);
        fs::create_dir_all(&export_root).unwrap();
        let snapshot = raw.export_snapshot().await.unwrap();
        fs::write(
            export_root.join("rotation-snapshot.json"),
            serde_json::to_vec(&snapshot).unwrap(),
        )
        .unwrap();
        fs::write(export_root.join("governance-root.txt"), &root.public_key).unwrap();
    }

    // The whole chain, across the lapse, validates.
    state
        .promotions
        .recover_tenant(TENANT, INCARNATION)
        .await
        .unwrap();
    let status = state
        .promotions
        .operator_status(TENANT, INCARNATION)
        .await
        .unwrap();
    assert_eq!(status["healthy"], true, "{lapse:?}: {status}");
    state.jobs.shutdown().await;
}
