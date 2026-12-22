//! Tenant admission precedes idempotent job replay.
use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn replay_needs_an_open_tenant_store_even_after_recovery() {
    let control = Arc::new(NativeBackend::new());
    let disk = Disk::default();
    let (bad, good) = two_tenants(&control, &disk).await;
    seed(&disk, "tgood").await;
    let state = one_slot(&control, &disk)
        .await
        .with_jwt(SECRET.to_string(), 3600);
    state.jobs.configure_governance(10, 10, 86_400, 100);
    let auth = state.auth.clone().unwrap();
    auth.pending_work_complete().await.unwrap();
    recover_at_startup(&state).await.unwrap();
    ensure_recovered(&state, "tbad", &bad).await.unwrap();
    ensure_recovered(&state, "tgood", &good).await.unwrap();
    for tenant in state.tenant_recovery.deferred() {
        let inc = JobManager::tenant_incarnation(&state, &tenant)
            .await
            .unwrap();
        ensure_recovered(&state, &tenant, &inc).await.unwrap();
    }
    assert!(state.tenant_recovery.deferred().is_empty());
    let user = auth
        .create_user_in("tgood-admin", "password", Role::Admin, "tgood")
        .await
        .unwrap();
    let token = cognigraph_auth::jwt::issue(&user, 0, SECRET, 3600);
    let guard = axum::middleware::from_fn_with_state(
        (
            state.clone(),
            ScopePolicy {
                read: Scope::Admin,
                write: Scope::Admin,
            },
        ),
        check,
    );
    let app: Router = crate::routes::jobs::router()
        .route_layer(guard)
        .with_state(state.clone());
    let ask = || async {
        let body = json!({"kind":"construct.evaluate","input":{"space_type":"pharma","eval":{"space_id":"pharma","expected":[],"forbidden":[]}}});
        let req = Request::post("/")
            .header("authorization", format!("Bearer {token}"))
            .header("idempotency-key", "stable")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let retry = res.headers().get("retry-after").cloned();
        let out: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(res.into_body(), 1 << 20)
                .await
                .unwrap(),
        )
        .unwrap();
        if status == StatusCode::TOO_MANY_REQUESTS {
            assert_eq!(retry.unwrap(), "1");
            assert!(
                out["error"]
                    .as_str()
                    .unwrap()
                    .contains("open tenant stores are in use"),
                "{out}"
            );
        }
        (status, out)
    };
    let (status, details) = ask().await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let id = details["job"]["id"].as_str().unwrap();
    assert!(finished(&state, "tgood", &good, id).await);
    // The terminal write can precede release of the worker’s store handle.
    assert!(state.jobs.drain_tenant("tgood").await);
    let (status, replay) = ask().await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replay["job"]["id"], id);
    assert_eq!(replay["replayed"], true);
    let pin = state
        .tenant_registry
        .as_ref()
        .unwrap()
        .store("tbad")
        .unwrap();
    assert_eq!(ask().await.0, StatusCode::TOO_MANY_REQUESTS);
    drop(pin);
    let (status, replay) = ask().await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replay["job"]["id"], id);
    assert_eq!(replay["replayed"], true);
    state.jobs.shutdown().await;
}
