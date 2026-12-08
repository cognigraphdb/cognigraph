//! A promotion channel keeps advancing across a server upgrade: the new
//! binary re-attests the scorer and verifier, and the baseline still matches
//! the selected candidate's construction.

use super::*;

#[test]
fn an_m21_channel_takes_a_second_promotion_after_the_server_executable_changes() {
    lifecycle(flow);
}

pub(super) async fn evaluate(
    state: &AppState,
    label: &str,
    context: &PromotionContext,
) -> (String, String) {
    (
        submit_evaluation(state, &format!("{label}-original"), context.clone()).await,
        submit_evaluation(state, &format!("{label}-replay"), context.clone()).await,
    )
}

pub(super) async fn register(
    state: &AppState,
    promoter: &TestGovernancePrincipal,
    key: &str,
    candidate: (String, String),
    baseline: (String, String),
    expected_head_decision_id: Option<String>,
) -> Result<PromotionEvidence, CogniGraphError> {
    state
        .promotions
        .register_evidence(
            TENANT,
            INCARNATION,
            promoter_actor(promoter),
            key,
            RegisterEvidenceRequest {
                candidate_original_job_id: candidate.0,
                candidate_replay_job_id: candidate.1,
                baseline_original_job_id: baseline.0,
                baseline_replay_job_id: baseline.1,
                expected_head_decision_id,
            },
        )
        .await
        .map(|registered| registered.record)
}

pub(super) async fn promote(
    state: &AppState,
    promoter: &TestGovernancePrincipal,
    evidence: &PromotionEvidence,
    key: &str,
) -> PromotionDecision {
    let intent = signed_promote_intent(promoter, evidence, key, "promote across an upgrade");
    state
        .promotions
        .promote_signed(
            TENANT,
            INCARNATION,
            &evidence.id,
            promoter_actor(promoter),
            key,
            intent,
        )
        .await
        .unwrap()
        .record
}

/// `context` on the currently pinned executable: the scorer and verifier
/// attested again for it, every construction binding kept.
async fn reattested(
    state: &AppState,
    cas_root: &Path,
    attestor: &TestGovernancePrincipal,
    context: &PromotionContext,
) -> PromotionContext {
    let mut context = context.clone();
    context.reproducibility.executable_digest = current_executable_digest().await.unwrap();
    let executable = &context.reproducibility.executable_digest;
    let scorer = store_signed_manifest_attestation(
        state,
        attestor,
        "upgraded-scorer",
        staged_executable_manifest(cas_root, ArtifactKind::Scorer, executable),
        ArtifactSubject::Scorer {
            scorer_id: context.effective_configuration.scorer_id.clone(),
            scorer_version: context.effective_configuration.scorer_version.clone(),
            semantics_identity_digest: context
                .effective_configuration
                .scorer_artifact_digest
                .clone(),
            metric_semantics_version: context.policy.metric_semantics_version.clone(),
            executable_digest: executable.clone(),
        },
    )
    .await;
    let verifier = store_signed_manifest_attestation(
        state,
        attestor,
        "upgraded-verifier",
        staged_executable_manifest(cas_root, ArtifactKind::Verifier, executable),
        ArtifactSubject::Verifier {
            verifier_name: context.policy.oracle.verifier_name.clone(),
            verifier_version: context.policy.oracle.verifier_version.clone(),
            semantics_identity_digest: context.policy.oracle.verifier_artifact_digest.clone(),
        },
    )
    .await;
    let previous = context.artifact_attestations.as_ref().unwrap();
    let set = state
        .promotions
        .resolve_artifact_bindings(
            TENANT,
            INCARNATION,
            &ResolveArtifactBindingsRequest {
                corpus_attestation_id: previous.corpus.attestation_id.clone(),
                graph_attestation_id: previous.graph.attestation_id.clone(),
                oracle_attestation_id: previous.oracle.attestation_id.clone(),
                scorer_attestation_id: scorer.attestation_id,
                verifier_attestation_id: verifier.attestation_id,
            },
        )
        .await
        .unwrap();
    context.artifact_attestations = Some(set);
    context
}

async fn flow() {
    let cas_root = TestArtifactCasRoot::new();
    let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
    let mut state = AppState::new_shared(raw.clone());
    state.artifact_cas = Some(Arc::new(
        LocalArtifactCas::open(&cas_root.0, 1_u64 << 30).unwrap(),
    ));
    // The released binary: a small stand-in keeps the staged scorer and
    // verifier blobs cheap.
    let binaries = tempfile::tempdir().unwrap();
    let released = binaries.path().join("cognigraph-released");
    fs::write(&released, b"cognigraph server, released build\n").unwrap();
    pin_executable(released);
    state.artifact_executable_digest = Some(current_executable_digest().await.unwrap());
    let (binding, promoter, governance_root) = governed_policy_binding(&state).await;
    let attestor = register_test_governance_principal(
        &state,
        &governance_root,
        KeyPurpose::ArtifactAttestor,
        Role::ArtifactAttestor,
        "upgrade-artifact-attestor-principal",
        "upgrade-artifact-attestor-user",
    )
    .await;
    let root = &cas_root.0;

    // Release 1 promotes candidate A over the initial baseline.
    let baseline =
        stored_consumed_context(&state, root, &attestor, "upgrade-base", &binding, None).await;
    let shared = baseline.artifact_attestations.clone().unwrap();
    let a = stored_consumed_context(
        &state,
        root,
        &attestor,
        "upgrade-a",
        &binding,
        Some(&shared),
    )
    .await;
    let first = register(
        &state,
        &promoter,
        "upgrade-evidence-1",
        evaluate(&state, "upgrade-a", &a).await,
        evaluate(&state, "upgrade-base", &baseline).await,
        None,
    )
    .await
    .unwrap();
    let first_decision = promote(&state, &promoter, &first, "upgrade-promote-1").await;

    // Release 2: the server binary changes, so every M21 job pins a new
    // executable digest and the scorer and verifier are attested again.
    let upgraded = binaries.path().join("cognigraph-upgraded");
    fs::write(&upgraded, b"cognigraph server, upgraded build\n").unwrap();
    pin_executable(upgraded);
    let upgraded_digest = current_executable_digest().await.unwrap();
    assert_ne!(
        Some(&upgraded_digest),
        state.artifact_executable_digest.as_ref()
    );
    state.artifact_executable_digest = Some(upgraded_digest.clone());

    // The head's candidate re-evaluated by the new binary is the baseline.
    let rebaseline = reattested(&state, root, &attestor, &a).await;
    let rebaseline_set = rebaseline.artifact_attestations.as_ref().unwrap();
    let selected_set = a.artifact_attestations.as_ref().unwrap();
    assert_eq!(rebaseline_set.corpus, selected_set.corpus);
    assert_eq!(rebaseline_set.graph, selected_set.graph);
    assert_ne!(rebaseline_set.scorer, selected_set.scorer);
    assert_ne!(rebaseline_set.verifier, selected_set.verifier);
    let rebaseline_jobs = evaluate(&state, "upgrade-rebaseline", &rebaseline).await;
    let b = stored_consumed_context(
        &state,
        root,
        &attestor,
        "upgrade-b",
        &binding,
        Some(rebaseline_set),
    )
    .await;
    let b_jobs = evaluate(&state, "upgrade-b", &b).await;

    // A baseline that is not the head's construction is still refused.
    let stranger = stored_consumed_context(
        &state,
        root,
        &attestor,
        "upgrade-stranger",
        &binding,
        Some(rebaseline_set),
    )
    .await;
    let refused = register(
        &state,
        &promoter,
        "upgrade-evidence-stranger",
        b_jobs.clone(),
        evaluate(&state, "upgrade-stranger", &stranger).await,
        Some(first_decision.id.clone()),
    )
    .await
    .unwrap_err();
    assert!(
        refused.to_string().contains(
            "baseline construction identity does not match the current promoted evidence"
        ),
        "{refused}"
    );

    let second = register(
        &state,
        &promoter,
        "upgrade-evidence-2",
        b_jobs,
        rebaseline_jobs,
        Some(first_decision.id.clone()),
    )
    .await
    .unwrap();
    assert!(second.gates.overall_passed, "{:?}", second.gates);
    assert_eq!(
        second.rollback_target_evidence_id.as_deref(),
        Some(first.id.as_str())
    );
    assert_eq!(
        second.runs[0]
            .source
            .context
            .reproducibility
            .executable_digest,
        upgraded_digest
    );
    let second_decision = promote(&state, &promoter, &second, "upgrade-promote-2").await;
    assert_eq!(
        second_decision.predecessor_decision_id.as_deref(),
        Some(first_decision.id.as_str())
    );
    let head = state
        .promotions
        .current(TENANT, INCARNATION, &second.target)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(head.applied_decision_id, second_decision.id);
    assert_eq!(head.selection.evidence_id, second.id);

    // A live check imports this store into a real server.
    if let Some(export_root) = std::env::var_os("COGNIGRAPH_PROMOTION_LIVE_FIXTURE_DIR") {
        let export_root = PathBuf::from(export_root);
        fs::create_dir_all(&export_root).unwrap();
        let snapshot = raw.export_snapshot().await.unwrap();
        fs::write(
            export_root.join("upgrade-snapshot.json"),
            serde_json::to_vec(&snapshot).unwrap(),
        )
        .unwrap();
        fs::write(
            export_root.join("governance-root.txt"),
            &governance_root.public_key,
        )
        .unwrap();
    }

    // The chain across the upgrade validates in full.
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
    assert_eq!(status["healthy"], true, "{status}");
    state.jobs.shutdown().await;
}
