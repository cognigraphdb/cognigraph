//! Recovery checks that require a complete promotion history or an M21 job.
use super::*;

pub(super) async fn retry(state: &AppState, raw: &Arc<dyn GraphBackend>, head_key: &str) {
    // A shared retry already repaired the projection. Report that pass.
    let mut retry = state.clone();
    let auth = Arc::new(
        cognigraph_auth::AuthProvider::new(Arc::new(NativeBackend::new()))
            .await
            .unwrap(),
    );
    let root = auth
        .create_user(
            "retry-admin",
            "retry-password",
            cognigraph_auth::Role::Admin,
        )
        .await
        .unwrap();
    retry.auth = Some(auth);
    let broken = scoped_key(TENANT, INCARNATION, "d", "broken");
    raw.create_document(DECISIONS_COLLECTION, json!({"_key":broken,"bad":true}))
        .await
        .unwrap();
    crate::tenancy::recover_at_startup(&retry).await.unwrap();
    assert_eq!(retry.tenant_recovery.failed(), [TENANT]);
    raw.delete_document(DECISIONS_COLLECTION, &broken)
        .await
        .unwrap();
    raw.delete_document(HEADS_COLLECTION, head_key)
        .await
        .unwrap();
    for count in [1, 0] {
        let reply = Box::pin(crate::routes::promotions::recover(
            axum::extract::State(retry.clone()),
            Some(axum::Extension(root.clone())),
        ))
        .await
        .unwrap();
        assert_eq!(reply.0["repaired_heads"], count);
        assert!(
            raw.get_document(HEADS_COLLECTION, head_key)
                .await
                .unwrap()
                .is_some()
        );
    }
}

pub(super) async fn snapshot(
    state: &AppState,
    raw: &Arc<dyn GraphBackend>,
    candidate_job: &JobRecord,
) {
    let candidate_original = candidate_job.id.clone();
    let manager = &state.promotions;
    manager.ensure_repository(TENANT).await.unwrap();
    let original = raw.export_snapshot().await.unwrap();
    let mut mismatch = json!({"collections":{
        JOB_ARCHIVE_COLLECTION:original["collections"][JOB_ARCHIVE_COLLECTION],
        crate::jobs::JOB_BODIES_COLLECTION:original["collections"][crate::jobs::JOB_BODIES_COLLECTION]
    }});
    mismatch["collections"][JOB_ARCHIVE_COLLECTION]["documents"][&candidate_original]["input_digest"] =
        json!("0".repeat(64));
    let refused = manager
        .import_snapshot(TENANT, INCARNATION, mismatch.clone())
        .await;
    assert!(
        matches!(refused, Err(CogniGraphError::DocumentConflict(_))),
        "{refused:?}"
    );
    state.jobs.health().unwrap();
    assert_eq!(raw.export_snapshot().await.unwrap(), original);

    let store = Arc::new(NativeBackend::new());
    let unhealthy = AppState::new_shared(store.clone());
    let mut stored = candidate_job.clone();
    stored.header.input_digest = "1".repeat(64);
    let mut doc = serde_json::to_value(stored).unwrap();
    doc["_key"] = json!(candidate_original);
    store
        .ensure_collection(JOBS_COLLECTION, CollectionType::Document)
        .await
        .unwrap();
    store.create_document(JOBS_COLLECTION, doc).await.unwrap();
    assert!(
        unhealthy
            .jobs
            .promotion_evaluation_source(TENANT, INCARNATION, &candidate_original)
            .await
            .is_err()
    );
    let diagnostic = unhealthy.jobs.health().unwrap_err();
    assert!(diagnostic.contains("input digest mismatch"));
    let rejected = unhealthy
        .promotions
        .import_snapshot(TENANT, INCARNATION, mismatch)
        .await;
    assert!(
        matches!(rejected, Err(CogniGraphError::DocumentConflict(_))),
        "{rejected:?}"
    );
    assert_eq!(unhealthy.jobs.health().unwrap_err(), diagnostic);
    assert!(matches!(
        unhealthy
            .jobs
            .resume_and_recover(unhealthy.clone(), TENANT.into(), INCARNATION.into())
            .await,
        Err(CogniGraphError::DocumentConflict(_))
    ));
    unhealthy.jobs.shutdown().await;

    let mut tampered_import = raw.export_snapshot().await.unwrap();
    tampered_import
        .pointer_mut(&format!("/collections/{JOB_ARCHIVE_COLLECTION}/documents"))
        .and_then(Value::as_object_mut)
        .unwrap()
        .get_mut(&candidate_original)
        .unwrap()["result"]["recall"]["found"] = json!(0);
    tampered_import["collections"]["m21_unreferenced_job_should_not_apply"] = json!({
        "type": "document",
        "documents": {"marker": {"_key": "marker", "value": 1}}
    });
    assert!(
        manager
            .import_snapshot(TENANT, INCARNATION, tampered_import.clone())
            .await
            .is_err()
    );
    assert!(
        raw.export_snapshot()
            .await
            .unwrap()
            .pointer("/collections/m21_unreferenced_job_should_not_apply/documents/marker")
            .is_none()
    );

    let mut divergent_duplicate = raw.export_snapshot().await.unwrap();
    if divergent_duplicate
        .pointer(&format!("/collections/{JOBS_COLLECTION}"))
        .is_none()
    {
        divergent_duplicate["collections"][JOBS_COLLECTION] =
            json!({"type": "document", "documents": {}});
    }
    let mut divergent_hot = serde_json::to_value(candidate_job).unwrap();
    divergent_hot["finished_at_ms"] =
        json!(candidate_job.finished_at_ms.unwrap().saturating_add(1));
    divergent_duplicate
        .pointer_mut(&format!("/collections/{JOBS_COLLECTION}/documents"))
        .and_then(Value::as_object_mut)
        .unwrap()
        .insert(candidate_original.clone(), divergent_hot);
    divergent_duplicate["collections"]["m21_duplicate_job_should_not_apply"] = json!({
        "type": "document",
        "documents": {"marker": {"_key": "marker", "value": 1}}
    });
    assert!(
        manager
            .import_snapshot(TENANT, INCARNATION, divergent_duplicate.clone())
            .await
            .is_err()
    );
    assert!(
        raw.export_snapshot()
            .await
            .unwrap()
            .pointer("/collections/m21_duplicate_job_should_not_apply/documents/marker")
            .is_none()
    );
}
