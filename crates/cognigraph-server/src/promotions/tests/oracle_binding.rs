//! An attested oracle is bound to its context: an oracle signed by the
//! attestor but carrying another eval spec than the context's is refused
//! before scoring.

use super::*;

#[test]
fn an_attested_oracle_for_another_eval_spec_is_refused() {
    lifecycle(flow);
}

async fn flow() {
    let cas_root = TestArtifactCasRoot::new();
    let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
    let mut state = AppState::new_shared(raw);
    state.artifact_cas = Some(Arc::new(
        LocalArtifactCas::open(&cas_root.0, 1_u64 << 30).unwrap(),
    ));
    state.artifact_executable_digest = Some(current_executable_digest().await.unwrap());
    let (binding, _promoter, root) = governed_policy_binding(&state).await;
    let attestor = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::ArtifactAttestor,
        Role::ArtifactAttestor,
        "oracle-binding-attestor-principal",
        "oracle-binding-attestor-user",
    )
    .await;
    let mut other = eval_spec();
    other.questions[0].question = "What does Meridian own?".into();
    attest_oracle_spec(Some(other));
    let context = stored_consumed_context(
        &state,
        &cas_root.0,
        &attestor,
        "oracle-binding",
        &binding,
        None,
    )
    .await;
    attest_oracle_spec(None);

    let id = state
        .jobs
        .submit(
            state.clone(),
            TENANT.into(),
            INCARNATION.into(),
            JobActor::request(None),
            "oracle-binding",
            JobKind::ConstructEvaluate,
            json!({
                "space_type": SPACE,
                "eval": eval_spec(),
                "promotion_context": context,
            }),
        )
        .await
        .unwrap()
        .job
        .header
        .id;
    let finished = wait_terminal(&state, &id).await;
    assert_eq!(finished.status, JobStatus::Failed);
    let error = serde_json::to_string(&finished.error).unwrap();
    assert!(
        error.contains("promotion oracle artifact does not match"),
        "{error}"
    );
}
