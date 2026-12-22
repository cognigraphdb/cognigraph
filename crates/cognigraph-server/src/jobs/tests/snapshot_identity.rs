//! A restore must preserve replay identity and the admitted amount of side-view work.
use super::*;

pub(super) async fn target(id: &str) -> (Arc<NativeBackend>, AppState) {
    let store = Arc::new(NativeBackend::new());
    let state = AppState::new_shared(store.clone());
    import(&state, id, &[]).await.unwrap();
    (store, state)
}

#[tokio::test]
async fn a_restored_header_must_belong_to_its_submission_key() {
    let (_, source, id, header, body) = failed_ingest().await;
    source.jobs.shutdown().await;
    let (store, state) = target(&id).await;
    let mut other = header.clone();
    other["idempotency_key_hash"] = json!(digest_bytes(b"other"));
    let bad = join_body(other.clone(), &body).unwrap();
    for rows in [
        vec![(JOBS_COLLECTION, &bad)],
        vec![(JOBS_COLLECTION, &other), (JOB_BODIES_COLLECTION, &body)],
    ] {
        let error = refuse(&store, &state, &id, &rows).await;
        assert!(matches!(error, CogniGraphError::DocumentConflict(_)));
    }
    import(&state, &id, &[(JOB_BODIES_COLLECTION, &body)])
        .await
        .unwrap();
    refuse(&store, &state, &id, &[(JOBS_COLLECTION, &other)]).await;
    import(&state, &id, &[(JOBS_COLLECTION, &header)])
        .await
        .unwrap();
    assert!(replay(&state).await.unwrap().replayed);
    state.jobs.shutdown().await;
}

// Start from an admitted identity and keep its submission key. The source
// collection need not exist on the target or have the same contents today.
async fn sideviews() -> (String, Value, Value) {
    let (_, source, id, mut header, mut body) = failed_ingest().await;
    source.jobs.shutdown().await;
    header["kind"] = json!(JobKind::SideviewsGenerate);
    header["progress"]["facts_grounded"] = json!(0);
    header["progress"]["total"] = json!(2);
    header["progress"]["completed"] = json!(1);
    body["input"] = json!({"collection":"notes"});
    body["_execution"] = json!({"kind":"sideviews_generate","collection":"notes",
      "text_field":"text","count":12,"keys":["é","e\u{301}"],"batch_size":1,"regenerate":false});
    header["input_digest"] =
        json!(digest_json(&json!({"kind":header["kind"],"input":body["input"]})).unwrap());
    (id, header, body)
}

#[tokio::test]
async fn repeated_sideview_keys_are_refused_even_before_a_header_arrives() {
    let (id, header, body) = sideviews().await;
    let (store, state) = target(&id).await;
    let mut duplicate = body.clone();
    duplicate["_execution"]["keys"] = json!(["A", "B", "A"]);
    let error = refuse(&store, &state, &id, &[(JOB_BODIES_COLLECTION, &duplicate)]).await;
    assert!(matches!(error, CogniGraphError::ValidationError(_)));
    duplicate["_execution"]["keys"] = json!(["A", "A"]);
    let inline = join_body(header.clone(), &duplicate).unwrap();
    refuse(&store, &state, &id, &[(JOBS_COLLECTION, &inline)]).await;
    import(&state, &id, &[(JOB_BODIES_COLLECTION, &body)])
        .await
        .unwrap();
    import(&state, &id, &[(JOBS_COLLECTION, &header)])
        .await
        .unwrap();
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn sideview_progress_is_bound_to_the_frozen_keys() {
    let (id, header, body) = sideviews().await;
    let (store, state) = target(&id).await;
    let mut empty = body.clone();
    empty["_execution"]["keys"] = json!([]);
    let error = refuse(
        &store,
        &state,
        &id,
        &[(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, &empty)],
    )
    .await;
    assert!(matches!(error, CogniGraphError::DocumentConflict(_)));
    let mut changed = header.clone();
    changed["progress"]["completed"] = json!(3);
    refuse(
        &store,
        &state,
        &id,
        &[(JOBS_COLLECTION, &changed), (JOB_BODIES_COLLECTION, &body)],
    )
    .await;
    // The total alone, with a cursor that fits either total.
    let mut total = header.clone();
    total["progress"]["total"] = json!(3);
    let error = refuse(
        &store,
        &state,
        &id,
        &[(JOBS_COLLECTION, &total), (JOB_BODIES_COLLECTION, &body)],
    )
    .await;
    assert!(matches!(error, CogniGraphError::DocumentConflict(_)));
    import(&state, &id, &[(JOB_BODIES_COLLECTION, &empty)])
        .await
        .unwrap();
    refuse(&store, &state, &id, &[(JOBS_COLLECTION, &header)]).await;
    changed["progress"]["completed"] = json!(0);
    changed["progress"]["total"] = json!(0);
    import(&state, &id, &[(JOBS_COLLECTION, &changed)])
        .await
        .unwrap();
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_repair_must_also_match_the_retained_sideview_header() {
    let (id, header, body) = sideviews().await;
    let (store, state) = target(&id).await;
    import(
        &state,
        &id,
        &[(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, &body)],
    )
    .await
    .unwrap();
    store
        .delete_document(JOB_BODIES_COLLECTION, &id)
        .await
        .unwrap();
    let mut empty = body.clone();
    empty["_execution"]["keys"] = json!([]);
    let mut other = header.clone();
    other["progress"]["completed"] = json!(0);
    other["progress"]["total"] = json!(0);
    refuse(&store, &state, &id, &[(JOB_BODIES_COLLECTION, &empty)]).await;
    refuse(
        &store,
        &state,
        &id,
        &[(JOBS_COLLECTION, &other), (JOB_BODIES_COLLECTION, &empty)],
    )
    .await;
    import(&state, &id, &[(JOB_BODIES_COLLECTION, &body)])
        .await
        .unwrap();
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_consistent_id_does_not_make_an_impossible_key_hash_valid() {
    let (_, source, _, mut header, mut body) = failed_ingest().await;
    source.jobs.shutdown().await;
    for hash in ["a".repeat(63), "G".repeat(64), "A".repeat(64)] {
        let id = digest_bytes(format!("default\0default\0{hash}").as_bytes());
        header["idempotency_key_hash"] = json!(hash);
        header["id"] = json!(id);
        for (row, collection) in [
            (&mut header, JOBS_COLLECTION),
            (&mut body, JOB_BODIES_COLLECTION),
        ] {
            row["_key"] = json!(id);
            row["_id"] = json!(format!("{collection}/{id}"));
        }
        let (store, state) = target(&id).await;
        let err = refuse(
            &store,
            &state,
            &id,
            &[(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, &body)],
        )
        .await;
        assert!(matches!(err, CogniGraphError::DocumentConflict(_)));
        state.jobs.shutdown().await;
    }
}

#[tokio::test]
async fn an_old_mixed_backup_cannot_resume_or_retry_sideview_work() {
    let (id, header, mut body) = sideviews().await;
    let (store, state) = target(&id).await;
    import(
        &state,
        &id,
        &[(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, &body)],
    )
    .await
    .unwrap();
    state.jobs.ensure_repository("default").await.unwrap();
    for keys in [json!([]), json!(["A", "A"])] {
        body["_execution"]["keys"] = keys;
        store
            .replace_document(JOB_BODIES_COLLECTION, &id, body.clone())
            .await
            .unwrap();
        let job = state.jobs.get_raw("default", &id).await.unwrap().unwrap();
        assert!(matches!(
            state
                .jobs
                .validate_recoverable_job("default", "default", &job),
            Err(CogniGraphError::DocumentConflict(_))
        ));
        let before = store.export_snapshot().await.unwrap();
        for mode in [RetryMode::Resume, RetryMode::Restart] {
            let retry = state
                .jobs
                .retry(
                    state.clone(),
                    "default",
                    "default",
                    &id,
                    JobActor::request(None),
                    "side-retry",
                    mode,
                    None,
                )
                .await;
            assert!(matches!(retry, Err(CogniGraphError::DocumentConflict(_))));
        }
        assert_eq!(before, store.export_snapshot().await.unwrap());
    }
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn ingest_checkpoint_must_fit_the_frozen_chunks() {
    let (_, source, id, header, body) = failed_ingest().await;
    source.jobs.shutdown().await;
    let (store, state) = target(&id).await;
    let n = body["input"]["chunks"].as_array().unwrap().len();
    for (completed, total) in [(n + 1, n), (0, n + 1), (0, 0)] {
        let mut bad = header.clone();
        bad["progress"]["completed"] = json!(completed);
        bad["progress"]["total"] = json!(total);
        // Leave the total as the only fault of a job that has not started.
        if completed == 0 {
            bad["progress"]["facts_grounded"] = json!(0);
        }
        let inline = join_body(bad.clone(), &body).unwrap();
        for rows in [
            vec![(JOBS_COLLECTION, &inline)],
            vec![(JOBS_COLLECTION, &bad), (JOB_BODIES_COLLECTION, &body)],
        ] {
            let error = refuse(&store, &state, &id, &rows).await;
            assert!(matches!(error, CogniGraphError::DocumentConflict(_)));
        }
    }
    for completed in [0, n] {
        let mut valid = header.clone();
        valid["progress"]["completed"] = json!(completed);
        if completed == 0 {
            valid["progress"]["facts_grounded"] = json!(0);
        }
        import(
            &state,
            &id,
            &[(JOBS_COLLECTION, &valid), (JOB_BODIES_COLLECTION, &body)],
        )
        .await
        .unwrap();
    }
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_stored_ingest_overrun_cannot_skip_a_resume() {
    let (store, state, id, mut header, _) = failed_ingest().await;
    header["progress"]["completed"] = json!(header["progress"]["total"].as_u64().unwrap() + 1);
    store
        .replace_document(JOBS_COLLECTION, &id, header)
        .await
        .unwrap();
    let job = state.jobs.get_raw("default", &id).await.unwrap().unwrap();
    let before = store.export_snapshot().await.unwrap();
    let retry = state
        .jobs
        .retry(
            state.clone(),
            "default",
            "default",
            &id,
            JobActor::request(None),
            "bad-progress",
            RetryMode::Resume,
            None,
        )
        .await;
    assert!(matches!(retry, Err(CogniGraphError::DocumentConflict(_))));
    assert!(matches!(
        state
            .jobs
            .validate_recoverable_job("default", "default", &job),
        Err(CogniGraphError::DocumentConflict(_))
    ));
    assert_eq!(before, store.export_snapshot().await.unwrap());
    let mut empty = job;
    empty.progress.completed = 0;
    empty.progress.total = 0;
    let JobPayload::Ingest { chunks, .. } = &mut Arc::make_mut(&mut empty.body).payload else {
        unreachable!()
    };
    chunks.clear();
    // Refused before its progress is read: the input still has its chunks.
    assert!(matches!(
        state.jobs.validate_stored_work(&empty),
        Err(CogniGraphError::DocumentConflict(cause))
            if cause.contains("differs from its submitted input")
    ));
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn successful_sideviews_account_for_the_entire_list() {
    let (id, mut header, body) = sideviews().await;
    header["status"] = json!("succeeded");
    header["result"] = json!({"documents":2});
    let (store, state) = target(&id).await;
    for (completed, count) in [
        (1, json!(2)),
        (2, json!(0)),
        (2, json!("2")),
        (2, Value::Null),
    ] {
        header["progress"]["completed"] = json!(completed);
        header["result"]["documents"] = count;
        let inline = join_body(header.clone(), &body).unwrap();
        for rows in [
            vec![(JOBS_COLLECTION, &inline)],
            vec![(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, &body)],
        ] {
            let error = refuse(&store, &state, &id, &rows).await;
            assert!(matches!(error, CogniGraphError::DocumentConflict(_)));
        }
    }
    header["progress"]["completed"] = json!(2);
    let (other, legacy) = target(&id).await;
    header["progress"]["side_views_written"] = json!(7);
    header["result"] = json!({"side_views_written":7});
    import(
        &legacy,
        &id,
        &[(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, &body)],
    )
    .await
    .unwrap();
    assert!(
        other
            .get_document(JOBS_COLLECTION, &id)
            .await
            .unwrap()
            .is_some()
    );
    legacy.jobs.shutdown().await;
    header["result"] = json!({"documents":2,"side_views_written":7});
    import(
        &state,
        &id,
        &[(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, &body)],
    )
    .await
    .unwrap();
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_detached_body_cannot_reserve_an_ineligible_source() {
    let (id, header, body) = sideviews().await;
    let (store, state) = target(&id).await;
    // This collection became reserved after jobs could already name it.
    crate::jobs::validation::validate_sideview_source("construction_refusals", &[]).unwrap();
    for name in [
        "notes/other",
        "side_views",
        JOBS_COLLECTION,
        "chunks",
        "fact_semantics",
    ] {
        let mut bad = body.clone();
        bad["input"]["collection"] = json!(name);
        bad["_execution"]["collection"] = json!(name);
        bad["_execution"]["keys"] = json!([]);
        let error = refuse(&store, &state, &id, &[(JOB_BODIES_COLLECTION, &bad)]).await;
        assert!(matches!(error, CogniGraphError::ValidationError(_)));
    }
    import(&state, &id, &[(JOB_BODIES_COLLECTION, &body)])
        .await
        .unwrap();
    import(&state, &id, &[(JOBS_COLLECTION, &header)])
        .await
        .unwrap();
    state.jobs.shutdown().await;
}
