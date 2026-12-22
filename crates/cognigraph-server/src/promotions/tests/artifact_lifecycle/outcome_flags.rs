//! Outcome fields in pre-receipt results are optional claims about the counts.
use super::*;

pub(super) async fn check(
    state: &AppState,
    raw: &dyn GraphBackend,
    promoter: &TestGovernancePrincipal,
    request: &RegisterEvidenceRequest,
    context: &PromotionContext,
) {
    let manager = &state.promotions;
    let jobs = crate::jobs::JOBS_COLLECTION;
    let read = |id| raw.get_document(jobs, id);
    let original = &request.candidate_original_job_id;
    let replay = &request.candidate_replay_job_id;
    let first = read(original).await.unwrap().unwrap();
    let second = read(replay).await.unwrap().unwrap();
    let register = |key, bundle| {
        manager.register_evidence(TENANT, INCARNATION, promoter_actor(promoter), key, bundle)
    };
    let evidence = || raw.list_documents(EVIDENCE_COLLECTION, None, None);
    manager.operator_status(TENANT, INCARNATION).await.unwrap();
    let before = evidence().await.unwrap();

    for (field, value, both) in [
        ("recall_ok", json!(false), true),
        ("restraint_ok", json!(false), true),
        ("recall_ok", json!(false), false),
        ("restraint_ok", Value::Null, false),
        ("recall_ok", json!("true"), true),
    ] {
        for (id, row) in [(original, &first), (replay, &second)] {
            if !both && id == original {
                continue;
            }
            let mut changed = row.clone();
            assert_eq!(changed["result"][field], true);
            changed["result"][field] = value.clone();
            raw.replace_document(jobs, id, changed).await.unwrap();
        }
        let refused = register("invalid-outcome", request.clone()).await;
        assert!(
            matches!(refused, Err(CogniGraphError::DocumentConflict(_))),
            "{field}={value}"
        );
        assert_eq!(before, evidence().await.unwrap());
        assert!(manager.ensure_mutations_healthy(TENANT).is_err());
        manager.ensure_mutations_healthy("another").unwrap();
        let report = manager.operator_status(TENANT, INCARNATION).await.unwrap();
        assert_eq!(report["healthy"], false);
        raw.replace_document(jobs, original, first.clone())
            .await
            .unwrap();
        raw.replace_document(jobs, replay, second.clone())
            .await
            .unwrap();
        manager.recover_tenant(TENANT, INCARNATION).await.unwrap();
        manager.ensure_mutations_healthy(TENANT).unwrap();
    }

    // Projection must not synthesize missing keys or change historical digests.
    let mut historical = first.clone();
    for field in ["recall_ok", "restraint_ok"] {
        historical["result"].as_object_mut().unwrap().remove(field);
        raw.replace_document(jobs, original, historical.clone())
            .await
            .unwrap();
        let source = state
            .jobs
            .promotion_evaluation_source(TENANT, INCARNATION, original)
            .await
            .unwrap();
        assert_eq!(
            source.result_digest,
            canonical_digest(&historical["result"]).unwrap()
        );
    }
    raw.replace_document(jobs, original, first).await.unwrap();

    // A real forbidden fact should lead to failed gates, not damaged evidence.
    raw.create_edge(
        "facts",
        json!({
            "_key":"m20-forbidden","_from":"entities/meridian","_to":"entities/compound-x",
            "relation_type":"OWNS","space_id":SPACE,"evidence_chunk_id":"m20-chunk-2"
        }),
    )
    .await
    .unwrap();
    let failed = RegisterEvidenceRequest {
        candidate_original_job_id: submit_evaluation(
            state,
            "m20-failing-original",
            context.clone(),
        )
        .await,
        candidate_replay_job_id: submit_evaluation(state, "m20-failing-replay", context.clone())
            .await,
        ..request.clone()
    };
    let failed_row = read(&failed.candidate_original_job_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(failed_row["result"]["restraint_ok"], false);
    assert_eq!(failed_row["result"]["restraint"]["violations"], 1);
    let mut changed = failed_row.clone();
    changed["result"]["restraint_ok"] = json!(true);
    raw.replace_document(jobs, &failed.candidate_original_job_id, changed)
        .await
        .unwrap();
    assert!(matches!(
        register("false-pass", failed.clone()).await,
        Err(CogniGraphError::DocumentConflict(_))
    ));
    assert_eq!(before, evidence().await.unwrap());
    raw.replace_document(jobs, &failed.candidate_original_job_id, failed_row)
        .await
        .unwrap();
    manager.recover_tenant(TENANT, INCARNATION).await.unwrap();
    let record = register("measured-failure", failed).await.unwrap().record;
    assert!(!record.gates.overall_passed);
    assert_eq!(evidence().await.unwrap().len(), before.len() + 1);
    manager.ensure_mutations_healthy(TENANT).unwrap();
}
