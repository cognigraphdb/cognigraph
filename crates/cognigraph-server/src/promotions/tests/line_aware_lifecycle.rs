//! Line-aware governed derivation, end to end through durable evaluation jobs.
//!
//! The same attested graph (one SUPPLIES fact under a negated heading and a
//! blank line) reproduces only under the line-aware plans; the pinned version
//! 1 plans still derive nothing from it, so their receipts keep reproducing.

use super::*;

#[test]
fn line_aware_plans_ground_past_a_negated_heading_that_version_one_suppresses() {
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
        "line-aware-artifact-attestor-principal",
        "line-aware-artifact-attestor-user",
    )
    .await;

    for prepare_from_raw in [true, false] {
        let generation = if prepare_from_raw { "m23" } else { "m22" };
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
            ReproducibleContextVariant::NegatedHeading { line_aware: true },
        )
        .await;
        let job_id = submit_evaluation(
            &state,
            &format!("{generation}-line-aware-evaluation"),
            line_aware.clone(),
        )
        .await;
        let job = state.jobs.get(TENANT, INCARNATION, &job_id).await.unwrap();
        let result = job.result.as_ref().unwrap();
        assert_eq!(result["recall"]["found"], 1, "{generation}");
        let receipt: crate::artifact_consumption::ArtifactConsumptionReceipt =
            serde_json::from_value(result["artifact_consumption"].clone()).unwrap();
        receipt.validate(&line_aware).unwrap();
        let derivation = receipt.derivation.as_ref().unwrap();
        assert_eq!(derivation.deriver_version, "2", "{generation}");
        assert_eq!(derivation.fact_count, 1, "{generation}");
        assert_eq!(derivation.facts[0].relation, "SUPPLIES");
        match derivation.preparation.as_ref() {
            Some(preparation) => {
                assert!(prepare_from_raw);
                assert_eq!(preparation.preparer_version, "2");
            }
            None => assert!(!prepare_from_raw),
        }

        let pinned_v1 = stored_reproducible_context_variant(
            &state,
            &cas_root.0,
            &attestor,
            &format!("{generation}-pinned-v1"),
            &policy_binding,
            None,
            false,
            prepare_from_raw,
            false,
            ReproducibleContextVariant::NegatedHeading { line_aware: false },
        )
        .await;
        let submitted = state
            .jobs
            .submit(
                state.clone(),
                TENANT.into(),
                INCARNATION.into(),
                JobActor::request(None),
                &format!("{generation}-pinned-v1-evaluation"),
                JobKind::ConstructEvaluate,
                json!({
                    "space_type": SPACE,
                    "eval": eval_spec(),
                    "promotion_context": pinned_v1,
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
