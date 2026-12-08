//! Side-view generation run through the dispatcher: batches checkpoint with
//! their written-row count, a provider error mid-run fails the job at the
//! last checkpoint and a resumed retry finishes without duplicating rows,
//! an empty regeneration keeps the rows it would have replaced, and a job
//! writes only into its own tenant's store.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

const TEXT: &str = "Meridian supplies Compound X.";

/// Answers with one pair per call; the call numbered `fail_at` (from 0)
/// fails once. `empty` answers every call with no pairs.
struct Pairs {
    calls: AtomicUsize,
    fail_at: Option<usize>,
    empty: bool,
}

impl Pairs {
    fn one() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            fail_at: None,
            empty: false,
        }
    }
}

#[async_trait::async_trait]
impl CompletionProvider for Pairs {
    async fn complete_json(&self, _: &str, _: &str, _: &Value) -> anyhow::Result<Value> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail_at == Some(call) {
            anyhow::bail!("scripted outage on call {call}");
        }
        if self.empty {
            return Ok(json!({"pairs": []}));
        }
        Ok(json!({"pairs": [{"question": format!("Question {call}?"), "answer": "Meridian"}]}))
    }
    fn model_name(&self) -> &str {
        "scripted"
    }
}

struct Vectors;

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for Vectors {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        Ok(texts.iter().map(|_| vec![0.25, 0.5, 0.75]).collect())
    }
}

async fn notes_state(notes: usize, pairs: Pairs) -> (Arc<NativeBackend>, AppState) {
    let raw = Arc::new(NativeBackend::new());
    seed_raw(&*raw).await;
    for n in 0..notes {
        raw.create_document("notes", json!({"_key": format!("n{n}"), "text": TEXT}))
            .await
            .unwrap();
    }
    let state = AppState::new_shared(raw.clone())
        .with_sideviews_completion(Arc::new(pairs))
        .with_embedder(Vectors);
    state.jobs.set_batch_size(1);
    (raw, state)
}

async fn submit(state: &AppState, key: &str, regenerate: bool) -> String {
    state
        .jobs
        .submit(
            state.clone(),
            "default".into(),
            "default".into(),
            JobActor::request(None),
            key,
            JobKind::SideviewsGenerate,
            json!({"collection": "notes", "count": 1, "regenerate": regenerate}),
        )
        .await
        .unwrap()
        .job
        .header
        .id
}

/// Side-view rows per parent key, from the store itself.
async fn rows_by_parent(raw: &dyn GraphBackend) -> HashMap<String, usize> {
    let mut rows = HashMap::new();
    for row in raw
        .list_documents(SIDE_VIEWS_COLLECTION, None, None)
        .await
        .unwrap_or_default()
    {
        let parent = row["document_id"].as_str().unwrap_or_default().to_string();
        *rows.entry(parent).or_insert(0) += 1;
    }
    rows
}

#[tokio::test]
async fn each_batch_checkpoints_with_the_rows_it_wrote() {
    let (raw, state) = notes_state(3, Pairs::one()).await;
    let id = submit(&state, "sv-batches", false).await;
    let job = wait_terminal(&state, &id).await;
    assert_eq!(job.status, JobStatus::Succeeded, "{:?}", job.error);
    assert_eq!(job.progress.completed, 3);
    assert_eq!(job.progress.side_views_written, 3);
    assert_eq!(job.result.as_ref().unwrap()["side_views_written"], 3);
    let rows = rows_by_parent(&*raw).await;
    for n in 0..3 {
        assert_eq!(rows.get(&format!("notes/n{n}")), Some(&1), "{rows:?}");
    }
    let row = &raw
        .list_documents(SIDE_VIEWS_COLLECTION, Some(1), None)
        .await
        .unwrap()[0];
    assert_eq!(row["kind"], "side_view");
    let key = row["_key"].as_str().unwrap();
    assert_eq!(
        raw.export_json().await.unwrap()["collections"][SIDE_VIEWS_COLLECTION]["documents"][key]["embedding"],
        json!([0.25, 0.5, 0.75])
    );
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_mid_run_provider_error_resumes_from_the_last_checkpoint() {
    let pairs = Pairs {
        fail_at: Some(1),
        ..Pairs::one()
    };
    let (raw, state) = notes_state(3, pairs).await;
    let id = submit(&state, "sv-resume", false).await;
    let failed = wait_terminal(&state, &id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    assert_eq!(failed.progress.completed, 1, "the first batch checkpointed");
    assert_eq!(failed.progress.side_views_written, 1);
    assert_eq!(rows_by_parent(&*raw).await.len(), 1);

    state
        .jobs
        .retry(
            state.clone(),
            "default",
            "default",
            &id,
            JobActor::request(None),
            "sv-resume-retry",
            RetryMode::Resume,
            None,
        )
        .await
        .unwrap();
    let resumed = wait_terminal(&state, &id).await;
    assert_eq!(resumed.status, JobStatus::Succeeded, "{:?}", resumed.error);
    assert_eq!(resumed.progress.completed, 3);
    assert_eq!(resumed.progress.side_views_written, 3);
    let rows = rows_by_parent(&*raw).await;
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(rows.values().all(|&n| n == 1), "no duplicates: {rows:?}");
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn an_empty_regeneration_keeps_the_rows_it_would_replace() {
    let (raw, state) = notes_state(2, Pairs::one()).await;
    let first = submit(&state, "sv-first", false).await;
    assert_eq!(
        wait_terminal(&state, &first).await.status,
        JobStatus::Succeeded
    );
    let before = raw
        .list_documents(SIDE_VIEWS_COLLECTION, None, None)
        .await
        .unwrap();
    assert_eq!(before.len(), 2);
    state.jobs.shutdown().await;

    let state = AppState::new_shared(raw.clone())
        .with_sideviews_completion(Arc::new(Pairs {
            empty: true,
            ..Pairs::one()
        }))
        .with_embedder(Vectors);
    let again = submit(&state, "sv-empty-regenerate", true).await;
    let job = wait_terminal(&state, &again).await;
    assert_eq!(job.status, JobStatus::Succeeded, "{:?}", job.error);
    assert_eq!(job.progress.side_views_written, 0);
    let after = raw
        .list_documents(SIDE_VIEWS_COLLECTION, None, None)
        .await
        .unwrap();
    assert_eq!(after, before, "the earlier rows stay untouched");
    state.jobs.shutdown().await;
}

#[tokio::test]
async fn a_side_view_job_writes_only_into_its_own_tenant() {
    use crate::tenancy::{RoutedBackend, TenantRegistry};

    let registry = Arc::new(TenantRegistry::new(
        Box::new(|_| Ok(Arc::new(NativeBackend::new()) as Arc<dyn GraphBackend>)),
        None,
    ));
    let acme = registry.store("acme").unwrap();
    let other = registry.store("other").unwrap();
    for store in [&acme, &other] {
        store
            .create_document("notes", json!({"_key": "n0", "text": TEXT}))
            .await
            .unwrap();
    }
    let mut state = AppState::new_shared(Arc::new(RoutedBackend::new(registry.clone())))
        .with_sideviews_completion(Arc::new(Pairs::one()))
        .with_embedder(Vectors);
    state.tenant_registry = Some(registry.clone());
    let submission = state
        .jobs
        .submit(
            state.clone(),
            "acme".into(),
            "acme-v1".into(),
            JobActor::request(None),
            "sv-tenant",
            JobKind::SideviewsGenerate,
            json!({"collection": "notes", "count": 1}),
        )
        .await
        .unwrap();
    let job = wait_terminal_in(&state, "acme", "acme-v1", &submission.job.id).await;
    assert_eq!(job.status, JobStatus::Succeeded, "{:?}", job.error);
    assert_eq!(job.progress.side_views_written, 1);
    assert_eq!(
        rows_by_parent(&*acme).await.get("notes/n0"),
        Some(&1),
        "the tenant's own parent got its row"
    );
    let default = registry.store("default").unwrap();
    for store in [&other, &default] {
        assert!(rows_by_parent(&**store).await.is_empty());
    }
    state.jobs.shutdown().await;
}

/// Records the kind of every embedding call; `None` for a plain `embed`.
#[derive(Default)]
struct Kinds(std::sync::Mutex<Vec<Option<cognigraph_embeddings::InputKind>>>);

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for Kinds {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        self.0.lock().unwrap().push(None);
        Ok(texts.iter().map(|_| vec![0.25, 0.5, 0.75]).collect())
    }
    async fn embed_as(
        &self,
        texts: &[&str],
        kind: cognigraph_embeddings::InputKind,
    ) -> anyhow::Result<Vec<Vec<f64>>> {
        self.0.lock().unwrap().push(Some(kind));
        Ok(texts.iter().map(|_| vec![0.25, 0.5, 0.75]).collect())
    }
}

/// A side-view question is stored and matched against search queries, so it
/// is embedded as a document.
#[tokio::test]
async fn side_view_questions_are_embedded_as_documents() {
    let (_, mut state) = notes_state(2, Pairs::one()).await;
    let kinds = Arc::new(Kinds::default());
    state.embedder = Some(kinds.clone());
    let id = submit(&state, "sv-kinds", false).await;
    let job = wait_terminal(&state, &id).await;
    assert_eq!(job.status, JobStatus::Succeeded, "{:?}", job.error);
    assert_eq!(
        *kinds.0.lock().unwrap(),
        [
            Some(cognigraph_embeddings::InputKind::Document),
            Some(cognigraph_embeddings::InputKind::Document)
        ]
    );
    state.jobs.shutdown().await;
}
