//! Stored work that recovery refuses to schedule: what it reports, what it
//! still recovers, and how an operator gets the job out of the way.
use super::*;

async fn header(store: &NativeBackend, id: &str) -> Value {
    store
        .get_document(JOBS_COLLECTION, id)
        .await
        .unwrap()
        .unwrap()
}

/// Make a finished job look like one a worker left: active, no result, and
/// optionally a checkpoint past the end of its frozen work.
async fn strand(store: &NativeBackend, id: &str, status: JobStatus, overrun: bool) {
    let mut row = header(store, id).await;
    row.as_object_mut().unwrap().remove("result");
    row["status"] = json!(status);
    if overrun {
        row["progress"]["completed"] = json!(row["progress"]["total"].as_u64().unwrap() + 1);
    }
    store
        .replace_document(JOBS_COLLECTION, id, row)
        .await
        .unwrap();
}

#[tokio::test]
async fn operator_recovery_reports_a_refused_requeue_and_recovers_the_rest() {
    let (store, state, _, _, _) = failed_ingest().await;
    for key in ["refused-work-2", "refused-work-3"] {
        let id = state
            .jobs
            .submit(
                state.clone(),
                "default".into(),
                "default".into(),
                JobActor::request(None),
                key,
                JobKind::ConstructIngest,
                ingest_input("meridian supplies compound x"),
            )
            .await
            .unwrap()
            .job
            .id
            .clone();
        wait_terminal(&state, &id).await;
    }
    wait_unscheduled(&state).await;
    // The refused job is the middle one in recovery's own order: the job
    // after it shows that the loop went on.
    let order: Vec<String> = state
        .jobs
        .list_headers("default")
        .await
        .unwrap()
        .into_iter()
        .map(|job| job.id)
        .collect();
    assert_eq!(order.len(), 3);
    let bad = &order[1];
    let good = [&order[0], &order[2]];
    strand(&store, bad, JobStatus::Running, true).await;
    for id in good {
        strand(&store, id, JobStatus::Running, false).await;
    }

    let before = store.export_snapshot().await.unwrap();
    let recover = |dry_run| {
        state
            .jobs
            .recover_stranded(&state, "default", "default", dry_run)
    };
    let preview = json!(recover(true).await.unwrap().jobs);
    assert_eq!(before, store.export_snapshot().await.unwrap());
    let listed = preview.as_array().unwrap();
    assert_eq!(listed.len(), 3, "{preview}");
    for job in listed {
        let refused = job["id"] == json!(bad);
        assert_eq!(job["from"], "running", "{preview}");
        assert_eq!(
            job["to"],
            if refused { "running" } else { "queued" },
            "{preview}"
        );
        assert_eq!(job["refused"].is_string(), refused, "{preview}");
    }
    assert!(
        listed[1]["refused"]
            .as_str()
            .is_some_and(|reason| reason.contains("progress inconsistent with its frozen work")),
        "{preview}"
    );

    // Applying reports what the preview did and recovers the other jobs.
    assert_eq!(json!(recover(false).await.unwrap().jobs), preview);
    for id in good {
        assert_eq!(wait_terminal(&state, id).await.status, JobStatus::Succeeded);
    }
    wait_unscheduled(&state).await;
    let stuck = header(&store, bad).await;
    assert_eq!(stuck["status"], "running");
    assert_eq!(stuck["recoveries"], 0);

    // The way out: cancel it, let recovery finish the cancellation, and
    // restart it. A restart discards the checkpoint it could not resume.
    let actor = || JobActor::request(None);
    let jobs = &state.jobs;
    let canceled = jobs.cancel("default", "default", bad, actor(), None).await;
    assert_eq!(canceled.unwrap().job.status, JobStatus::CancelRequested);
    let finished = json!(recover(false).await.unwrap().jobs);
    assert_eq!(finished[0]["to"], "canceled", "{finished}");
    assert!(finished[0]["refused"].is_null(), "{finished}");
    let retry = |key: &'static str, mode| {
        jobs.retry(
            state.clone(),
            "default",
            "default",
            bad,
            actor(),
            key,
            mode,
            None,
        )
    };
    assert!(matches!(
        retry("resume-refused", RetryMode::Resume).await,
        Err(CogniGraphError::DocumentConflict(_))
    ));
    retry("restart-refused", RetryMode::Restart).await.unwrap();
    let done = wait_terminal(&state, bad).await;
    assert_eq!(done.status, JobStatus::Succeeded);
    assert_eq!(done.progress.completed, done.progress.total);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_pending_cancellation_finishes_at_startup_whatever_its_checkpoint() {
    let (store, state, id, _, _) = failed_ingest().await;
    state.jobs.shutdown().await;
    let start = || async {
        let cold = AppState::new_shared(store.clone());
        let result = cold
            .jobs
            .recover_tenant(cold.clone(), "default".into(), "default".into())
            .await;
        cold.jobs.shutdown().await;
        result
    };
    // Work that would be scheduled is still refused.
    strand(&store, &id, JobStatus::Running, true).await;
    assert!(matches!(
        start().await,
        Err(CogniGraphError::DocumentConflict(_))
    ));
    assert_eq!(header(&store, &id).await["status"], "running");
    // A cancellation schedules nothing, so it finishes with the same overrun.
    strand(&store, &id, JobStatus::CancelRequested, true).await;
    start().await.unwrap();
    assert_eq!(header(&store, &id).await["status"], "canceled");
}

#[tokio::test]
async fn a_stored_job_of_another_key_does_not_replay() {
    let (store, state, id, original, _) = failed_ingest().await;
    assert!(replay(&state).await.unwrap().replayed);
    // An import made before identities were checked could store this.
    let mut other = original.clone();
    other["idempotency_key_hash"] = json!(digest_bytes(b"other"));
    store
        .replace_document(JOBS_COLLECTION, &id, other)
        .await
        .unwrap();
    let before = store.export_snapshot().await.unwrap();
    let refused = replay(&state).await.map(|_| ()).unwrap_err();
    assert!(
        matches!(&refused, CogniGraphError::DocumentConflict(message) if message.contains(&id)),
        "{refused}"
    );
    assert_eq!(before, store.export_snapshot().await.unwrap());
    // The other key leads to its own identifier, never to the stored job.
    let under_other = state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "other",
            JobKind::ConstructIngest,
            ingest_input("meridian supplies compound x"),
        )
        .await
        .unwrap();
    assert!(!under_other.replayed);
    assert_ne!(under_other.job.id, id);
    wait_terminal(&state, &under_other.job.id).await;
    wait_unscheduled(&state).await;
    assert_eq!(
        header(&store, &id).await["idempotency_key_hash"],
        json!(digest_bytes(b"other"))
    );
    // The other job's own record, filed at this key's document, is not this
    // key's job either, although its identity is consistent in itself.
    let mut misfiled = header(&store, &under_other.job.id).await;
    misfiled["_key"] = json!(id);
    store
        .replace_document(JOBS_COLLECTION, &id, misfiled)
        .await
        .unwrap();
    assert!(matches!(
        replay(&state).await.map(|_| ()),
        Err(CogniGraphError::DocumentConflict(_))
    ));
    store
        .replace_document(JOBS_COLLECTION, &id, original)
        .await
        .unwrap();
    assert!(replay(&state).await.unwrap().replayed);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_retry_replay_refuses_a_success_that_contradicts_its_work() {
    let (store, state, id, _, _) = failed_ingest().await;
    let retry = || {
        state.jobs.retry(
            state.clone(),
            "default",
            "default",
            &id,
            JobActor::request(None),
            "replayed-retry",
            RetryMode::Restart,
            None,
        )
    };
    assert!(!retry().await.unwrap().replayed);
    assert_eq!(
        wait_terminal(&state, &id).await.status,
        JobStatus::Succeeded
    );
    wait_unscheduled(&state).await;
    assert!(retry().await.unwrap().replayed);
    let stored = header(&store, &id).await;
    let mut wrong = stored.clone();
    wrong["result"]["chunks"] = json!(wrong["progress"]["total"].as_u64().unwrap() + 1);
    store
        .replace_document(JOBS_COLLECTION, &id, wrong)
        .await
        .unwrap();
    assert!(matches!(
        retry().await.map(|_| ()),
        Err(CogniGraphError::DocumentConflict(_))
    ));
    store
        .replace_document(JOBS_COLLECTION, &id, stored)
        .await
        .unwrap();
    assert!(retry().await.unwrap().replayed);
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_body_cannot_repair_a_stored_header_of_another_key() {
    let (_, source, id, original, body) = failed_ingest().await;
    source.jobs.shutdown().await;
    let (store, state) = identity::target(&id).await;
    let mut other = original.clone();
    other["idempotency_key_hash"] = json!(digest_bytes(b"other"));
    store.create_document(JOBS_COLLECTION, other).await.unwrap();
    let refused = refuse(&store, &state, &id, &[(JOB_BODIES_COLLECTION, &body)]).await;
    assert!(
        matches!(&refused, CogniGraphError::DocumentConflict(message)
            if message.contains("mismatched submission identity")),
        "{refused}"
    );
    // Nor does a complete backup: the retained header is checked on its own.
    let pair = [(JOBS_COLLECTION, &original), (JOB_BODIES_COLLECTION, &body)];
    let refused = refuse(&store, &state, &id, &pair).await;
    assert!(
        matches!(&refused, CogniGraphError::DocumentConflict(message)
            if message.contains("mismatched submission identity")),
        "{refused}"
    );
    store
        .replace_document(JOBS_COLLECTION, &id, original)
        .await
        .unwrap();
    import(&state, &id, &[(JOB_BODIES_COLLECTION, &body)])
        .await
        .unwrap();
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn operator_recovery_cannot_requeue_an_overrun() {
    let (store, state, id, mut header, _) = failed_ingest().await;
    header["status"] = json!(JobStatus::Running);
    header["progress"]["completed"] = json!(header["progress"]["total"].as_u64().unwrap() + 1);
    store
        .replace_document(JOBS_COLLECTION, &id, header)
        .await
        .unwrap();
    let before = store.export_snapshot().await.unwrap();
    let result = state
        .jobs
        .recover_stranded(&state, "default", "default", false)
        .await
        .unwrap();
    assert!(matches!(
        result.jobs.as_slice(),
        [job] if job.to == JobStatus::Running && job.refused.is_some()
    ));
    assert_eq!(before, store.export_snapshot().await.unwrap());
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_preview_reads_the_body_even_when_the_job_will_not_run_again() {
    for (status, remembered) in [
        (JobStatus::CancelRequested, false),
        (JobStatus::Running, true),
        (JobStatus::Running, false),
    ] {
        let (store, state, id, _, _) = failed_ingest().await;
        strand(&store, &id, status, false).await;
        if remembered {
            state
                .jobs
                .remember_stranded("default", &id, Some("failed".into()));
        }
        let recover = |dry| {
            state
                .jobs
                .recover_stranded(&state, "default", "default", dry)
        };
        let preview = json!(recover(true).await.unwrap().jobs);
        let expected = if remembered {
            "failed"
        } else if status == JobStatus::CancelRequested {
            "canceled"
        } else {
            "queued"
        };
        assert_eq!(preview[0]["to"], expected);
        store
            .delete_document(JOB_BODIES_COLLECTION, &id)
            .await
            .unwrap();
        let before = store.export_snapshot().await.unwrap();
        for dry in [true, false] {
            let refusal = recover(dry).await;
            assert!(
                matches!(refusal,Err(CogniGraphError::UnreadableRecord(ref reason)) if reason.contains(&id)),
                "{expected} dry_run={dry}"
            );
            assert_eq!(store.export_snapshot().await.unwrap(), before);
        }
        state.jobs.shutdown().await;
    }
}
