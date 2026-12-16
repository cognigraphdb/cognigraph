//! Duplicate terminal records may differ only in archive metadata.
use super::*;

async fn terminal() -> (Arc<NativeBackend>, AppState, String, Value, Value) {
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
    (store, state, id, hot, body)
}

#[tokio::test]
async fn split_request_body_conflicts_are_atomic() {
    let (store, state, id, hot, mut body) = terminal().await;
    body["_execution"]["extra"] = json!("different");
    for inline_first in [true, false] {
        let target = AppState::new_shared(Arc::new(NativeBackend::new()));
        let mut pair = [(JOBS_COLLECTION, &hot), (JOB_BODIES_COLLECTION, &body)];
        if !inline_first {
            pair.reverse();
        }
        for (index, (name, row)) in pair.into_iter().enumerate() {
            let result = target
                .promotions
                .import_snapshot(
                    "default",
                    "default",
                    json!({"collections":{(name):{"type":"document","documents":{&id:row}}}}),
                )
                .await;
            if index == 0 {
                result.unwrap()
            } else {
                assert!(
                    matches!(result, Err(CogniGraphError::DocumentConflict(_))),
                    "{result:?}"
                );
            }
        }
        target.jobs.shutdown().await;
    }
    state.jobs.shutdown().await;
    drop(store);
}

#[tokio::test]
async fn archive_retains_raw_execution() {
    let (store, state, id, mut hot, _) = terminal().await;
    hot["_execution"]["extra"] = json!("kept");
    store
        .delete_document(JOB_BODIES_COLLECTION, &id)
        .await
        .unwrap();
    store
        .replace_document(JOBS_COLLECTION, &id, hot.clone())
        .await
        .unwrap();
    state
        .jobs
        .archive_terminal(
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
    let body = store
        .get_document(JOB_BODIES_COLLECTION, &id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(body["_execution"], hot["_execution"]);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn snapshot_frozen_bodies_agree_before_import_and_cleanup() {
    let (store, state, id, hot, body) = terminal().await;
    let jobs = &state.jobs;
    let get = |collection| store.get_document(collection, &id);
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

/// A backup repairs the stored body of a finished job if it is missing or
/// does not parse, with or without the header. What the stored header says
/// about the input decides whether the body belongs to the job.
#[tokio::test]
async fn a_backup_repairs_a_missing_or_unreadable_body() {
    let (store, state, id, hot, body) = terminal().await;
    let get = |collection| store.get_document(collection, &id);
    let header = get(JOBS_COLLECTION).await.unwrap().unwrap();
    let import = |rows: Vec<(&'static str, Value)>| {
        let collections: serde_json::Map<String, Value> = rows
            .into_iter()
            .map(|(name, row)| {
                let rows = json!({"type": "document", "documents": {&id: row}});
                (name.to_string(), rows)
            })
            .collect();
        let snapshot = json!({"collections": collections});
        let manager = state.promotions.clone();
        async move {
            manager
                .import_snapshot("default", "default", snapshot)
                .await
        }
    };
    // The first import creates the empty control collections.
    import(Vec::new()).await.unwrap();
    let mut foreign = body.clone();
    foreign["input"]["eval"]["space_id"] = json!("another");
    let mut joined_foreign = hot.clone();
    joined_foreign["input"] = foreign["input"].clone();
    for unreadable in [false, true] {
        let damage = async || {
            let _ = store.delete_document(JOB_BODIES_COLLECTION, &id).await;
            if unreadable {
                let mut damaged = body.clone();
                damaged["_execution"] = json!("garbage");
                store
                    .create_document(JOB_BODIES_COLLECTION, damaged)
                    .await
                    .unwrap();
            }
        };
        for rows in [
            vec![
                (JOBS_COLLECTION, header.clone()),
                (JOB_BODIES_COLLECTION, foreign.clone()),
            ],
            vec![(JOB_BODIES_COLLECTION, foreign.clone())],
            vec![(JOBS_COLLECTION, joined_foreign.clone())],
        ] {
            damage().await;
            let before = store.export_snapshot().await.unwrap();
            let refused = import(rows).await;
            assert!(
                matches!(&refused, Err(CogniGraphError::DocumentConflict(message))
                    if message.contains(&id)),
                "{refused:?}"
            );
            assert_eq!(store.export_snapshot().await.unwrap(), before);
        }
        for rows in [
            vec![
                (JOBS_COLLECTION, header.clone()),
                (JOB_BODIES_COLLECTION, body.clone()),
            ],
            vec![(JOB_BODIES_COLLECTION, body.clone())],
        ] {
            damage().await;
            assert!(state.jobs.get("default", "default", &id).await.is_err());
            import(rows).await.unwrap();
            assert!(same_frozen_body(
                &get(JOB_BODIES_COLLECTION).await.unwrap().unwrap(),
                &body
            ));
            let job = state.jobs.get("default", "default", &id).await.unwrap();
            assert_eq!(job.public_value()["input"], body["input"]);
        }
    }
    state.jobs.shutdown().await;
}
