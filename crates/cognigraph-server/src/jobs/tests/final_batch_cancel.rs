//! A cancellation that arrives during a job's final batch, while the tenant
//! is being paused or the process is shutting down, is kept. The work has
//! all committed by then, so the job finishes at that checkpoint with the
//! cancellation note instead of being parked as interrupted, and the
//! cancel-requested gauge returns to zero. A batch that leaves work behind
//! still parks or cancels as before.

use super::*;

const NOTE: &str = "cancellation arrived after the final operation committed";

#[derive(Clone, Copy, Debug)]
enum Interruption {
    TenantPause,
    Shutdown,
}

/// Answers every side-view generation with one question/answer pair.
struct OnePair;

#[async_trait::async_trait]
impl CompletionProvider for OnePair {
    async fn complete_json(&self, _: &str, _: &str, _: &Value) -> anyhow::Result<Value> {
        Ok(json!({"pairs": [{"question": "Who supplies Compound X?", "answer": "Meridian"}]}))
    }
    fn model_name(&self) -> &str {
        "scripted"
    }
}

/// One small vector per text.
struct FixedVectors;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for FixedVectors {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(texts.iter().map(|_| vec![0.25, 0.5, 0.75]).collect())
    }
}

/// The state and job input for one kind of batched job. `units` is how many
/// documents or chunks the job holds.
async fn job_of(kind: JobKind, units: usize) -> (AppState, Value) {
    match kind {
        JobKind::ConstructIngest => {
            let chunks: Vec<Value> = (0..units)
                .map(|n| json!({"id": format!("c{n}"), "text": "Meridian supplies Compound X."}))
                .collect();
            (
                seeded().await,
                json!({"space_type": "pharma", "chunks": chunks}),
            )
        }
        JobKind::SideviewsGenerate => {
            let state = seeded()
                .await
                .with_sideviews_completion(Arc::new(OnePair))
                .with_embedder(FixedVectors);
            for n in 0..units {
                state
                    .managed_backend
                    .create_document(
                        "notes",
                        json!({"_key": format!("n{n}"), "text": "Meridian supplies Compound X."}),
                    )
                    .await
                    .unwrap();
            }
            (state, json!({"collection": "notes", "count": 1}))
        }
        JobKind::ConstructDraft => {
            let answers = (0..units)
                .flat_map(|_| {
                    [
                        json!({"entities": [{"name": "MAXALT", "type": "drug", "aliases": []}]}),
                        json!({"rules": []}),
                    ]
                })
                .collect();
            let documents: Vec<Value> = (0..units)
                .map(|n| json!({"id": format!("d{n}"), "title": format!("Label {n}"), "text": "MAXALT treats migraine."}))
                .collect();
            (
                seeded()
                    .await
                    .with_completion(SeqCompletion(Mutex::new(answers))),
                json!({"space_type": "labels", "chunks": documents}),
            )
        }
        JobKind::ConstructEvaluate => unreachable!("evaluation jobs are not batched"),
    }
}

const BATCHED: [JobKind; 3] = [
    JobKind::ConstructIngest,
    JobKind::SideviewsGenerate,
    JobKind::ConstructDraft,
];

/// Submits a job of `kind` over `units` units, one unit per batch, and holds
/// the worker at the checkpoint of the first batch.
async fn held_at_first_checkpoint(kind: JobKind, units: usize) -> (AppState, String) {
    let (state, input) = job_of(kind, units).await;
    state.jobs.set_batch_size(1);
    state.jobs.hold_next_checkpoint();
    let id = state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "final-batch",
            kind,
            input,
        )
        .await
        .unwrap()
        .job
        .header
        .id;
    state.jobs.wait_for_held_checkpoint().await;
    (state, id)
}

async fn request_cancel(state: &AppState, id: &str) {
    let requested = state
        .jobs
        .cancel(
            "default",
            "default",
            id,
            JobActor::request(None),
            Some("no longer needed".into()),
        )
        .await
        .unwrap();
    assert_eq!(requested.job.status, JobStatus::CancelRequested);
    assert_eq!(gauge(state), 1);
}

/// Starts the interruption and waits until the worker would see it.
fn interrupt(state: &AppState, interruption: Interruption) -> tokio::task::JoinHandle<()> {
    let jobs = state.jobs.clone();
    tokio::spawn(async move {
        match interruption {
            Interruption::TenantPause => jobs.pause_tenant("default").await,
            Interruption::Shutdown => jobs.shutdown().await,
        }
    })
}

async fn wait_interrupted(state: &AppState, interruption: Interruption) {
    for _ in 0..5_000 {
        let seen = match interruption {
            Interruption::TenantPause => state.jobs.tenant_paused("default"),
            Interruption::Shutdown => state.jobs.shutting_down.load(Ordering::Acquire),
        };
        if seen {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("{interruption:?} never became visible");
}

fn gauge(state: &AppState) -> u64 {
    state.jobs.active_jobs.lock().unwrap().cancellations.len() as u64
}

#[tokio::test]
async fn a_cancel_in_the_final_batch_survives_a_pause_or_shutdown() {
    for kind in BATCHED {
        for interruption in [Interruption::TenantPause, Interruption::Shutdown] {
            let (state, id) = held_at_first_checkpoint(kind, 1).await;
            request_cancel(&state, &id).await;
            let waiter = interrupt(&state, interruption);
            wait_interrupted(&state, interruption).await;
            state.jobs.release_held_checkpoint();
            tokio::time::timeout(std::time::Duration::from_secs(5), waiter)
                .await
                .expect("the worker leaves the job")
                .unwrap();

            let job = state.jobs.get("default", "default", &id).await.unwrap();
            let context = format!("{kind:?} under {interruption:?}: {:?}", job.events);
            assert_eq!(job.status, JobStatus::Succeeded, "{context}");
            let last = job.events.last().unwrap();
            assert_eq!(last.event, "succeeded", "{context}");
            assert_eq!(
                last.from_status,
                Some(JobStatus::CancelRequested),
                "{context}"
            );
            assert_eq!(last.message.as_deref(), Some(NOTE), "{context}");
            assert!(
                !job.events.iter().any(|event| event.event == "interrupted"),
                "{context}"
            );
            assert_eq!(gauge(&state), 0, "{context}");
        }
    }
}

#[tokio::test]
async fn a_batch_that_leaves_work_still_parks_under_a_pause_or_shutdown() {
    for kind in BATCHED {
        for interruption in [Interruption::TenantPause, Interruption::Shutdown] {
            let (state, id) = held_at_first_checkpoint(kind, 2).await;
            let waiter = interrupt(&state, interruption);
            wait_interrupted(&state, interruption).await;
            state.jobs.release_held_checkpoint();
            tokio::time::timeout(std::time::Duration::from_secs(5), waiter)
                .await
                .expect("the worker leaves the job")
                .unwrap();

            let job = state.jobs.get("default", "default", &id).await.unwrap();
            let context = format!("{kind:?} under {interruption:?}: {:?}", job.events);
            assert_eq!(job.status, JobStatus::Queued, "{context}");
            assert_eq!(job.progress.completed, 1, "{context}");
            assert_eq!(job.events.last().unwrap().event, "interrupted", "{context}");
        }
    }
}

#[tokio::test]
async fn a_cancel_in_a_batch_that_leaves_work_cancels_the_job() {
    for kind in BATCHED {
        let (state, id) = held_at_first_checkpoint(kind, 2).await;
        request_cancel(&state, &id).await;
        state.jobs.release_held_checkpoint();
        let job = wait_terminal(&state, &id).await;
        let context = format!("{kind:?}: {:?}", job.events);
        assert_eq!(job.status, JobStatus::Canceled, "{context}");
        assert_eq!(job.progress.completed, 1, "{context}");
        assert_eq!(
            job.events.last().unwrap().message.as_deref(),
            Some("canceled after durable checkpoint"),
            "{context}"
        );
        assert_eq!(gauge(&state), 0, "{context}");
        state.jobs.shutdown().await;
    }
}

#[tokio::test]
async fn refused_import_preserves_batch_continuation() {
    for kind in BATCHED {
        let (state, id) = held_at_first_checkpoint(kind, 2).await;
        let jobs = &state.jobs;
        jobs.idle_scan.arm();
        let (idle, ()) = tokio::join!(jobs.pause_tenant_if_idle("default", "default"), async {
            jobs.idle_scan.wait().await;
            jobs.release_held_checkpoint();
            tokio::task::yield_now().await;
            jobs.idle_scan.release();
        });
        assert!(idle.unwrap().is_none());
        let job = wait_terminal(&state, &id).await;
        assert_eq!(job.status, JobStatus::Succeeded, "{kind:?}");
        assert_eq!(job.attempt, 1);
        assert_eq!(job.progress.completed, 2);
        assert!(job.events.iter().all(|e| e.event != "interrupted"));
        jobs.shutdown().await;
    }
}
