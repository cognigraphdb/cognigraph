//! Word-bounded governed derivation, end to end through durable evaluation
//! jobs.
//!
//! The same attested graph (empty: the template rule's source name sits
//! inside a longer word) reproduces only under the plans that pin deriver
//! version 4. The negation-forms plans ground the embedded name, so they do
//! not reproduce it, and their own receipts keep reproducing unchanged.

use super::*;

#[test]
fn word_bounded_plans_refuse_an_embedded_surface_that_earlier_plans_ground() {
    lifecycle(flow);
}

async fn flow() {
    let cas_root = TestArtifactCasRoot::new();
    let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
    let mut state = AppState::new_shared(raw.clone());
    state.artifact_cas = Some(Arc::new(
        LocalArtifactCas::open(&cas_root.0, 1_u64 << 30).unwrap(),
    ));
    state.artifact_executable_digest = Some(current_executable_digest().await.unwrap());
    let (policy_binding, _promoter, root) = governed_policy_binding(&state).await;
    let attestor = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::ArtifactAttestor,
        Role::ArtifactAttestor,
        "word-bounded-artifact-attestor-principal",
        "word-bounded-artifact-attestor-user",
    )
    .await;

    for prepare_from_raw in [true, false] {
        let generation = if prepare_from_raw { "m23" } else { "m22" };
        let word_bounded = stored_reproducible_context_variant(
            &state,
            &cas_root.0,
            &attestor,
            &format!("{generation}-word-bounded"),
            &policy_binding,
            None,
            false,
            prepare_from_raw,
            false,
            ReproducibleContextVariant::EmbeddedSurface { word_bounded: true },
        )
        .await;
        let job_id = submit_evaluation(
            &state,
            &format!("{generation}-word-bounded-evaluation"),
            word_bounded.clone(),
        )
        .await;
        let job = state.jobs.get(TENANT, INCARNATION, &job_id).await.unwrap();
        let result = job.result.as_ref().unwrap();
        assert_eq!(result["recall"]["found"], 0, "{generation}");
        let receipt: crate::artifact_consumption::ArtifactConsumptionReceipt =
            serde_json::from_value(result["artifact_consumption"].clone()).unwrap();
        receipt.validate(&word_bounded).unwrap();
        let derivation = receipt.derivation.as_ref().unwrap();
        assert_eq!(derivation.deriver_version, "4", "{generation}");
        assert_eq!(derivation.fact_count, 0, "{generation}");
        match derivation.preparation.as_ref() {
            Some(preparation) => {
                assert!(prepare_from_raw);
                assert_eq!(preparation.preparer_version, "2");
            }
            None => assert!(!prepare_from_raw),
        }

        let negation_forms = stored_reproducible_context_variant(
            &state,
            &cas_root.0,
            &attestor,
            &format!("{generation}-negation-forms"),
            &policy_binding,
            None,
            false,
            prepare_from_raw,
            false,
            ReproducibleContextVariant::EmbeddedSurface {
                word_bounded: false,
            },
        )
        .await;
        let submitted = state
            .jobs
            .submit(
                state.clone(),
                TENANT.into(),
                INCARNATION.into(),
                JobActor::request(None),
                &format!("{generation}-negation-forms-evaluation"),
                JobKind::ConstructEvaluate,
                json!({
                    "space_type": SPACE,
                    "eval": eval_spec(),
                    "promotion_context": negation_forms,
                }),
            )
            .await
            .unwrap();
        let failed = wait_terminal(&state, &submitted.job.id).await;
        assert_eq!(failed.status, JobStatus::Failed, "{generation}");
        assert!(failed.result.is_none());
        assert!(
            failed
                .error
                .as_ref()
                .unwrap()
                .to_string()
                .contains("attested graph does not exactly reproduce"),
            "{generation}: {:?}",
            failed.error
        );
    }
    state.jobs.shutdown().await;
}
