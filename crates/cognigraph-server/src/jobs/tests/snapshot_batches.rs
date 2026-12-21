//! Checkpoints must be reachable by workers using the frozen batch width.
use super::*;

async fn batched(kind: JobKind) -> (String, Value, Value) {
    let (_, source, id, mut header, mut body) = failed_ingest().await;
    source.jobs.shutdown().await;
    let chunks = json!([
        {"id":"a","text":"first","title":"A"},
        {"id":"b","text":"next","title":"B"},
        {"id":"c","text":"last","title":"C"}
    ]);
    body["input"]["chunks"] = chunks.clone();
    match kind {
        JobKind::ConstructIngest => body["_execution"]["chunks"] = chunks,
        JobKind::ConstructDraft => {
            body["input"]["chunks"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":"d","text":"more","title":"C"}));
            body["_execution"] = json!({"kind":"draft","space_type":"pharma","sample_cap":5,
                "documents":[[chunks[0]],[chunks[1]],[chunks[2],body["input"]["chunks"][3]]]});
        }
        JobKind::SideviewsGenerate => {
            body["input"] = json!({"collection":"notes"});
            body["_execution"] = json!({"kind":"sideviews_generate","collection":"notes",
                "text_field":"text","count":12,"keys":["a","b","c"],"regenerate":false});
        }
        JobKind::ConstructEvaluate => unreachable!(),
    }
    header["kind"] = json!(kind);
    header["input_digest"] =
        json!(digest_json(&json!({"kind":kind,"input":body["input"]})).unwrap());
    header["progress"]["facts_grounded"] = json!(0);
    header["progress"]["total"] = json!(3);
    header["progress"]["completed"] = json!(2);
    body["_execution"]["batch_size"] = json!(2);
    (id, header, body)
}

const BATCHED: [JobKind; 3] = [
    JobKind::ConstructIngest,
    JobKind::ConstructDraft,
    JobKind::SideviewsGenerate,
];

#[tokio::test]
async fn only_worker_boundaries_survive_restore() {
    for kind in BATCHED {
        let (id, mut header, body) = batched(kind).await;
        let (store, state) = identity::target(&id).await;
        for n in [1, 4] {
            header["progress"]["completed"] = json!(n);
            let inline = join_body(header.clone(), &body).unwrap();
            for rows in [
                vec![(JOBS_COLLECTION, &inline)],
                vec![(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, &body)],
            ] {
                assert!(matches!(
                    refuse(&store, &state, &id, &rows).await,
                    CogniGraphError::DocumentConflict(_)
                ));
            }
        }
        import(&state, &id, &[(JOB_BODIES_COLLECTION, &body)])
            .await
            .unwrap();
        for n in [0, 2, 3] {
            header["progress"]["completed"] = json!(n);
            import(&state, &id, &[(JOBS_COLLECTION, &header)])
                .await
                .unwrap();
        }
        header["attempt"] = json!(0);
        header["status"] = json!(JobStatus::Canceled);
        refuse(&store, &state, &id, &[(JOBS_COLLECTION, &header)]).await;
        header["progress"]["completed"] = json!(0);
        import(&state, &id, &[(JOBS_COLLECTION, &header)])
            .await
            .unwrap();
        state.jobs.shutdown().await;
    }
}

#[tokio::test]
async fn detached_width_zero_cannot_block_a_correction() {
    for kind in BATCHED {
        let (id, header, body) = batched(kind).await;
        let (store, state) = identity::target(&id).await;
        let mut bad = body.clone();
        bad["_execution"]["batch_size"] = json!(0);
        assert!(matches!(
            refuse(&store, &state, &id, &[(JOB_BODIES_COLLECTION, &bad)]).await,
            CogniGraphError::ValidationError(_)
        ));
        import(
            &state,
            &id,
            &[(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, &body)],
        )
        .await
        .unwrap();
        state.jobs.shutdown().await;
    }
}

#[tokio::test]
async fn success_counters_agree_with_their_own_units() {
    for (kind, key, expected) in [
        (JobKind::ConstructIngest, "chunks", 3),
        (JobKind::ConstructIngest, "facts_grounded", 5),
        (JobKind::ConstructIngest, "accepted_neurons", 0),
        (JobKind::SideviewsGenerate, "side_views_written", 7),
        (JobKind::ConstructDraft, "documents", 3),
    ] {
        let (id, mut header, body) = batched(kind).await;
        let (store, state) = identity::target(&id).await;
        header["status"] = json!(JobStatus::Succeeded);
        header["progress"]["completed"] = json!(3);
        if kind == JobKind::SideviewsGenerate {
            header["progress"]["side_views_written"] = json!(7);
        } else if kind == JobKind::ConstructIngest {
            header["progress"]["facts_grounded"] = json!(5);
        }
        for bad in [
            json!(expected + 1),
            json!(-1),
            json!("3"),
            json!(3.0),
            Value::Null,
        ] {
            header["result"] = json!({(key):bad});
            let inline = join_body(header.clone(), &body).unwrap();
            refuse(&store, &state, &id, &[(JOBS_COLLECTION, &inline)]).await;
        }
        for result in [json!({}), json!({(key):expected})] {
            header["result"] = result;
            import(
                &state,
                &id,
                &[(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, &body)],
            )
            .await
            .unwrap();
        }
        state.jobs.shutdown().await;
    }
}

#[tokio::test]
async fn recovery_rechecks_the_stored_draft_groups() {
    let (id, header, mut body) = batched(JobKind::ConstructDraft).await;
    let (store, state) = identity::target(&id).await;
    import(
        &state,
        &id,
        &[(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, &body)],
    )
    .await
    .unwrap();
    body["_execution"]["documents"][2] = json!([]);
    store
        .replace_document(JOB_BODIES_COLLECTION, &id, body)
        .await
        .unwrap();
    let job = state.jobs.get_raw("default", &id).await.unwrap().unwrap();
    assert!(matches!(
        state
            .jobs
            .validate_recoverable_job("default", "default", &job),
        Err(CogniGraphError::DocumentConflict(_))
    ));
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_counter_conflict_cannot_be_repaired_or_replayed_as_success() {
    let (store, state, id, mut header, body) = failed_ingest().await;
    header["status"] = json!(JobStatus::Succeeded);
    header["result"] = json!({"chunks":0});
    store
        .replace_document(JOBS_COLLECTION, &id, header.clone())
        .await
        .unwrap();
    assert!(matches!(
        replay(&state).await,
        Err(CogniGraphError::DocumentConflict(_))
    ));
    store
        .delete_document(JOB_BODIES_COLLECTION, &id)
        .await
        .unwrap();
    refuse(&store, &state, &id, &[(JOB_BODIES_COLLECTION, &body)]).await;
    header["result"]["chunks"] = json!(1);
    store
        .replace_document(JOBS_COLLECTION, &id, header)
        .await
        .unwrap();
    import(&state, &id, &[(JOB_BODIES_COLLECTION, &body)])
        .await
        .unwrap();
    assert!(replay(&state).await.unwrap().replayed);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn zero_progress_cannot_carry_writes_into_a_new_attempt() {
    for (kind, field) in [
        (JobKind::ConstructIngest, "facts_grounded"),
        (JobKind::SideviewsGenerate, "side_views_written"),
    ] {
        let (id, mut header, mut body) = batched(kind).await;
        let (store, state) = identity::target(&id).await;
        if kind == JobKind::SideviewsGenerate {
            body["_execution"]["keys"] = json!([]);
            header["progress"]["total"] = json!(0);
        }
        header["progress"]["completed"] = json!(0);
        header["progress"][field] = json!(77);
        refuse(
            &store,
            &state,
            &id,
            &[(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, &body)],
        )
        .await;
        header["progress"][field] = json!(0);
        import(
            &state,
            &id,
            &[(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, &body)],
        )
        .await
        .unwrap();
        state.jobs.shutdown().await;
    }
}

#[tokio::test]
async fn writes_must_belong_to_the_job_kind_even_after_a_full_batch() {
    for (kind, field) in [
        (JobKind::ConstructIngest, "side_views_written"),
        (JobKind::ConstructDraft, "side_views_written"),
        (JobKind::ConstructDraft, "facts_grounded"),
        (JobKind::SideviewsGenerate, "facts_grounded"),
    ] {
        let (id, mut header, body) = batched(kind).await;
        let (store, state) = identity::target(&id).await;
        header["progress"][field] = json!(99);
        let inline = join_body(header.clone(), &body).unwrap();
        for rows in [
            vec![(JOBS_COLLECTION, &inline)],
            vec![(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, &body)],
        ] {
            let error = refuse(&store, &state, &id, &rows).await;
            assert!(
                matches!(error,CogniGraphError::DocumentConflict(ref reason) if reason.contains(field)),
                "{error}"
            );
        }
        header["progress"].as_object_mut().unwrap().remove(field);
        import(
            &state,
            &id,
            &[(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, &body)],
        )
        .await
        .unwrap();
        state.jobs.shutdown().await;
    }
}

#[tokio::test]
async fn an_old_success_with_impossible_writes_cannot_replay_or_repair_a_header() {
    let (store, state, id, mut header, body) = failed_ingest().await;
    header["status"] = json!(JobStatus::Succeeded);
    header["result"] = json!({"chunks":1});
    let mut job = state.jobs.get_raw("default", &id).await.unwrap().unwrap();
    job.status = JobStatus::Succeeded;
    job.progress.facts_grounded = 1;
    job.validate_replayed_success().unwrap();
    job.kind = JobKind::ConstructDraft;
    assert!(
        job.validate_replayed_success()
            .unwrap_err()
            .to_string()
            .contains("facts_grounded")
    );
    header["progress"]["side_views_written"] = json!(99);
    store
        .replace_document(JOBS_COLLECTION, &id, header)
        .await
        .unwrap();
    let result = replay(&state).await;
    assert!(
        matches!(result,Err(CogniGraphError::DocumentConflict(ref reason)) if reason.contains("side_views_written"))
    );
    store
        .delete_document(JOB_BODIES_COLLECTION, &id)
        .await
        .unwrap();
    let error = refuse(&store, &state, &id, &[(JOB_BODIES_COLLECTION, &body)]).await;
    assert!(error.to_string().contains("side_views_written"), "{error}");
    state.jobs.shutdown().await;
}
