//! Terminal persistence precedes removal of the worker's scheduled key.
use super::*;

use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use tower::ServiceExt;
async fn post(state: &AppState, snapshot: Value) -> (u16, String) {
    let request = Request::post("/import")
        .header("content-type", "application/json")
        .extension(User {
            username: "admin".into(),
            role: Role::Admin,
            tenant: "default".into(),
            key: "admin".into(),
        })
        .body(Body::from(snapshot.to_string()))
        .unwrap();
    let reply = crate::routes::admin::router()
        .with_state(state.clone())
        .oneshot(request)
        .await
        .unwrap();
    (
        reply.status().as_u16(),
        String::from_utf8(
            to_bytes(reply.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap(),
    )
}

#[tokio::test]
async fn failed_reconciliation_allows_retry_after_repair() {
    let state = seeded().await;
    let jobs = &state.jobs;
    jobs.ensure_repository("default").await.unwrap();
    jobs.raw_backend
        .create_document(JOB_ARCHIVE_COLLECTION, json!({"_key":"bad"}))
        .await
        .unwrap();
    let snapshot =
        json!({"collections":{"notes":{"type":"document","documents":{"x":{"text":"committed"}}}}});
    let failure = post(&state, snapshot.clone()).await;
    assert_eq!(failure.0, 503, "{failure:?}");
    assert!(failure.1.contains(JOB_ARCHIVE_COLLECTION));
    assert!(
        jobs.raw_backend
            .delete_document(JOB_ARCHIVE_COLLECTION, "bad")
            .await
            .unwrap()
    );
    assert_eq!(post(&state, snapshot).await.0, 200);
    assert!(!jobs.tenant_paused("default"));
    jobs.shutdown().await;
}

#[tokio::test]
async fn import_while_terminal_key_is_scheduled() {
    let state = seeded().await;
    let jobs = &state.jobs;
    jobs.cleanup.arm();
    let submit = |key| {
        jobs.submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            key,
            JobKind::ConstructEvaluate,
            eval_input("pharma"),
        )
    };
    let id = submit("before-import").await.unwrap().job.header.id;
    jobs.cleanup.wait().await;
    assert_eq!(
        wait_terminal(&state, &id).await.status,
        JobStatus::Succeeded
    );
    assert!(jobs.tenant_worker_active("default"));
    let snapshot =
        json!({"collections":{"notes":{"type":"document","documents":{"x":{"text":"committed"}}}}});
    let first = post(&state, snapshot.clone()).await;
    assert_eq!(first.0, 409, "{first:?}");
    assert!(
        jobs.raw_backend
            .get_document("notes", "x")
            .await
            .unwrap()
            .is_none()
    );
    assert!(!jobs.tenant_paused("default"));
    jobs.cleanup.release();
    wait_unscheduled(&state).await;
    assert_eq!(post(&state, snapshot).await.0, 200);
    let marker = jobs
        .raw_backend
        .get_document("notes", "x")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(marker["text"], "committed");
    assert!(!jobs.tenant_paused("default"));
    submit("after-import").await.unwrap();
    jobs.shutdown().await;
}

#[tokio::test]
async fn retry_while_last_tenant_store_in_use() {
    busy_store(false).await;
}

#[tokio::test]
async fn shutdown_drains_deferred_retry_without_claiming_it() {
    busy_store(true).await;
}

async fn busy_store(shutdown: bool) {
    use crate::tenancy::{self, PoolLimits, RoutedBackend, TenantContext, TenantRegistry};
    async fn admit(state: &AppState, tenant: &str) -> TenantContext {
        let _admission = state.tenant_lifecycle_lock.lock().await;
        state
            .auth
            .as_ref()
            .unwrap()
            .tenant_allowed(tenant)
            .await
            .unwrap();
        let inc = JobManager::tenant_incarnation(state, tenant).await.unwrap();
        tenancy::ensure_recovered(state, tenant, &inc)
            .await
            .unwrap();
        TenantContext::admitted(tenant.into(), inc, state.tenant_registry.as_ref()).unwrap()
    }
    let dir = tempfile::tempdir().unwrap();
    let files = dir.path().to_path_buf();
    let registry = Arc::new(
        TenantRegistry::new(
            Box::new(move |tenant| {
                let path = files.join(tenancy::safe_tenant_file(tenant)?);
                Ok(
                    Arc::new(NativeBackend::open(path.to_string_lossy().as_ref())?)
                        as Arc<dyn GraphBackend>,
                )
            }),
            None,
        )
        .with_limits(PoolLimits {
            max_open: 1,
            idle: None,
        }),
    );
    let auth = Arc::new(
        AuthProvider::new(Arc::new(NativeBackend::new()))
            .await
            .unwrap(),
    );
    auth.create_tenant("bravo", None).await.unwrap();
    let mut state = AppState::new_shared(Arc::new(RoutedBackend::new(registry.clone())));
    state.tenant_registry = Some(registry.clone());
    state.auth = Some(auth);
    tenancy::recover_at_startup(&state).await.unwrap();
    seed_raw(&*registry.store("default").unwrap()).await;
    let jobs = &state.jobs;
    jobs.cleanup.arm();
    jobs.panic_worker_once();
    let id = admit(&state, "default")
        .await
        .scope(jobs.submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "read-first",
            JobKind::ConstructEvaluate,
            eval_input("pharma"),
        ))
        .await
        .unwrap()
        .job
        .header
        .id;
    assert_eq!(wait_terminal(&state, &id).await.status, JobStatus::Failed);
    jobs.cleanup.wait().await;
    let retry = || {
        jobs.retry(
            state.clone(),
            "default",
            "default",
            &id,
            JobActor::request(None),
            "read-retry",
            RetryMode::Restart,
            None,
        )
    };
    let queued = admit(&state, "default").await.scope(retry()).await.unwrap();
    assert_eq!(queued.job.status, JobStatus::Queued);
    assert!(!queued.replayed);
    assert!(jobs.tenant_worker_active("default"));
    // The retry scope (including its store pin) has ended before admission of bravo.
    admit(&state, "bravo")
        .await
        .scope(async {
            assert!(matches!(
                registry.store("default"),
                Err(CogniGraphError::CapacityExceeded(_))
            ));
            jobs.cleanup.release();
            // The previous attempt must hand off even though its store is busy.
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while jobs.metrics.dispatches.load(Ordering::Relaxed) < 2 {
                    assert!(
                        jobs.tenant_worker_active("default"),
                        "retry lost its scheduling key"
                    );
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            if shutdown {
                tokio::time::timeout(std::time::Duration::from_secs(2), jobs.shutdown())
                    .await
                    .unwrap();
                assert!(!jobs.tenant_worker_active("default"));
            } else {
                // A waiting tenant cannot block a ready one.
                seed_raw(&*registry.store("bravo").unwrap()).await;
                let inc = JobManager::tenant_incarnation(&state, "bravo")
                    .await
                    .unwrap();
                let ready = jobs
                    .submit(
                        state.clone(),
                        "bravo".into(),
                        inc.clone(),
                        JobActor::request(None),
                        "ready",
                        JobKind::ConstructEvaluate,
                        eval_input("pharma"),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    wait_terminal_in(&state, "bravo", &inc, &ready.job.id)
                        .await
                        .status,
                    JobStatus::Succeeded
                );
                assert!(jobs.tenant_worker_active("default"));
            }
        })
        .await;
    wait_unscheduled(&state).await;
    if shutdown {
        let pending = jobs.get("default", "default", &id).await.unwrap();
        assert_eq!(pending.status, JobStatus::Queued);
        assert_eq!(pending.attempt, 1);
        return;
    }
    let replay = admit(&state, "default").await.scope(retry()).await.unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.job.status, JobStatus::Succeeded);
    assert_eq!(replay.job.attempt, 2);
    assert_eq!(replay.job.retry_requests.len(), 1);
    assert!(jobs.active_jobs.lock().unwrap().slots.is_empty());
    assert!(jobs.scheduled.lock().unwrap().is_empty());
    jobs.shutdown().await;
}

#[tokio::test]
async fn canceling_a_retry_during_cleanup_releases_the_key() {
    let state = seeded().await;
    let jobs = &state.jobs;
    jobs.cleanup.arm();
    jobs.panic_worker_once();
    let id = jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            "failed",
            JobKind::ConstructEvaluate,
            eval_input("pharma"),
        )
        .await
        .unwrap()
        .job
        .header
        .id;
    jobs.cleanup.wait().await;
    jobs.retry(
        state.clone(),
        "default",
        "default",
        &id,
        JobActor::request(None),
        "retry",
        RetryMode::Restart,
        None,
    )
    .await
    .unwrap();
    jobs.cancel("default", "default", &id, JobActor::request(None), None)
        .await
        .unwrap();
    jobs.cleanup.release();
    wait_unscheduled(&state).await;
    let done = jobs.get("default", "default", &id).await.unwrap();
    assert_eq!(done.status, JobStatus::Canceled);
    assert_eq!(done.attempt, 1);
    assert_eq!(jobs.metrics.dispatches.load(Ordering::Relaxed), 1);
    assert!(jobs.active_jobs.lock().unwrap().slots.is_empty());
    jobs.shutdown().await;
}
