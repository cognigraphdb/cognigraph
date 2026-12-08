use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use cognigraph_embeddings::completion::CompletionProvider;
use cognigraph_native::NativeBackend;
use tokio::sync::Notify;

use super::*;

#[derive(Default)]
struct CountingProvider {
    calls: AtomicUsize,
    entered: Notify,
    release: Option<Notify>,
}

#[async_trait]
impl CompletionProvider for CountingProvider {
    async fn complete_json(
        &self,
        _system: &str,
        _user: &str,
        _schema: &Value,
    ) -> anyhow::Result<Value> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.entered.notify_one();
        if let Some(release) = &self.release {
            release.notified().await;
        }
        Ok(json!({"facts": []}))
    }

    fn model_name(&self) -> &str {
        "directed-test"
    }
}

fn request(space: &str) -> DirectedRequest {
    DirectedRequest {
        space_type: space.into(),
        taxonomy: vec![DirectedRelation {
            relation: "SUPPLIES".into(),
            description: "one company supplies another".into(),
            require_in_sentence: vec!["supplies".into()],
        }],
        chunks: vec![Chunk {
            id: "directed-chunk".into(),
            title: String::new(),
            text: "Acme supplies Beta.".into(),
        }],
    }
}

#[tokio::test]
async fn undeployed_space_accepts_directed_ingestion_and_releases_transition() {
    let mut state = AppState::new(NativeBackend::new());
    let provider = Arc::new(CountingProvider::default());
    state.completion = Some(provider.clone());
    let Json(result) = directed(State(state.clone()), None, Json(request("directed-open")))
        .await
        .unwrap();
    assert_eq!(result["chunks"], 1);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
    assert!(
        state
            .backend
            .get_document(SPACE_TYPES, "directed-open")
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(
        state
            .backend
            .list_documents("chunks", None, None)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        state
            .promotions
            .transition_lock
            .try_lock(&current_tenant())
            .is_ok()
    );
}

#[tokio::test]
async fn paused_tenant_rejects_directed_before_space_creation_or_completion() {
    let mut state = AppState::new(NativeBackend::new());
    let provider = Arc::new(CountingProvider::default());
    state.completion = Some(provider.clone());
    state.promotions.pause_tenant(&current_tenant()).await;
    let before = state.backend.export_snapshot().await.unwrap();
    let err = directed(State(state.clone()), None, Json(request("directed-paused")))
        .await
        .unwrap_err();
    assert!(matches!(err.0, CogniGraphError::Forbidden(_)), "{err:?}");
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
    assert_eq!(state.backend.export_snapshot().await.unwrap(), before);
}

#[tokio::test]
async fn degraded_authority_rejects_directed_before_space_creation_or_completion() {
    let mut state = AppState::new(NativeBackend::new());
    let provider = Arc::new(CountingProvider::default());
    state.completion = Some(provider.clone());
    state
        .promotions
        .errors
        .lock()
        .unwrap()
        .insert(current_tenant(), "synthetic recovery failure".into());
    let before = state.backend.export_snapshot().await.unwrap();
    let err = directed(
        State(state.clone()),
        None,
        Json(request("directed-degraded")),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err.0, CogniGraphError::ConnectionError(_)),
        "{err:?}"
    );
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
    assert_eq!(state.backend.export_snapshot().await.unwrap(), before);
}

/// Start a directed request whose provider blocks, and return once the
/// completion is in flight, with the request still pending.
async fn directed_in_flight(
    state: &AppState,
    tenant: &str,
    space: &str,
) -> (
    Arc<CountingProvider>,
    tokio::task::JoinHandle<Result<Json<Value>, AppError>>,
) {
    let provider = Arc::new(CountingProvider {
        release: Some(Notify::new()),
        ..Default::default()
    });
    let mut directed_state = state.clone();
    directed_state.completion = Some(provider.clone());
    let watched = provider.clone();
    let entered = watched.entered.notified();
    tokio::pin!(entered);
    entered.as_mut().enable();
    let ingestion = tokio::spawn(crate::tenancy::CURRENT_TENANT.scope(
        tenant.to_string(),
        directed(State(directed_state), None, Json(request(space))),
    ));
    tokio::time::timeout(Duration::from_secs(5), entered)
        .await
        .expect("directed ingestion did not reach its provider");
    (provider, ingestion)
}

#[tokio::test]
async fn the_completion_runs_outside_the_transition_boundary() {
    let state = AppState::new(NativeBackend::new());
    let (provider, ingestion) =
        directed_in_flight(&state, &current_tenant(), "in-flight-open").await;
    assert!(
        state
            .promotions
            .transition_lock
            .try_lock(&current_tenant())
            .is_ok(),
        "the transition boundary is held while the completion is in flight"
    );
    // Another tenant's promotion read and ingest finish while the model is
    // still answering.
    let target = crate::promotions::PromotionTarget {
        space_type: "other-space".into(),
        channel: "stable".into(),
    };
    let read = tokio::time::timeout(
        Duration::from_secs(2),
        state.promotions.current("other", "other", &target),
    )
    .await
    .expect("a promotion read waited for the directed completion");
    assert!(read.unwrap().is_none());
    let space = SpaceType {
        id: "other-space".into(),
        name: "other-space".into(),
        version: 1,
        description: String::new(),
        entities: Vec::new(),
        relation_rules: Vec::new(),
    };
    let chunk = Chunk {
        id: "other-chunk".into(),
        title: String::new(),
        text: "Nothing to ground.".into(),
    };
    let ingested = tokio::time::timeout(
        Duration::from_secs(2),
        state.promotions.ingest_unmaterialized_chunks(
            &*state.managed_backend,
            ("other", "other"),
            "other-space",
            &space,
            std::slice::from_ref(&chunk),
            &[],
        ),
    )
    .await
    .expect("an ingest waited for the directed completion");
    assert_eq!(ingested.unwrap(), 0);
    // Nothing of the directed request is written before the model answers.
    assert!(
        state
            .backend
            .get_document(SPACE_TYPES, "in-flight-open")
            .await
            .unwrap()
            .is_none()
    );

    provider.release.as_ref().unwrap().notify_one();
    let Json(result) = ingestion.await.unwrap().unwrap();
    assert_eq!(result["chunks"], 1);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
    assert!(
        state
            .backend
            .get_document(SPACE_TYPES, "in-flight-open")
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn a_pause_during_the_completion_wins_and_nothing_is_written() {
    let state = AppState::new(NativeBackend::new());
    let before = state.backend.export_snapshot().await.unwrap();
    let (provider, ingestion) =
        directed_in_flight(&state, &current_tenant(), "in-flight-paused").await;
    tokio::time::timeout(
        Duration::from_secs(2),
        state.promotions.pause_tenant(&current_tenant()),
    )
    .await
    .expect("pausing the tenant waited for the directed completion");
    provider.release.as_ref().unwrap().notify_one();
    let err = ingestion.await.unwrap().unwrap_err();
    assert!(matches!(err.0, CogniGraphError::Forbidden(_)), "{err:?}");
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
    assert_eq!(state.backend.export_snapshot().await.unwrap(), before);
}

#[tokio::test]
async fn a_tenant_recreated_during_the_completion_gets_nothing_written() {
    let backend = Arc::new(NativeBackend::new());
    let auth = cognigraph_auth::AuthProvider::new(backend.clone())
        .await
        .unwrap();
    auth.create_tenant("acme", None).await.unwrap();
    let state = AppState::new_shared(backend).with_auth(auth);
    let (provider, ingestion) = directed_in_flight(&state, "acme", "in-flight-acme").await;
    let auth = state.auth.as_ref().unwrap();
    assert!(auth.delete_tenant("acme").await.unwrap());
    auth.create_tenant("acme", None).await.unwrap();
    provider.release.as_ref().unwrap().notify_one();
    let err = ingestion.await.unwrap().unwrap_err();
    assert!(
        matches!(&err.0, CogniGraphError::DocumentConflict(message) if message.contains("re-created")),
        "{err:?}"
    );
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
    assert!(
        state
            .backend
            .get_document(SPACE_TYPES, "in-flight-acme")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        state
            .backend
            .list_documents("chunks", None, None)
            .await
            .map(|rows| rows.is_empty())
            .unwrap_or(true)
    );
}

/// Used by the signed M26 lifecycle test so this assertion exercises a real
/// generation and deployment, including all authority validation: a
/// deployment that lands while a directed completion is in flight completes
/// without waiting for it, and the directed request then writes nothing.
pub(crate) async fn deploy_during_directed<T>(
    state: &AppState,
    space: &str,
    deployment: impl Future<Output = Result<T, CogniGraphError>>,
) -> Result<T, CogniGraphError> {
    let before = state.backend.export_snapshot().await.unwrap();
    let (provider, ingestion) = directed_in_flight(state, &current_tenant(), space).await;
    let deployed = tokio::time::timeout(Duration::from_secs(5), deployment)
        .await
        .expect("deployment waited for a directed completion");
    let after_deployment = state.backend.export_snapshot().await.unwrap();
    assert_ne!(after_deployment, before, "the deployment wrote nothing");
    provider.release.as_ref().unwrap().notify_one();
    let err = ingestion.await.unwrap().unwrap_err();
    assert!(
        matches!(err.0, CogniGraphError::DocumentConflict(_)),
        "{err:?}"
    );
    assert!(
        err.0
            .to_string()
            .contains("active M26 materialized generation")
    );
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        state.backend.export_snapshot().await.unwrap(),
        after_deployment,
        "a directed completion that outlived a deployment wrote to the store"
    );
    deployed
}

pub(crate) async fn assert_materialized_fence(state: &AppState, space: &str) {
    let provider = Arc::new(CountingProvider::default());
    let mut directed_state = state.clone();
    directed_state.completion = Some(provider.clone());
    let before = state.backend.export_snapshot().await.unwrap();
    let err = directed(State(directed_state), None, Json(request(space)))
        .await
        .unwrap_err();
    assert!(
        matches!(err.0, CogniGraphError::DocumentConflict(_)),
        "{err:?}"
    );
    assert!(
        err.0
            .to_string()
            .contains("active M26 materialized generation")
    );
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
    assert_eq!(state.backend.export_snapshot().await.unwrap(), before);
}
