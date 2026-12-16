//! Admin operations: hot backup and restore via full JSON snapshots.
//! Mounted behind the Admin scope; the snapshot format is the native
//! backend's export/import payload (see docs/operations.md).

#[cfg(feature = "enterprise")]
use axum::extract::Path;
use axum::extract::{DefaultBodyLimit, Extension, State};
use axum::routing::{get, post};
use axum::{Json, Router};

use cognigraph_auth::{Role, User};
use cognigraph_core::CogniGraphError;
#[cfg(feature = "enterprise")]
use serde::Deserialize;

use crate::error::AppError;
use crate::state::AppState;
#[cfg(feature = "enterprise")]
use crate::tenancy::current_tenant;

pub fn router() -> Router<AppState> {
    router_with_import_limit(cognigraph_core::snapshot::IMPORT_BODY_LIMIT)
}

/// The admin routes with an import body limit. Imports carry databases, so
/// the limit lifts axum's 2 MB default; a larger snapshot is sent in parts
/// (`cognigraph import` does so), since import is additive.
fn router_with_import_limit(import_limit: usize) -> Router<AppState> {
    let router = Router::new()
        .route("/export", get(export_snapshot))
        .route("/import", post(import_snapshot))
        .layer(DefaultBodyLimit::max(import_limit))
        // Body limit only wraps the routes above it; logs takes no body.
        .route("/logs", get(recent_logs));
    #[cfg(feature = "enterprise")]
    let router = router
        .route(
            "/artifact-custody/evidence/{id}",
            get(artifact_recovery_plan),
        )
        .route("/jobs/status", get(job_status))
        .route("/jobs/reconcile", post(reconcile_jobs))
        .route("/jobs/recover", post(recover_jobs))
        .route("/jobs/archive", post(archive_jobs))
        .route(
            "/promotions/status",
            get(crate::routes::promotions::operator_status),
        )
        .route(
            "/promotions/reconcile",
            post(crate::routes::promotions::reconcile),
        )
        .route(
            "/promotions/recover",
            post(crate::routes::promotions::recover),
        );
    router
}

#[cfg(feature = "enterprise")]
async fn artifact_recovery_plan(
    State(state): State<AppState>,
    user: Option<Extension<User>>,
    Path(evidence_id): Path<String>,
) -> Result<Json<cognigraph_artifacts::ArtifactRecoveryPlanV1>, AppError> {
    crate::routes::governance::require_live_role(&state, user, Role::Admin).await?;
    let tenant = current_tenant();
    let incarnation = crate::jobs::JobManager::tenant_incarnation(&state, &tenant).await?;
    Ok(Json(
        crate::artifact_custody::derive_recovery_plan(
            &state.promotions,
            &tenant,
            &incarnation,
            &evidence_id,
            state.artifact_max_custody_bytes,
        )
        .await?,
    ))
}

#[cfg(feature = "enterprise")]
async fn job_status(State(state): State<AppState>) -> Result<Json<serde_json::Value>, AppError> {
    let tenant = current_tenant();
    let incarnation = crate::jobs::JobManager::tenant_incarnation(&state, &tenant).await?;
    Ok(Json(
        state
            .jobs
            .operator_status(&state, &tenant, &incarnation)
            .await?,
    ))
}

#[derive(Default, Deserialize)]
#[cfg(feature = "enterprise")]
struct ReconcileJobsRequest {
    #[serde(default)]
    dry_run: bool,
    limit: Option<usize>,
    cursor: Option<String>,
}

#[cfg(feature = "enterprise")]
async fn reconcile_jobs(
    State(state): State<AppState>,
    Json(request): Json<ReconcileJobsRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    let tenant = current_tenant();
    let incarnation = crate::jobs::JobManager::tenant_incarnation(&state, &tenant).await?;
    let result = state
        .jobs
        .reconcile(
            &tenant,
            &incarnation,
            request.dry_run,
            request.limit.unwrap_or(100),
            request.cursor.as_deref(),
        )
        .await?;
    Ok(Json(
        serde_json::to_value(result).map_err(cognigraph_core::CogniGraphError::from)?,
    ))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg(feature = "enterprise")]
struct RecoverJobsRequest {
    #[serde(default)]
    dry_run: bool,
}

/// Finish this tenant's stranded jobs: records left `Running` or
/// `CancelRequested` with no worker, typically because the failure
/// transition could not be written. Works in single-tenant mode too. A
/// tenant fenced by a failed recovery is recovered again first; a dry run
/// of such a tenant is refused, because only that retry could show what
/// recovery would do and the retry writes records and resumes work.
#[cfg(feature = "enterprise")]
async fn recover_jobs(
    State(state): State<AppState>,
    Json(request): Json<RecoverJobsRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    let tenant = current_tenant();
    let incarnation = crate::jobs::JobManager::tenant_incarnation(&state, &tenant).await?;
    // A dry run never retries the recovery: the retry writes records and
    // resumes work.
    if !request.dry_run {
        crate::tenancy::retry_failed_recovery(&state, &tenant, &incarnation).await?;
    } else if let Some(error) = state.tenant_recovery.failure(&tenant, &incarnation) {
        return Err(AppError(
            cognigraph_core::CogniGraphError::DocumentConflict(format!(
                "tenant `{tenant}` is fenced by a failed recovery ({error}); a dry_run cannot preview it, because only retrying the recovery shows what it would do. POST /api/admin/jobs/recover without dry_run to retry it"
            )),
        ));
    }
    let result = state
        .jobs
        .recover_stranded(&state, &tenant, &incarnation, request.dry_run)
        .await?;
    Ok(Json(serde_json::json!({
        "dry_run": result.dry_run,
        "count": result.jobs.len(),
        "jobs": result.jobs,
    })))
}

#[derive(Default, Deserialize)]
#[cfg(feature = "enterprise")]
struct ArchiveJobsRequest {
    before_ms: Option<u64>,
    limit: Option<usize>,
    cursor: Option<String>,
    #[serde(default)]
    dry_run: bool,
    reason: Option<String>,
}

#[cfg(feature = "enterprise")]
async fn archive_jobs(
    State(state): State<AppState>,
    user: Option<Extension<User>>,
    Json(request): Json<ArchiveJobsRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    let tenant = current_tenant();
    let incarnation = crate::jobs::JobManager::tenant_incarnation(&state, &tenant).await?;
    let result = state
        .jobs
        .archive_terminal(
            &tenant,
            &incarnation,
            crate::jobs::JobActor::request(user.as_ref().map(|Extension(user)| user)),
            request.before_ms,
            request.limit,
            request.cursor.as_deref(),
            request.dry_run,
            request.reason,
        )
        .await?;
    Ok(Json(
        serde_json::to_value(result).map_err(cognigraph_core::CogniGraphError::from)?,
    ))
}

/// Recent non-2xx responses (the console's server-logs panel). Scoped to
/// the caller's tenant plus unattributed events (requests with no valid
/// caller, unknown routes). On a multi-tenant server an unattributed event
/// may be another tenant's request, so its path is redacted to the route: a
/// tenant admin never sees another tenant's request paths.
/// With auth disabled there is no caller tenant, so everything shows.
async fn recent_logs(
    State(state): State<AppState>,
    user: Option<Extension<User>>,
) -> Json<serde_json::Value> {
    let tenant = user.as_ref().map(|Extension(user)| user.tenant.as_str());
    // Only an Enterprise server with isolated tenant stores is multi-tenant.
    #[cfg(feature = "enterprise")]
    let multi_tenant = state.tenant_registry.is_some();
    #[cfg(not(feature = "enterprise"))]
    let multi_tenant = false;
    let events = state.recent_errors.snapshot(tenant, multi_tenant);
    Json(serde_json::json!({
        "events": events,
        "count": events.len(),
    }))
}

/// Stream the backend's snapshot chunks as the response body. Each chunk is
/// produced on a blocking thread; a store-backed Native backend reads them
/// from one read transaction, so writers do not wait and memory stays at a
/// chunk. A failure after the first byte ends the body early: clients must
/// check that the snapshot is complete (`cognigraph export` does).
async fn export_snapshot(
    State(state): State<AppState>,
    user: Option<Extension<User>>,
) -> Result<axum::response::Response, AppError> {
    use axum::response::IntoResponse as _;

    require_snapshot_admin(user)?;
    let filter = crate::snapshot_host_rows::HostRows::read(state.auth.as_deref())
        .await?
        .export_filter();
    let backend = state.backend.clone();
    let chunks = crate::offload::off_runtime(move || async move {
        backend.export_snapshot_chunks_where(filter).await
    })
    .await?;
    let stream = futures_util::stream::unfold(Some(chunks), |chunks| async move {
        let mut chunks = chunks?;
        let (next, chunks) = tokio::task::spawn_blocking(move || (chunks.next(), chunks))
            .await
            .ok()?;
        match next? {
            Ok(bytes) => Some((Ok(bytes), Some(chunks))),
            Err(error) => {
                tracing::error!(%error, "snapshot export stopped");
                Some((Err(std::io::Error::other(error.to_string())), None))
            }
        }
    });
    Ok((
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        axum::body::Body::from_stream(stream),
    )
        .into_response())
}

#[cfg(feature = "enterprise")]
async fn import_snapshot(
    State(state): State<AppState>,
    user: Option<Extension<User>>,
    Json(snapshot): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_snapshot_admin(user)?;
    crate::snapshot_host_rows::HostRows::read(state.auth.as_deref())
        .await?
        .refuse_import(&snapshot)?;
    // Once admitted, the import runs to its end in a task of its own: a
    // client that goes away, or the request deadline, must not stop it
    // between pausing the tenant's jobs and resuming them.
    let context = crate::tenancy::TenantContext::capture(current_tenant());
    tokio::spawn(context.scope(import_admitted_snapshot(state, snapshot)))
        .await
        .unwrap_or_else(|error| {
            Err(AppError(CogniGraphError::BackendError(format!(
                "snapshot import task failed: {error}"
            ))))
        })
}

#[cfg(feature = "enterprise")]
async fn import_admitted_snapshot(
    state: AppState,
    snapshot: serde_json::Value,
) -> Result<Json<serde_json::Value>, AppError> {
    let _neuron_guard = state.neuron_lifecycle.lock().await;
    if snapshot_has_nonterminal_jobs(&snapshot)? {
        return Err(AppError(
            cognigraph_core::CogniGraphError::DocumentConflict(
                "snapshot contains nonterminal durable jobs; complete or cancel them before import"
                    .into(),
            ),
        ));
    }
    let tenant = current_tenant();
    let incarnation = crate::jobs::JobManager::tenant_incarnation(&state, &tenant).await?;
    let Some(_pause) = state
        .jobs
        .pause_tenant_if_idle(&tenant, &incarnation)
        .await?
    else {
        return Err(AppError(
            cognigraph_core::CogniGraphError::DocumentConflict(
                "tenant is paused or has pending job work or cleanup; retry import when idle"
                    .into(),
            ),
        ));
    };
    let collections = snapshot
        .get("collections")
        .and_then(|c| c.as_object())
        .map(|c| c.len())
        .unwrap_or(0);
    let import_result = state
        .promotions
        .import_snapshot(&tenant, &incarnation, snapshot)
        .await;
    // The backend stores a snapshot in one commit, but post-import
    // validation can fail after that commit. Clear cached reads after every
    // attempt, not only after the success path.
    if let Some(cache) = &state.cache {
        cache.clear().await;
    }
    // Only the importing tenant's own promotion health decides whether its
    // jobs may run again: another tenant's degraded authority is no reason
    // to keep this queue closed.
    if let Err(error) = import_result {
        if let Err(degraded) = state.promotions.ensure_mutations_healthy(&tenant) {
            state
                .jobs
                .fence_failed_import(&tenant, &error, &degraded.to_string());
        }
        return Err(AppError(error));
    }
    state
        .jobs
        .recover_after_import(&state, &tenant, &incarnation)
        .await
        .map_err(crate::tenancy::stored_authority_error)?;
    crate::tenancy::jobs_recovered_by_import(&state, &tenant, &incarnation);
    Ok(Json(serde_json::json!({
        "status": "imported",
        "collections": collections,
    })))
}

#[cfg(not(feature = "enterprise"))]
async fn import_snapshot(
    State(state): State<AppState>,
    user: Option<Extension<User>>,
    Json(snapshot): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, AppError> {
    require_snapshot_admin(user)?;
    crate::snapshot_host_rows::HostRows::read(state.auth.as_deref())
        .await?
        .refuse_import(&snapshot)?;
    crate::edition::validate_snapshot(&snapshot)?;
    let result = state.backend.import_snapshot(&snapshot).await;
    if let Some(cache) = &state.cache {
        cache.clear().await;
    }
    result?;
    Ok(Json(
        serde_json::json!({"status": "imported", "collections": snapshot["collections"].as_object().map_or(0, |c| c.len())}),
    ))
}

fn require_snapshot_admin(user: Option<Extension<User>>) -> Result<(), AppError> {
    match user {
        Some(Extension(user)) if user.role == Role::Admin => Ok(()),
        _ => Err(AppError(CogniGraphError::Forbidden(
            "snapshot operations require authentication to be enabled and an Admin token".into(),
        ))),
    }
}

/// Whether the snapshot brings a job that is not finished. A job header that
/// does not parse is an error of its own, naming it.
#[cfg(feature = "enterprise")]
fn snapshot_has_nonterminal_jobs(snapshot: &serde_json::Value) -> Result<bool, CogniGraphError> {
    for (collection, archived) in [
        ("_cognigraph_jobs", false),
        ("_cognigraph_job_archive", true),
    ] {
        let Some(entry) = snapshot.pointer(&format!("/collections/{collection}")) else {
            continue;
        };
        cognigraph_core::snapshot::check_collection_entry(collection, entry)?;
        let Some(documents) = entry
            .get("documents")
            .and_then(serde_json::Value::as_object)
        else {
            continue;
        };
        for (key, document) in documents {
            let job = crate::jobs::JobHeader::deserialize(document).map_err(|error| {
                crate::stored_record::unparseable_import(collection, key, error)
            })?;
            if !job.status.terminal()
                || if archived {
                    crate::jobs::validate_archive_record(&job).is_err()
                } else {
                    job.archived_at_ms.is_some()
                }
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
#[path = "admin_import_limit_tests.rs"]
mod import_limit_tests;

#[cfg(test)]
#[path = "admin_export_tests.rs"]
mod export_tests;

#[cfg(test)]
#[path = "admin_import_identity_tests.rs"]
mod import_identity_tests;

#[cfg(all(test, feature = "enterprise"))]
#[path = "admin_import_unparseable_tests.rs"]
mod import_unparseable_tests;

#[cfg(test)]
#[path = "admin_host_rows_tests.rs"]
mod host_rows_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "enterprise")]
    use axum::response::IntoResponse;
    #[cfg(feature = "enterprise")]
    use cognigraph_auth::AuthProvider;
    use cognigraph_core::GraphBackend;
    use cognigraph_native::NativeBackend;
    use serde_json::json;
    #[cfg(feature = "enterprise")]
    use std::sync::Arc;

    fn admin() -> Option<Extension<User>> {
        Some(Extension(User {
            username: "admin".into(),
            role: Role::Admin,
            tenant: "default".into(),
            key: "admin".into(),
        }))
    }

    #[tokio::test]
    #[cfg(feature = "enterprise")]
    async fn artifact_recovery_plan_requires_a_live_admin_before_evidence_lookup() {
        let missing_evidence = "a".repeat(64);
        let backend = Arc::new(NativeBackend::new());
        let auth = Arc::new(AuthProvider::new(backend.clone()).await.unwrap());
        let admin = auth
            .create_user("custody-admin", "password", Role::Admin)
            .await
            .unwrap();
        let viewer = auth
            .create_user("custody-viewer", "password", Role::Viewer)
            .await
            .unwrap();
        let mut state = AppState::new_shared(backend);
        state.auth = Some(auth);

        let unauthenticated =
            artifact_recovery_plan(State(state.clone()), None, Path(missing_evidence.clone()))
                .await
                .unwrap_err()
                .into_response();
        assert_eq!(
            unauthenticated.status(),
            axum::http::StatusCode::UNAUTHORIZED
        );

        let wrong_role = artifact_recovery_plan(
            State(state.clone()),
            Some(Extension(viewer)),
            Path(missing_evidence.clone()),
        )
        .await
        .unwrap_err()
        .into_response();
        assert_eq!(wrong_role.status(), axum::http::StatusCode::FORBIDDEN);

        let missing = crate::tenancy::CURRENT_TENANT
            .scope(
                "default".into(),
                artifact_recovery_plan(
                    State(state.clone()),
                    Some(Extension(admin)),
                    Path(missing_evidence),
                ),
            )
            .await
            .unwrap_err()
            .into_response();
        assert_eq!(missing.status(), axum::http::StatusCode::NOT_FOUND);
        #[cfg(feature = "enterprise")]
        state.jobs.shutdown().await;
    }

    #[tokio::test]
    async fn export_import_roundtrip_via_routes() {
        let source = NativeBackend::new();
        source
            .create_document("docs", json!({"_key": "a", "title": "Alpha"}))
            .await
            .unwrap();
        source
            .upsert_edge("rels", "docs/a", "docs/a", "self", json!({}))
            .await
            .unwrap();
        let state = AppState::new(source);
        assert!(export_snapshot(State(state.clone()), None).await.is_err());
        let response = export_snapshot(State(state), admin())
            .await
            .unwrap_or_else(|_| panic!("export failed"));
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let snapshot: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

        let target_state = AppState::new(NativeBackend::new());
        assert!(
            import_snapshot(State(target_state.clone()), None, Json(snapshot.clone()))
                .await
                .is_err()
        );
        let response = import_snapshot(State(target_state.clone()), admin(), Json(snapshot))
            .await
            .unwrap_or_else(|_| panic!("import failed"))
            .0;
        assert_eq!(response["status"], "imported");
        assert_eq!(response["collections"], 2);
        let doc = target_state
            .backend
            .get_document("docs", "a")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(doc["title"], "Alpha");
    }

    #[tokio::test]
    #[cfg(feature = "enterprise")]
    async fn snapshot_import_accepts_valid_terminal_jobs_and_rejects_unsafe_records() {
        let state = AppState::new(NativeBackend::new());
        let submission = state
            .jobs
            .submit(
                state.clone(),
                "default".into(),
                "default".into(),
                crate::jobs::JobActor::request(None),
                "snapshot-terminal-r1",
                crate::jobs::JobKind::ConstructEvaluate,
                json!({
                    "space_type": "snapshot-probe",
                    "eval": {
                        "space_id": "snapshot-probe",
                        "expected": [],
                        "forbidden": []
                    }
                }),
            )
            .await
            .unwrap();
        for _ in 0..200 {
            let job = state
                .jobs
                .get("default", "default", &submission.job.id)
                .await
                .unwrap();
            if job.status == crate::jobs::JobStatus::Succeeded {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        let snapshot = state.backend.export_snapshot().await.unwrap();
        assert!(!snapshot_has_nonterminal_jobs(&snapshot).unwrap());

        let mut active = snapshot.clone();
        let documents = active
            .pointer_mut("/collections/_cognigraph_jobs/documents")
            .and_then(serde_json::Value::as_object_mut)
            .unwrap();
        documents.values_mut().next().unwrap()["status"] = json!("running");
        assert!(snapshot_has_nonterminal_jobs(&active).unwrap());

        let mut marked_hot = snapshot.clone();
        marked_hot
            .pointer_mut("/collections/_cognigraph_jobs/documents")
            .and_then(serde_json::Value::as_object_mut)
            .unwrap()
            .values_mut()
            .next()
            .unwrap()["archived_at_ms"] = json!(1);
        assert!(snapshot_has_nonterminal_jobs(&marked_hot).unwrap());

        let archived_without_event = snapshot
            .pointer("/collections/_cognigraph_jobs")
            .cloned()
            .unwrap();
        let mut archived_without_event = json!({
            "collections": {
                "_cognigraph_job_archive": archived_without_event
            }
        });
        archived_without_event
            .pointer_mut("/collections/_cognigraph_job_archive/documents")
            .and_then(serde_json::Value::as_object_mut)
            .unwrap()
            .values_mut()
            .next()
            .unwrap()["archived_at_ms"] = json!(1);
        assert!(snapshot_has_nonterminal_jobs(&archived_without_event).unwrap());

        for malformed in [
            json!({"status": "succeeded"}),
            json!({"status": "unknown"}),
            json!({}),
        ] {
            let snapshot = json!({
                "collections": {
                    "_cognigraph_jobs": {"documents": {"job-1": malformed}}
                }
            });
            let error = snapshot_has_nonterminal_jobs(&snapshot).unwrap_err();
            assert!(error.to_string().contains("`_cognigraph_jobs/job-1`"));
        }
        for name in ["_cognigraph_jobs", "_cognigraph_job_archive"] {
            let empty = json!({"collections":{(name):{"type":"document"}}});
            assert!(!snapshot_has_nonterminal_jobs(&empty).unwrap());
            let invalid = json!({"collections":{(name):{"documents":null}}});
            assert!(matches!(
                snapshot_has_nonterminal_jobs(&invalid),
                Err(CogniGraphError::ValidationError(_))
            ));
        }
        let no_jobs = json!({"collections": {"documents": {"documents": {}}}});
        assert!(!snapshot_has_nonterminal_jobs(&no_jobs).unwrap());
        #[cfg(feature = "enterprise")]
        state.jobs.shutdown().await;
    }

    /// The logs endpoint shows the caller's tenant events plus untenanted
    /// ones, and hides other tenants' — the cross-tenant path leak the
    /// design forbids.
    #[tokio::test]
    async fn logs_are_scoped_to_the_callers_tenant() {
        use crate::hardening::ErrorEvent;
        use cognigraph_auth::{Role, User};

        let state = AppState::new(NativeBackend::new());
        let event = |tenant: Option<&str>, path: &str| ErrorEvent {
            seq: 0,
            at: 0,
            method: "GET".into(),
            path: path.into(),
            status: 404,
            latency_ms: 1,
            message: "not found".into(),
            tenant: tenant.map(str::to_string),
        };
        state
            .recent_errors
            .record(event(Some("acme"), "/api/documents/acme_secret/x"));
        state
            .recent_errors
            .record(event(Some("dailymed"), "/api/documents/labels/y"));
        state.recent_errors.record(event(None, "/api/auth/login")); // a 401, no tenant

        let caller = User {
            username: "admin".into(),
            role: Role::Admin,
            tenant: "acme".into(),
            key: "k".into(),
        };
        let Json(body) = recent_logs(State(state.clone()), Some(Extension(caller))).await;
        let paths: Vec<&str> = body["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["path"].as_str().unwrap())
            .collect();
        assert!(paths.contains(&"/api/documents/acme_secret/x"), "{paths:?}");
        assert!(paths.contains(&"/api/auth/login"), "{paths:?}");
        assert!(
            !paths.contains(&"/api/documents/labels/y"),
            "acme must not see dailymed's paths: {paths:?}"
        );

        // No caller (auth disabled) sees everything.
        let Json(all) = recent_logs(State(state), None).await;
        assert_eq!(all["count"], 3);
    }
}

#[cfg(all(test, feature = "enterprise"))]
#[path = "admin_job_recovery_tests.rs"]
mod job_recovery_tests;

#[cfg(all(test, feature = "enterprise"))]
#[path = "admin_fence_recovery_tests.rs"]
mod fence_recovery_tests;

#[cfg(all(test, feature = "enterprise"))]
#[path = "admin_import_fence_tests.rs"]
mod import_fence_tests;

#[cfg(all(test, feature = "enterprise"))]
#[path = "admin_import_detach_tests.rs"]
mod import_detach_tests;
