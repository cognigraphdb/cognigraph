//! Registration checks for a verified job before any evidence references it.

use super::*;

pub(super) async fn check(
    raw: &dyn GraphBackend,
    manager: &PromotionManager,
    promoter: &TestGovernancePrincipal,
    bundle: &RegisterEvidenceRequest,
) {
    let candidate_original = &bundle.candidate_original_job_id;
    use axum::response::IntoResponse;
    let code = |e| crate::error::AppError(e).into_response().status().as_u16();
    let jobs = crate::jobs::JOBS_COLLECTION;
    let original = raw
        .get_document(jobs, candidate_original)
        .await
        .unwrap()
        .unwrap();

    manager.operator_status(TENANT, INCARNATION).await.unwrap();
    let before = raw
        .list_documents(EVIDENCE_COLLECTION, None, None)
        .await
        .unwrap();
    for (case, field, value, blocks) in [
        (
            "scope",
            "/result/artifact_consumption/tenant_incarnation",
            json!("different"),
            false,
        ),
        (
            "malformed",
            "/result/artifact_consumption",
            json!(null),
            false,
        ),
        (
            "timestamp",
            "/result/artifact_consumption/started_at_ms",
            json!(0),
            true,
        ),
        ("score-shape", "/result/recall/found", json!("bad"), true),
        ("result", "/result/recall/found", json!(0), true),
    ] {
        let mut changed = original.clone();
        *changed.pointer_mut(field).unwrap() = value;
        raw.replace_document(jobs, candidate_original, changed)
            .await
            .unwrap();
        let refused = manager
            .register_evidence(
                TENANT,
                INCARNATION,
                promoter_actor(promoter),
                case,
                bundle.clone(),
            )
            .await;
        assert_eq!(code(refused.map(|_| ()).unwrap_err()), 409, "{case}");
        assert_eq!(manager.health().is_err(), blocks, "{case}");
        for phase in ["before-status", "after-status"] {
            if phase == "after-status" {
                let report = manager.operator_status(TENANT, INCARNATION).await.unwrap();
                assert_eq!(report["healthy"], !blocks, "{case}");
                assert_eq!(report["health_error"].is_string(), blocks, "{case}");
            }
            let mut missing = bundle.clone();
            missing.candidate_original_job_id = "d".repeat(64);
            let next = manager
                .register_evidence(
                    TENANT,
                    INCARNATION,
                    promoter_actor(promoter),
                    phase,
                    missing,
                )
                .await;
            assert_eq!(
                code(next.map(|_| ()).unwrap_err()),
                if blocks { 503 } else { 404 },
                "{case} {phase}"
            );
        }
        assert_eq!(
            raw.list_documents(EVIDENCE_COLLECTION, None, None)
                .await
                .unwrap(),
            before
        );
        raw.replace_document(jobs, candidate_original, original.clone())
            .await
            .unwrap();
        manager.recover_tenant(TENANT, INCARNATION).await.unwrap();
        manager.health().unwrap();
    }
}
