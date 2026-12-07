//! Attested candidate or graph bytes that parse to the right value but are
//! not its canonical JSON are refused by verified evaluation: the job fails
//! naming the artifact and stores no result, so no receipt records a digest
//! of bytes that were never proven canonical.

use super::*;

#[test]
fn a_candidate_whose_bytes_are_not_canonical_is_refused() {
    lifecycle(|| {
        refused(
            ArtifactEncoding::UnsortedCandidate,
            "construction candidate artifact bytes are not exact canonical JSON",
        )
    });
}

#[test]
fn a_graph_whose_bytes_are_not_canonical_is_refused() {
    lifecycle(|| {
        refused(
            ArtifactEncoding::PrettyGraph,
            "reproducible evaluation graph artifact bytes are not exact canonical JSON",
        )
    });
}

#[test]
fn the_same_artifacts_in_canonical_bytes_are_accepted() {
    lifecycle(|| async {
        let (_cas_root, state, context) = context(ArtifactEncoding::Canonical).await;
        let id = submit_evaluation(&state, "canonical-artifacts", context).await;
        let job = state.jobs.get(TENANT, INCARNATION, &id).await.unwrap();
        assert!(job.header.result.unwrap()["artifact_consumption"]["derivation"].is_object());
        state.jobs.shutdown().await;
    });
}

/// The CAS root is returned so its directory outlives the job and is
/// removed when the test drops it.
async fn context(encoding: ArtifactEncoding) -> (TestArtifactCasRoot, AppState, PromotionContext) {
    let cas_root = TestArtifactCasRoot::new();
    let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
    raw.ensure_collection("facts", CollectionType::Edge)
        .await
        .unwrap();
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
        "encoding-attestor-principal",
        "encoding-attestor-user",
    )
    .await;
    let context = stored_reproducible_context_encoded(
        &state,
        &cas_root.0,
        &attestor,
        "encoding",
        &binding,
        None,
        false,
        false,
        false,
        ReproducibleContextVariant::Supply,
        encoding,
    )
    .await;
    (cas_root, state, context)
}

async fn refused(encoding: ArtifactEncoding, error: &str) {
    let (_cas_root, state, context) = context(encoding).await;
    let submitted = state
        .jobs
        .submit(
            state.clone(),
            TENANT.into(),
            INCARNATION.into(),
            JobActor::request(None),
            "non-canonical-artifact",
            JobKind::ConstructEvaluate,
            json!({
                "space_type": SPACE,
                "eval": eval_spec(),
                "promotion_context": context,
            }),
        )
        .await
        .unwrap();
    let job = wait_terminal(&state, &submitted.job.id).await;
    assert_eq!(job.status, JobStatus::Failed, "{encoding:?}");
    assert!(
        job.result.is_none(),
        "{encoding:?}: a refused job stores no receipt"
    );
    let message = job.error.as_ref().unwrap().to_string();
    assert!(message.contains(error), "{encoding:?}: {message}");
    state.jobs.shutdown().await;
}
