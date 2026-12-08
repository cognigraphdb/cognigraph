//! Custody restore of two evidence records of one tenant incarnation into one
//! CAS: the second bundle adds only the blobs the first did not, and a fresh
//! evaluation of each record's candidate then succeeds against the restored
//! CAS alone.

use std::collections::BTreeSet;

use cognigraph_artifacts::{create_bundle, restore_bundle};

use super::*;

const CUSTODY_BYTES: u64 = 1 << 31;

#[test]
fn two_evidence_records_restore_into_one_scope_and_both_evaluate() {
    lifecycle(flow);
}

async fn flow() {
    let source_root = TestArtifactCasRoot::new();
    let raw: Arc<dyn GraphBackend> = Arc::new(NativeBackend::new());
    raw.ensure_collection("facts", CollectionType::Edge)
        .await
        .unwrap();
    // The live graph holds the opposite result: a passing evaluation used
    // the verified graph bytes.
    raw.create_edge(
        "facts",
        json!({
            "_key": "custody-live-forbidden-only",
            "_from": "entities/meridian",
            "_to": "entities/compound-x",
            "relation_type": "OWNS",
            "space_id": SPACE,
            "evidence_chunk_id": "custody-live-forbidden-chunk",
        }),
    )
    .await
    .unwrap();
    let mut state = AppState::new_shared(raw.clone());
    state.artifact_cas = Some(Arc::new(
        LocalArtifactCas::open(&source_root.0, 1_u64 << 30).unwrap(),
    ));
    state.artifact_executable_digest = Some(current_executable_digest().await.unwrap());
    let manager = state.promotions.clone();
    let (policy_binding, promoter, root) = governed_policy_binding(&state).await;
    let attestor = register_test_governance_principal(
        &state,
        &root,
        KeyPurpose::ArtifactAttestor,
        Role::ArtifactAttestor,
        "custody-artifact-attestor-principal",
        "custody-artifact-attestor-user",
    )
    .await;

    let baseline = stored_consumed_context(
        &state,
        &source_root.0,
        &attestor,
        "custody-baseline",
        &policy_binding,
        None,
    )
    .await;
    let shared = baseline.artifact_attestations.clone().unwrap();
    let mut candidates = Vec::new();
    for label in ["custody-first", "custody-second"] {
        let context = stored_consumed_context(
            &state,
            &source_root.0,
            &attestor,
            label,
            &policy_binding,
            Some(&shared),
        )
        .await;
        candidates.push((label, context));
    }
    let baseline_original =
        submit_evaluation(&state, "custody-baseline-original", baseline.clone()).await;
    let baseline_replay = submit_evaluation(&state, "custody-baseline-replay", baseline).await;

    // One evidence record per candidate, against the same baseline runs.
    let mut plans = Vec::new();
    for (label, context) in &candidates {
        let candidate_original =
            submit_evaluation(&state, &format!("{label}-original"), context.clone()).await;
        let candidate_replay =
            submit_evaluation(&state, &format!("{label}-replay"), context.clone()).await;
        let evidence = manager
            .register_evidence(
                TENANT,
                INCARNATION,
                promoter_actor(&promoter),
                &format!("{label}-evidence"),
                RegisterEvidenceRequest {
                    candidate_original_job_id: candidate_original,
                    candidate_replay_job_id: candidate_replay,
                    baseline_original_job_id: baseline_original.clone(),
                    baseline_replay_job_id: baseline_replay.clone(),
                    expected_head_decision_id: None,
                },
            )
            .await
            .unwrap()
            .record;
        let plan = crate::artifact_custody::derive_recovery_plan(
            &manager,
            TENANT,
            INCARNATION,
            &evidence.id,
            CUSTODY_BYTES,
        )
        .await
        .unwrap();
        plans.push(plan);
    }
    let blob_set = |index: usize| -> BTreeSet<String> {
        plans[index]
            .blobs
            .iter()
            .map(|blob| blob.blob_digest.clone())
            .collect()
    };
    let (first_blobs, second_blobs) = (blob_set(0), blob_set(1));
    let overlap: BTreeSet<_> = first_blobs.intersection(&second_blobs).cloned().collect();
    let second_only: BTreeSet<_> = second_blobs.difference(&first_blobs).cloned().collect();
    assert_ne!(plans[0].evidence_id, plans[1].evidence_id);
    assert!(!overlap.is_empty(), "the records share baseline artifacts");
    assert!(!second_only.is_empty(), "each record has its own graph");
    assert!(first_blobs.difference(&second_blobs).next().is_some());

    let source = LocalArtifactCas::open(&source_root.0, CUSTODY_BYTES).unwrap();
    let bundles = tempfile::tempdir().unwrap();
    let mut backups = Vec::new();
    for (index, plan) in plans.iter().enumerate() {
        let path = bundles.path().join(format!("bundle-{index}"));
        backups.push((
            path.clone(),
            create_bundle(&source, plan, &path, CUSTODY_BYTES).unwrap(),
        ));
    }
    let restore = |index: usize, target: &Path| {
        restore_bundle(
            &backups[index].0,
            target,
            &plans[index].plan_digest,
            TENANT,
            INCARNATION,
            CUSTODY_BYTES,
        )
        .unwrap()
    };

    // Only the restored CAS serves the evaluations below.
    let restored_root = TestArtifactCasRoot::new();
    let first_receipt = restore(0, &restored_root.0);
    first_receipt
        .validate_against(&plans[0], &backups[0].1)
        .unwrap();
    assert_eq!(
        first_receipt.added_blob_digests,
        first_blobs.iter().cloned().collect::<Vec<_>>()
    );
    assert!(first_receipt.present_blob_digests.is_empty());
    fs::remove_dir_all(source_root.0.join("tenants")).unwrap();
    let mut restored_state = state.clone();
    restored_state.artifact_cas = Some(Arc::new(
        LocalArtifactCas::open(&restored_root.0, 1_u64 << 30).unwrap(),
    ));

    // Before its bundle is restored, the second record's graph is missing.
    let (second_label, second_context) = &candidates[1];
    let early = restored_state
        .jobs
        .submit(
            restored_state.clone(),
            TENANT.into(),
            INCARNATION.into(),
            JobActor::request(None),
            &format!("{second_label}-before-restore"),
            JobKind::ConstructEvaluate,
            json!({
                "space_type": SPACE,
                "eval": eval_spec(),
                "promotion_context": second_context,
            }),
        )
        .await
        .unwrap();
    let early = wait_terminal(&restored_state, &early.job.header.id).await;
    assert_eq!(early.status, JobStatus::Failed, "{:?}", early.result);

    let second_receipt = restore(1, &restored_root.0);
    second_receipt
        .validate_against(&plans[1], &backups[1].1)
        .unwrap();
    assert_eq!(
        second_receipt.added_blob_digests,
        second_only.into_iter().collect::<Vec<_>>()
    );
    assert_eq!(
        second_receipt.present_blob_digests,
        overlap.into_iter().collect::<Vec<_>>()
    );

    for (label, context) in candidates {
        let id = submit_evaluation(
            &restored_state,
            &format!("{label}-after-restore"),
            context.clone(),
        )
        .await;
        let job = restored_state
            .jobs
            .get(TENANT, INCARNATION, &id)
            .await
            .unwrap();
        let result = job.result.as_ref().unwrap();
        assert_eq!(result["recall"]["found"], 1, "{label}");
        assert_eq!(result["restraint"]["violations"], 0, "{label}");
        let receipt: crate::artifact_consumption::ArtifactConsumptionReceipt =
            serde_json::from_value(result["artifact_consumption"].clone()).unwrap();
        receipt.validate(&context).unwrap();
    }
    state.jobs.shutdown().await;
}
