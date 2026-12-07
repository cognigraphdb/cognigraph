//! Negation-forms governed derivation, end to end through durable evaluation
//! jobs.
//!
//! The same attested graph (empty: the supply sentence follows a contraction
//! written with a typographic apostrophe) reproduces only under the plans that
//! pin deriver version 3. The line-aware plans ground the sentence, so they
//! do not reproduce it, and their own receipts keep reproducing unchanged.

use super::*;

#[test]
fn negation_forms_plans_read_a_typographic_contraction_that_earlier_plans_ground() {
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
        "negation-forms-artifact-attestor-principal",
        "negation-forms-artifact-attestor-user",
    )
    .await;

    for prepare_from_raw in [true, false] {
        let generation = if prepare_from_raw { "m23" } else { "m22" };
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
            ReproducibleContextVariant::TypographicNegation {
                negation_forms: true,
            },
        )
        .await;
        let job_id = submit_evaluation(
            &state,
            &format!("{generation}-negation-forms-evaluation"),
            negation_forms.clone(),
        )
        .await;
        let job = state.jobs.get(TENANT, INCARNATION, &job_id).await.unwrap();
        let result = job.result.as_ref().unwrap();
        assert_eq!(result["recall"]["found"], 0, "{generation}");
        let receipt: crate::artifact_consumption::ArtifactConsumptionReceipt =
            serde_json::from_value(result["artifact_consumption"].clone()).unwrap();
        receipt.validate(&negation_forms).unwrap();
        let derivation = receipt.derivation.as_ref().unwrap();
        assert_eq!(derivation.deriver_version, "3", "{generation}");
        assert_eq!(derivation.fact_count, 0, "{generation}");
        match derivation.preparation.as_ref() {
            Some(preparation) => {
                assert!(prepare_from_raw);
                assert_eq!(preparation.preparer_version, "2");
            }
            None => assert!(!prepare_from_raw),
        }

        let line_aware = stored_reproducible_context_variant(
            &state,
            &cas_root.0,
            &attestor,
            &format!("{generation}-line-aware"),
            &policy_binding,
            None,
            false,
            prepare_from_raw,
            false,
            ReproducibleContextVariant::TypographicNegation {
                negation_forms: false,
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
                &format!("{generation}-line-aware-evaluation"),
                JobKind::ConstructEvaluate,
                json!({
                    "space_type": SPACE,
                    "eval": eval_spec(),
                    "promotion_context": line_aware,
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
