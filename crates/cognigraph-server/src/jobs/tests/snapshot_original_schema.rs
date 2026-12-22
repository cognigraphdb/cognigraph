//! Jobs of the original schema in a snapshot: a body restored under a stored
//! header must be an execution of that header's kind and input, and a header
//! whose input digest contradicts its body is refused before anything is
//! written, so that a replay of the request after a restore finds its job.
use super::*;

const KEY: &str = "snapshot-original-schema";

/// A failed ingest job of the original schema: its header and its body.
async fn failed_ingest() -> (Arc<NativeBackend>, AppState, String, Value, Value) {
    let store = Arc::new(NativeBackend::new());
    seed_raw(&*store).await;
    let state = AppState::new_shared(store.clone());
    let id = state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            KEY,
            JobKind::ConstructIngest,
            ingest_input("meridian supplies compound x"),
        )
        .await
        .unwrap()
        .job
        .id
        .clone();
    wait_terminal(&state, &id).await;
    wait_unscheduled(&state).await;
    let mut header = store
        .get_document(JOBS_COLLECTION, &id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(header["schema_version"], json!(JOB_SCHEMA_VERSION));
    header.as_object_mut().unwrap().remove("result");
    header["status"] = json!(JobStatus::Failed);
    store
        .replace_document(JOBS_COLLECTION, &id, header.clone())
        .await
        .unwrap();
    let body = store
        .get_document(JOB_BODIES_COLLECTION, &id)
        .await
        .unwrap()
        .unwrap();
    // The first import creates the empty control collections.
    import(&state, &id, &[]).await.unwrap();
    (store, state, id, header, body)
}

async fn import(
    state: &AppState,
    id: &str,
    rows: &[(&str, &Value)],
) -> Result<(), CogniGraphError> {
    let mut snapshot = json!({"collections": {}});
    for (collection, row) in rows {
        snapshot["collections"][*collection] = json!({"type": "document", "documents": {id: row}});
    }
    state
        .promotions
        .import_snapshot("default", "default", snapshot)
        .await
}

async fn refuse(
    store: &NativeBackend,
    state: &AppState,
    id: &str,
    rows: &[(&str, &Value)],
) -> CogniGraphError {
    let before = store.export_snapshot().await.unwrap();
    let error = import(state, id, rows).await.unwrap_err();
    assert_eq!(store.export_snapshot().await.unwrap(), before, "{error}");
    error
}

async fn replay(state: &AppState) -> Result<Submission, CogniGraphError> {
    state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            KEY,
            JobKind::ConstructIngest,
            ingest_input("meridian supplies compound x"),
        )
        .await
}

#[tokio::test]
async fn a_header_backed_repair_refuses_another_kind_or_input() {
    let (store, state, id, header, body) = failed_ingest().await;
    let mut draft = body.clone();
    draft["_execution"] = json!({
        "kind": "draft", "space_type": "pharma", "documents": [],
        "sample_cap": 5, "batch_size": 1
    });
    let mut other_chunks = body.clone();
    other_chunks["_execution"]["chunks"][0]["text"] = json!("another document");
    for unreadable in [false, true] {
        let _ = store.delete_document(JOB_BODIES_COLLECTION, &id).await;
        if unreadable {
            let mut garbage = body.clone();
            garbage["_execution"] = json!("garbage");
            store
                .create_document(JOB_BODIES_COLLECTION, garbage)
                .await
                .unwrap();
        }
        // Another kind does not belong to the header (409); an execution
        // that does not carry its own input contradicts itself (400). The
        // answer is the same with and without the header in the snapshot.
        for (bad, conflict, reason) in [
            (
                &draft,
                true,
                "is a construct.ingest job, but its execution runs construct.draft",
            ),
            (&other_chunks, false, "differs from its submitted input"),
        ] {
            for rows in [
                vec![(JOB_BODIES_COLLECTION, bad)],
                vec![(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, bad)],
            ] {
                let error = refuse(&store, &state, &id, &rows).await;
                let message = match (&error, conflict) {
                    (CogniGraphError::DocumentConflict(message), true)
                    | (CogniGraphError::ValidationError(message), false) => message,
                    _ => panic!("{error}"),
                };
                assert!(message.contains(reason), "{error}");
            }
        }
        import(&state, &id, &[(JOB_BODIES_COLLECTION, &body)])
            .await
            .unwrap();
        assert_eq!(
            store
                .get_document(JOB_BODIES_COLLECTION, &id)
                .await
                .unwrap()
                .unwrap(),
            body
        );
        state
            .jobs
            .reconcile_fully("default", "default")
            .await
            .unwrap();
    }
    assert_eq!(replay(&state).await.unwrap().job.id, id);
    state.jobs.shutdown().await;
}

/// The same rule holds on a clean target and for a header that arrives
/// alone over a stored body: the refused job is not written, and the
/// request replays once the matching backup is restored.
#[tokio::test]
async fn an_input_digest_that_contradicts_the_body_is_refused_at_import() {
    let (store, state, id, header, body) = failed_ingest().await;
    let mut wrong = header.clone();
    wrong["input_digest"] = json!("0".repeat(64));
    let target_store = Arc::new(NativeBackend::new());
    seed_raw(&*target_store).await;
    let target = AppState::new_shared(target_store.clone());
    import(&target, &id, &[]).await.unwrap();
    for (store, state, rows) in [
        (
            &*target_store,
            &target,
            vec![(JOBS_COLLECTION, &wrong), (JOB_BODIES_COLLECTION, &body)],
        ),
        (&*store, &state, vec![(JOBS_COLLECTION, &wrong)]),
    ] {
        let error = refuse(store, state, &id, &rows).await;
        assert!(
            matches!(&error, CogniGraphError::DocumentConflict(message)
                if message.contains("input digest") && message.contains(&id)),
            "{error}"
        );
    }
    import(
        &target,
        &id,
        &[(JOBS_COLLECTION, &header), (JOB_BODIES_COLLECTION, &body)],
    )
    .await
    .unwrap();
    target
        .jobs
        .reconcile_fully("default", "default")
        .await
        .unwrap();
    let replayed = replay(&target).await.unwrap();
    assert!(replayed.replayed);
    assert_eq!(replayed.job.id, id);
    assert_eq!(replayed.job.status, JobStatus::Failed);
    target.jobs.shutdown().await;
    state.jobs.shutdown().await;
}

/// Each kind of the original schema carries what admission took from its
/// input, by copy or by a fixed default. A body that keeps the input but
/// changes that part of its execution is refused; the body as admission froze
/// it is accepted.
#[tokio::test]
async fn a_restored_body_must_carry_what_admission_took_from_its_input() {
    let state = seeded().await;
    let chunks = json!([{"id": "c1", "text": "meridian supplies compound x"}]);
    let question = |id: &str| {
        json!({"id": id, "question": "Who supplies it?",
               "expected_facts": ["Meridian --SUPPLIES--> Compound X"],
               "forbidden_facts": ["Meridian --SUPPLIES--> Compound Y"]})
    };
    let sideview = |input: Value, text_field: &str, count: u64, regenerate: bool| {
        (
            input,
            json!({"kind": "sideviews_generate", "collection": "notes",
                   "text_field": text_field, "count": count, "keys": ["n1"],
                   "batch_size": 1, "regenerate": regenerate}),
            vec![
                ("collection", json!("another")),
                ("text_field", json!("other")),
                ("count", json!(count % 50 + 1)),
                ("regenerate", json!(!regenerate)),
            ],
        )
    };
    let cases = [
        (
            json!({"space_type": "pharma", "chunks": chunks}),
            json!({"kind": "ingest", "space_type": {"id": "pharma"},
                   "accepted_neurons": [], "chunks": chunks, "batch_size": 1}),
            vec![("chunks", json!([{"id": "c1", "text": "another document"}]))],
        ),
        (
            json!({"space_type": "drafted", "chunks": chunks, "sample_cap": 7}),
            json!({"kind": "draft", "space_type": "drafted",
                   "documents": [chunks], "sample_cap": 7, "batch_size": 1}),
            vec![("space_type", json!("another")), ("sample_cap", json!(5))],
        ),
        // The defaults admission applies when the request leaves a field out.
        sideview(json!({"collection": "notes"}), "text", 12, false),
        sideview(
            json!({"collection": "notes", "text_field": "body", "count": 80,
                   "regenerate": true}),
            "body",
            50,
            true,
        ),
        sideview(
            json!({"collection": "notes", "text_field": " ", "count": 0}),
            "text",
            1,
            false,
        ),
        (
            json!({"space_type": "pharma"}),
            json!({"kind": "evaluate", "eval": {"space_id": "pharma", "questions": []}}),
            vec![("eval", json!({"space_id": "another", "questions": []}))],
        ),
        (
            json!({"space_type": "pharma",
                   "eval": {"space_id": "pharma", "questions": [question("q1")]}}),
            json!({"kind": "evaluate",
                   "eval": {"space_id": "pharma", "questions": [question("q1")]}}),
            vec![(
                "eval",
                json!({"space_id": "pharma", "questions": [question("q2")]}),
            )],
        ),
    ];
    for (input, execution, changes) in cases {
        let body = |execution: Value| -> JobBody {
            serde_json::from_value(json!({"input": input, "_execution": execution})).unwrap()
        };
        state
            .jobs
            .validate_detached_body(&body(execution.clone()))
            .unwrap();
        for (field, changed) in changes {
            let mut other = execution.clone();
            other[field] = changed;
            let error = state.jobs.validate_detached_body(&body(other)).unwrap_err();
            assert!(
                matches!(&error, CogniGraphError::ValidationError(message)
                    if message.contains("differs from its submitted input")),
                "{input} {field}: {error}"
            );
        }
    }
    state.jobs.shutdown().await;
}

/// A legacy evaluation whose stored body is lost cannot take the questions of
/// another evaluation of the same space from a mixed-up backup.
#[tokio::test]
async fn a_legacy_evaluation_repair_refuses_the_questions_of_another_evaluation() {
    let store = Arc::new(NativeBackend::new());
    seed_raw(&*store).await;
    let state = AppState::new_shared(store.clone());
    let question = |id: &str| {
        json!({"id": id, "question": "Who supplies it?",
               "expected_facts": ["Meridian --SUPPLIES--> Compound X"],
               "forbidden_facts": ["Meridian --SUPPLIES--> Compound Y"]})
    };
    let input = json!({"space_type": "pharma",
                       "eval": {"space_id": "pharma", "questions": [question("q1")]}});
    let submit = || {
        state.jobs.submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "legacy-evaluation",
            JobKind::ConstructEvaluate,
            input.clone(),
        )
    };
    let id = submit().await.unwrap().job.id.clone();
    wait_terminal(&state, &id).await;
    wait_unscheduled(&state).await;
    let header = store
        .get_document(JOBS_COLLECTION, &id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(header["schema_version"], json!(JOB_SCHEMA_VERSION));
    let body = store
        .get_document(JOB_BODIES_COLLECTION, &id)
        .await
        .unwrap()
        .unwrap();
    import(&state, &id, &[]).await.unwrap();
    store
        .delete_document(JOB_BODIES_COLLECTION, &id)
        .await
        .unwrap();
    let mut swapped = body.clone();
    swapped["_execution"]["eval"]["questions"] = json!([question("q-other")]);
    for rows in [
        vec![(JOB_BODIES_COLLECTION, &swapped)],
        vec![
            (JOBS_COLLECTION, &header),
            (JOB_BODIES_COLLECTION, &swapped),
        ],
    ] {
        let error = refuse(&store, &state, &id, &rows).await;
        assert!(
            matches!(&error, CogniGraphError::ValidationError(message)
                if message.contains("differs from its submitted input")),
            "{error}"
        );
    }
    import(&state, &id, &[(JOB_BODIES_COLLECTION, &body)])
        .await
        .unwrap();
    state
        .jobs
        .reconcile_fully("default", "default")
        .await
        .unwrap();
    let replayed = submit().await.unwrap();
    assert!(replayed.replayed);
    assert_eq!(replayed.job.id, id);
    state.jobs.shutdown().await;
}

#[path = "snapshot_binding.rs"]
mod binding;

#[path = "snapshot_identity.rs"]
mod identity;

#[path = "snapshot_batches.rs"]
mod batches;

#[path = "snapshot_refused_work.rs"]
mod refused_work;
