//! Duplicate terminal records may differ only in archive metadata.
use super::*;

#[tokio::test]
async fn snapshot_frozen_bodies_agree_before_import_and_cleanup() {
    let store = Arc::new(NativeBackend::new());
    seed_raw(&*store).await;
    let state = AppState::new_shared(store.clone());
    let jobs = &state.jobs;
    let id = jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "snapshot-frozen",
            JobKind::ConstructEvaluate,
            eval_input("pharma"),
        )
        .await
        .unwrap()
        .job
        .id
        .clone();
    wait_terminal(&state, &id).await;
    wait_unscheduled(&state).await;
    let get = |collection| store.get_document(collection, &id);
    let body = get(JOB_BODIES_COLLECTION).await.unwrap().unwrap();
    let hot = join_body(get(JOBS_COLLECTION).await.unwrap().unwrap(), &body).unwrap();
    jobs.archive_terminal(
        "default",
        "default",
        JobActor::request(None),
        Some(u64::MAX),
        Some(10),
        None,
        false,
        None,
    )
    .await
    .unwrap();
    state
        .promotions
        .import_snapshot("default", "default", json!({"collections":{}}))
        .await
        .unwrap();
    let original = store.export_snapshot().await.unwrap();
    for field in ["input", "_execution"] {
        let mut bad = hot.clone();
        bad[field]["extra"] = json!("different");
        for detached in [false, true] {
            let mut snapshot =
                json!({"collections":{JOBS_COLLECTION:{"type":"document","documents":{&id:bad}}}});
            if detached {
                snapshot["collections"][JOB_BODIES_COLLECTION] =
                    json!({"type":"document","documents":{&id:body}});
            }
            let refused = state
                .promotions
                .import_snapshot("default", "default", snapshot)
                .await;
            assert!(
                matches!(refused, Err(CogniGraphError::DocumentConflict(_))),
                "{refused:?}"
            );
            assert_eq!(store.export_snapshot().await.unwrap(), original);
        }
        store.create_document(JOBS_COLLECTION, bad).await.unwrap();
        assert!(jobs.reconcile_fully("default", "default").await.is_err());
        assert!(get(JOBS_COLLECTION).await.unwrap().is_some());
        store.delete_document(JOBS_COLLECTION, &id).await.unwrap();
    }
    store.create_document(JOBS_COLLECTION, hot).await.unwrap();
    jobs.reconcile_fully("default", "default").await.unwrap();
    assert!(get(JOBS_COLLECTION).await.unwrap().is_none());
    assert_eq!(get(JOB_BODIES_COLLECTION).await.unwrap().unwrap(), body);
    jobs.shutdown().await;
}
