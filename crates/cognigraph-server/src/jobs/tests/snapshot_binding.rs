//! An empty target must reject contradictions before freezing the first copy.
use super::*;

async fn empty_target(id: &str) -> (Arc<NativeBackend>, AppState) {
    let store = Arc::new(NativeBackend::new());
    let state = AppState::new_shared(store.clone());
    import(&state, id, &[]).await.unwrap();
    (store, state)
}

#[tokio::test]
async fn complete_import_checks_the_execution_before_freezing_it() {
    let (_, source, id, header, body) = failed_ingest().await;
    source.jobs.shutdown().await;
    let mut bad = body.clone();
    bad["_execution"]["chunks"][0]["text"] = json!("not submitted");
    let inline = join_body(header.clone(), &bad).unwrap();
    for rows in [
        vec![(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, &bad)],
        vec![(JOBS_COLLECTION, &inline)],
    ] {
        let (store, state) = empty_target(&id).await;
        let error = refuse(&store, &state, &id, &rows).await;
        assert!(
            matches!(error, CogniGraphError::ValidationError(_)),
            "{error}"
        );
        import(
            &state,
            &id,
            &[(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, &body)],
        )
        .await
        .unwrap();
        assert!(replay(&state).await.unwrap().replayed);
        state.jobs.shutdown().await;
    }
}

#[tokio::test]
async fn header_only_conflict_identifies_the_stored_body() {
    let (store, state, id, header, mut body) = failed_ingest().await;
    store.delete_document(JOBS_COLLECTION, &id).await.unwrap();
    body["_execution"]["chunks"][0]["text"] = json!("not submitted");
    store
        .replace_document(JOB_BODIES_COLLECTION, &id, body)
        .await
        .unwrap();
    let error = refuse(&store, &state, &id, &[(JOBS_COLLECTION, &header)]).await;
    assert!(
        matches!(&error, CogniGraphError::DocumentConflict(msg) if msg.contains(&id)),
        "{error}"
    );
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_detached_execution_requires_its_own_input_shape() {
    let (_, source, id, header, body) = failed_ingest().await;
    source.jobs.shutdown().await;
    let (store, state) = empty_target(&id).await;
    let evaluate = json!({"kind":"evaluate","eval":{"space_id":"pharma","questions":[]}});
    let draft = json!({"kind":"draft","space_type":"pharma","documents":[],
                       "sample_cap":5,"batch_size":1});
    let input = json!({"space_type":"pharma","eval":{"space_id":"pharma","questions":[]}});
    for (submitted, execution) in [
        (&input, &draft),
        (&body["input"], &evaluate),
        (&json!({"space_type":"pharma","chunks":[]}), &draft),
        (
            &json!({"space_type":"pharma","chunks":body["input"]["chunks"],"eval":null}),
            &body["_execution"],
        ),
    ] {
        let mut bad = body.clone();
        bad["input"] = submitted.clone();
        bad["_execution"] = execution.clone();
        let err = refuse(&store, &state, &id, &[(JOB_BODIES_COLLECTION, &bad)]).await;
        assert!(matches!(err, CogniGraphError::ValidationError(_)), "{err}");
    }
    import(&state, &id, &[(JOB_BODIES_COLLECTION, &body)])
        .await
        .unwrap();
    import(&state, &id, &[(JOBS_COLLECTION, &header)])
        .await
        .unwrap();
    assert!(replay(&state).await.unwrap().replayed);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn explicit_facts_keep_the_exact_strings_used_for_scoring() {
    let state = AppState::new_shared(Arc::new(NativeBackend::new()));
    let fact = "Café --SUPPLIES--> X";
    let eval = json!({"space_id":"pharma","questions":[{"id":"q1","expected_facts":[fact,fact]}]});
    let mut record = json!({"input":{"space_type":"pharma","eval":eval},
                           "_execution":{"kind":"evaluate","eval":eval}});
    let validate = |record: Value| {
        let body = serde_json::from_value(record).unwrap();
        state.jobs.validate_detached_body(&body)
    };
    validate(record.clone()).unwrap();
    // Scoring deduplicates exact strings. Normalizing the second fact would
    // change the number of expected facts even if the promotion digest agrees.
    record["_execution"]["eval"]["questions"][0]["expected_facts"][1] =
        json!("Cafe\u{301} --SUPPLIES--> X");
    assert!(matches!(
        validate(record),
        Err(CogniGraphError::ValidationError(_))
    ));
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn archived_import_checks_the_execution_too() {
    let (source_store, source, id, _, body) = failed_ingest().await;
    source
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
    let archived = source_store
        .get_document(JOB_ARCHIVE_COLLECTION, &id)
        .await
        .unwrap()
        .unwrap();
    source.jobs.shutdown().await;
    let (store, state) = empty_target(&id).await;
    let mut bad = body.clone();
    bad["_execution"]["chunks"][0]["text"] = json!("not submitted");
    let err = refuse(
        &store,
        &state,
        &id,
        &[
            (JOB_ARCHIVE_COLLECTION, &archived),
            (JOB_BODIES_COLLECTION, &bad),
        ],
    )
    .await;
    assert!(matches!(err, CogniGraphError::ValidationError(_)), "{err}");
    import(
        &state,
        &id,
        &[
            (JOB_ARCHIVE_COLLECTION, &archived),
            (JOB_BODIES_COLLECTION, &body),
        ],
    )
    .await
    .unwrap();
    assert!(replay(&state).await.unwrap().replayed);
    state.jobs.shutdown().await;
}

fn draft_body(chunks: Value, documents: Value) -> Value {
    json!({"input":{"space_type":"sample","chunks":chunks},
           "_execution":{"kind":"draft","space_type":"sample","documents":documents,
                         "batch_size":1,"sample_cap":5}})
}

#[tokio::test]
async fn draft_restore_checks_the_corpus_in_admission_order() {
    let (store, state) = empty_target("draft").await;
    let a = json!({"id":"one","title":"A","text":"first"});
    let b = json!({"id":"two","text":"second"});
    let c = json!({"id":"one","title":" A ","text":"third"});
    let input = json!([a, b, c, a]);
    let groups = json!([[a, c, a], [b]]);
    let mut swapped = groups.clone();
    swapped[0][0]["text"] = json!("replacement");
    for docs in [
        swapped,
        json!([[a, c], [b]]),
        json!([[a, c, a, a], [b]]),
        json!([[c, a, a], [b]]),
        json!([[a, c, a], [b], []]),
        json!([[a], [b], [c, a]]),
    ] {
        let row = draft_body(input.clone(), docs);
        let error = refuse(&store, &state, "draft", &[(JOB_BODIES_COLLECTION, &row)]).await;
        assert!(
            matches!(error, CogniGraphError::ValidationError(_)),
            "{error}"
        );
    }
    let body = draft_body(input, groups);
    import(&state, "draft", &[(JOB_BODIES_COLLECTION, &body)])
        .await
        .unwrap();
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn draft_restore_limits_groups_not_chunks() {
    let state = seeded().await;
    let chunks: Vec<_> = (0..=MAX_DRAFT_DOCUMENTS)
        .map(|n| json!({"id":"one","title":n.to_string(),"text":"same"}))
        .collect();
    for size in [MAX_DRAFT_DOCUMENTS, MAX_DRAFT_DOCUMENTS + 1] {
        let groups: Vec<_> = chunks[..size].iter().map(std::slice::from_ref).collect();
        let body = draft_body(json!(&chunks[..size]), json!(groups));
        let result = state
            .jobs
            .validate_detached_body(&serde_json::from_value(body).unwrap());
        assert_eq!(result.is_ok(), size == MAX_DRAFT_DOCUMENTS);
    }
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn ingest_restore_limits_chunks_even_without_a_header() {
    let state = seeded().await;
    for size in [MAX_INGEST_CHUNKS, MAX_INGEST_CHUNKS + 1] {
        let chunks = vec![json!({"id":"one","text":"same"}); size];
        let body = json!({"input":{"space_type":"sample","chunks":chunks},
            "_execution":{"kind":"ingest","space_type":{"id":"sample"},
                "accepted_neurons":[],"chunks":chunks,"batch_size":1}});
        let result = state
            .jobs
            .validate_detached_body(&serde_json::from_value(body).unwrap());
        assert_eq!(result.is_ok(), size == MAX_INGEST_CHUNKS);
    }
    state.jobs.shutdown().await;
}

#[test]
fn frozen_json_preserves_number_identity_even_in_ignored_fields() {
    let record =
        |zero: f64| json!({"input":{"meta":[{"weight":zero}]},"_execution":{"extra":[zero]}});
    for zero in [0.0, -0.0] {
        let original = record(zero);
        assert!(same_frozen_body(&original, &original));
        for key in ["input", "_execution"] {
            let mut changed = original.clone();
            changed[key] = record(-zero)[key].take();
            assert!(!same_frozen_body(&original, &changed), "{key}");
        }
    }
}

#[tokio::test]
async fn sideview_restore_limits_frozen_keys() {
    let state = seeded().await;
    for size in [MAX_SIDEVIEW_DOCS, MAX_SIDEVIEW_DOCS + 1] {
        let keys: Vec<_> = (0..size).map(|key| key.to_string()).collect();
        let body = serde_json::from_value(json!({"input":{"collection":"notes"},
          "_execution":{"kind":"sideviews_generate","collection":"notes","text_field":"text",
          "count":12,"keys":keys,"batch_size":1,"regenerate":false}}))
        .unwrap();
        assert_eq!(
            state.jobs.validate_detached_body(&body).is_ok(),
            size == MAX_SIDEVIEW_DOCS
        );
    }
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn restore_limits_the_submitted_input_including_nested_metadata() {
    let state = seeded().await;
    let mut body: JobBody = serde_json::from_value(json!({
        "input":{"space_type":"sample","eval":{"space_id":"sample","questions":[],"note":""}},
        "_execution":{"kind":"evaluate","eval":{"space_id":"sample","questions":[]}}}))
    .unwrap();
    let overhead = serde_json::to_vec(&body.input).unwrap().len();
    for size in [MAX_JOB_INPUT_BYTES, MAX_JOB_INPUT_BYTES + 1] {
        body.input["eval"]["note"] = Value::String("x".repeat(size - overhead));
        assert_eq!(
            state.jobs.validate_detached_body(&body).is_ok(),
            size == MAX_JOB_INPUT_BYTES
        );
    }
    state.jobs.shutdown().await;
}

#[test]
fn frozen_json_keeps_an_integer_and_its_float_apart() {
    // The replay digest serializes `1` and `1.0` differently.
    let record = |n: Value| json!({"input":{"meta":[n]},"_execution":{"extra":[n]}});
    for (left, right) in [(json!(1), json!(1.0)), (json!(1.0), json!(1))] {
        for key in ["input", "_execution"] {
            let original = record(left.clone());
            let mut changed = original.clone();
            changed[key] = record(right.clone())[key].take();
            assert!(
                !same_frozen_body(&original, &changed),
                "{key}: {left} {right}"
            );
        }
    }
    assert!(same_frozen_body(&record(json!(1.0)), &record(json!(1.0))));
}

/// A finished legacy evaluation of the original schema: its header and body.
async fn finished_evaluation() -> (String, Value, Value) {
    let store = Arc::new(NativeBackend::new());
    seed_raw(&*store).await;
    let state = AppState::new_shared(store.clone());
    let input = json!({"space_type": "pharma", "eval": {"space_id": "pharma", "questions": [
        {"id": "q1", "question": "Who supplies it?",
         "expected_facts": ["Meridian --SUPPLIES--> Compound X"]}]}});
    let id = state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "complete-evaluation",
            JobKind::ConstructEvaluate,
            input,
        )
        .await
        .unwrap()
        .job
        .id
        .clone();
    wait_terminal(&state, &id).await;
    wait_unscheduled(&state).await;
    let header = store
        .get_document(JOBS_COLLECTION, &id)
        .await
        .unwrap()
        .unwrap();
    let body = store
        .get_document(JOB_BODIES_COLLECTION, &id)
        .await
        .unwrap()
        .unwrap();
    state.jobs.shutdown().await;
    (id, header, body)
}

#[tokio::test]
async fn complete_import_refuses_an_evaluation_with_other_expected_facts() {
    let (id, header, body) = finished_evaluation().await;
    let mut bad = body.clone();
    bad["_execution"]["eval"]["questions"][0]["expected_facts"] =
        json!(["Meridian --SUPPLIES--> Compound Y"]);
    let inline = join_body(header.clone(), &bad).unwrap();
    for rows in [
        vec![(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, &bad)],
        vec![(JOBS_COLLECTION, &inline)],
    ] {
        let (store, state) = empty_target(&id).await;
        let error = refuse(&store, &state, &id, &rows).await;
        assert!(
            matches!(error, CogniGraphError::ValidationError(_)),
            "{error}"
        );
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
async fn a_body_equal_to_a_contradictory_stored_inline_record_is_refused() {
    // The stored record keeps its body inline, and that body is not an
    // execution of its own input. A snapshot body equal to it adds nothing
    // the store can trust, so import names the stored job and writes nothing.
    let (store, state, id, header, body) = failed_ingest().await;
    let mut bad = body.clone();
    bad["_execution"]["chunks"][0]["text"] = json!("not submitted");
    let inline = join_body(header, &bad).unwrap();
    store
        .replace_document(JOBS_COLLECTION, &id, inline)
        .await
        .unwrap();
    store
        .delete_document(JOB_BODIES_COLLECTION, &id)
        .await
        .unwrap();
    let error = refuse(&store, &state, &id, &[(JOB_BODIES_COLLECTION, &bad)]).await;
    assert!(
        matches!(&error, CogniGraphError::DocumentConflict(msg) if msg.contains(&id)),
        "{error}"
    );
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_refused_stored_body_names_its_cause() {
    let (_, state, id, header, body) = failed_ingest().await;
    let mut oversized = body.clone();
    let text = json!("x".repeat(MAX_JOB_INPUT_BYTES));
    oversized["input"]["chunks"][0]["text"] = text.clone();
    oversized["_execution"]["chunks"][0]["text"] = text;
    let mut changed = body.clone();
    changed["_execution"]["chunks"][0]["text"] = json!("not submitted");
    for (row, cause) in [
        (oversized, "exceeds"),
        (changed, "differs from its submitted input"),
    ] {
        let job: JobRecord =
            serde_json::from_value(join_body(header.clone(), &row).unwrap()).unwrap();
        let error = state
            .jobs
            .validate_snapshot_body(&job, crate::jobs::evaluation_source::JobOrigin::Stored)
            .unwrap_err();
        assert!(
            matches!(&error, CogniGraphError::DocumentConflict(message)
                if message.contains(&id) && message.contains(cause)),
            "{error}"
        );
    }
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_refused_stored_body_does_not_echo_its_input() {
    // Parsing an evaluation input quotes the value it could not read.
    let (id, header, mut body) = finished_evaluation().await;
    body["input"]["eval"] = json!("stored-value-not-to-echo");
    let state = AppState::new_shared(Arc::new(NativeBackend::new()));
    let job: JobRecord = serde_json::from_value(join_body(header, &body).unwrap()).unwrap();
    let error = state
        .jobs
        .validate_snapshot_body(&job, crate::jobs::evaluation_source::JobOrigin::Stored)
        .unwrap_err();
    assert!(
        matches!(&error, CogniGraphError::DocumentConflict(message)
            if message.contains(&id)
                && message.contains("submitted input or frozen evaluation is invalid")
                && !message.contains("stored-value-not-to-echo")),
        "{error}"
    );
    state.jobs.shutdown().await;
}
