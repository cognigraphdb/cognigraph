//! Tenant deletion that fails or stops part way never leaves a live store
//! file without its record, and creating a name never attaches files the
//! caller did not ask to adopt.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Path as RoutePath, State};
use cognigraph_auth::{AuthProvider, Role, TenantStatus};
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use cognigraph_core::{CogniGraphError, Result};

use super::complete_interrupted_deletions;
use crate::routes::tenants::{CreateRequest, create, remove};
use crate::state::AppState;
use crate::tenancy::{TenantRegistry, safe_tenant_file};

#[path = "deletion_race_tests.rs"]
mod deletion_race_tests;

struct Fixture {
    state: AppState,
    control: Arc<NativeBackend>,
    registry: Arc<TenantRegistry>,
    /// When set, every rename of a tenant's database file fails.
    fail_database_moves: Arc<AtomicBool>,
    /// Every source file name the mover was asked to move, in order.
    moves: Arc<Mutex<Vec<String>>>,
    /// Declared last: fields drop in order, so the registry and its open
    /// stores close (and write their sidecars) before the directory goes.
    dir: ScratchDir,
}

/// The fixture's data directory, removed when it drops.
struct ScratchDir(PathBuf);

impl std::ops::Deref for ScratchDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn fixture(label: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!(
        "cg-tenant-lifecycle-{label}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let factory_dir = dir.clone();
    let fail_database_moves = Arc::new(AtomicBool::new(false));
    let moves = Arc::new(Mutex::new(Vec::new()));
    let (fail, log) = (fail_database_moves.clone(), moves.clone());
    let registry = Arc::new(
        TenantRegistry::new(
            Box::new(move |tenant| {
                let path = factory_dir.join(safe_tenant_file(tenant)?);
                Ok(Arc::new(NativeBackend::open_with_mode(
                    &path,
                    cognigraph_native::VectorMode::Sidecar,
                )?) as Arc<dyn GraphBackend>)
            }),
            None,
        )
        .with_data_dir(dir.clone())
        .with_mover(Box::new(move |from: &Path, to: &Path| {
            let name = from.file_name().unwrap().to_string_lossy().into_owned();
            log.lock().unwrap().push(name.clone());
            if fail.load(Ordering::SeqCst) && name.ends_with(".redb") {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "injected rename failure",
                ));
            }
            std::fs::rename(from, to)
        })),
    );
    let control = Arc::new(NativeBackend::new());
    let auth = AuthProvider::new(control.clone()).await.unwrap();
    let mut state = AppState::new_shared(control.clone());
    state.auth = Some(Arc::new(auth));
    state.tenant_registry = Some(registry.clone());
    Fixture {
        state,
        control,
        registry,
        fail_database_moves,
        moves,
        dir: ScratchDir(dir),
    }
}

impl Fixture {
    fn auth(&self) -> &AuthProvider {
        self.state.auth.as_deref().unwrap()
    }

    async fn create(&self, name: &str, adopt: bool) -> Result<Value> {
        create(
            State(self.state.clone()),
            Json(CreateRequest {
                name: name.into(),
                quotas: None,
                adopt_existing_store: adopt,
            }),
        )
        .await
        .map(|Json(value)| value)
        .map_err(|error| error.0)
    }

    async fn remove(&self, name: &str) -> Result<Value> {
        remove(State(self.state.clone()), RoutePath(name.into()))
            .await
            .map(|Json(value)| value)
            .map_err(|error| error.0)
    }

    /// A tenant holding one document, indexed for text and vector search. Its
    /// derivative files are complete beside the database when this returns.
    async fn populated(&self, name: &str) {
        self.create(name, false).await.unwrap();
        self.auth()
            .create_user_in(&format!("{name}-ann"), "ann-secret-123", Role::Editor, name)
            .await
            .unwrap();
        let store = self.registry.store(name).unwrap();
        store
            .create_document(
                "docs",
                json!({ "_key": "secret", "text": "oldvocabulary", "embedding": [1.0, 0.0] }),
            )
            .await
            .unwrap();
        store
            .text_search("docs", "oldvocabulary", &["text".into()], 10)
            .await
            .unwrap();
        store
            .vector_search(
                "docs",
                &[1.0, 0.0],
                &cognigraph_core::VectorSearchOpts {
                    limit: 10,
                    threshold: None,
                    model_name: None,
                    filter: Vec::new(),
                },
            )
            .await
            .unwrap();
        // Saved in the background, as `.tmp` until complete: an earlier list changes by itself.
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let files = self.live_files(name);
            let saved = |kind: &str| files.iter().any(|file| file.ends_with(kind));
            if saved(".tantivy") && saved(".vectors") && !saved(".tmp") {
                return;
            }
            assert!(Instant::now() < deadline, "{files:?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn holds_old_document(&self, name: &str) -> bool {
        self.registry
            .store(name)
            .unwrap()
            .get_document("docs", "secret")
            .await
            .unwrap()
            .is_some()
    }

    fn live_files(&self, name: &str) -> Vec<String> {
        self.registry.live_store_files(name).unwrap()
    }
}

#[tokio::test]
async fn retirement_moves_the_database_after_its_derivatives() {
    let fx = fixture("order").await;
    fx.populated("acme").await;
    // It holds the tenant's documents too.
    let dir = fx.registry.data_dir().unwrap();
    std::fs::write(dir.join("acme.redb.upgrade"), "left by a stopped move").unwrap();
    assert!(fx.live_files("acme").contains(&"acme.redb.upgrade".into()));
    assert!(
        fx.live_files("acme").len() >= 3,
        "{:?}",
        fx.live_files("acme")
    );

    fx.remove("acme").await.unwrap();
    let moves = fx.moves.lock().unwrap().clone();
    assert_eq!(
        moves.last().map(String::as_str),
        Some("acme.redb"),
        "{moves:?}"
    );
    assert!(fx.live_files("acme").is_empty());
}

#[tokio::test]
async fn a_failed_database_move_keeps_the_record_and_a_retry_finishes() {
    let fx = fixture("rename").await;
    fx.populated("acme").await;
    fx.fail_database_moves.store(true, Ordering::SeqCst);

    let error = fx.remove("acme").await.unwrap_err().to_string();
    assert!(error.contains("injected rename failure"), "{error}");
    // The record survives, suspended and marked; the database stays in place
    // and its derivatives are already quarantined.
    let record = fx.auth().get_tenant("acme").await.unwrap().unwrap();
    assert_eq!(record.status, TenantStatus::Suspended);
    assert!(record.deleting_since.is_some());
    assert!(fx.auth().tenant_allowed("acme").await.is_err());
    assert_eq!(fx.live_files("acme"), vec!["acme.redb".to_string()]);

    // The name cannot be taken over while the deletion is unfinished.
    let error = fx.create("acme", false).await.unwrap_err().to_string();
    assert!(error.contains("being deleted"), "{error}");
    let error = fx.create("acme", true).await.unwrap_err().to_string();
    assert!(error.contains("being deleted"), "{error}");

    // A retry after the fault clears reports the deletion and finishes it.
    fx.fail_database_moves.store(false, Ordering::SeqCst);
    let gone = fx.remove("acme").await.unwrap();
    assert_eq!(gone["deleted"], true);
    assert_eq!(gone["quarantined"].as_array().unwrap().len(), 1);
    assert!(fx.live_files("acme").is_empty());
    assert!(fx.auth().get_tenant("acme").await.unwrap().is_none());
    assert!(fx.auth().list_users().await.unwrap().is_empty());

    fx.create("acme", false).await.unwrap();
    assert!(!fx.holds_old_document("acme").await);
}

#[tokio::test]
async fn a_stop_after_the_intent_is_finished_at_the_next_start() {
    let fx = fixture("stop-intent").await;
    fx.populated("acme").await;
    // The process stops right after recording the intent.
    fx.auth().begin_tenant_deletion("acme").await.unwrap();

    let outcomes = complete_interrupted_deletions(&fx.state).await.unwrap();
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0].0, "acme");
    assert!(outcomes[0].1.as_ref().unwrap().len() >= 3);
    assert!(fx.live_files("acme").is_empty());
    assert!(fx.auth().get_tenant("acme").await.unwrap().is_none());
    assert!(fx.auth().list_users().await.unwrap().is_empty());

    fx.create("acme", false).await.unwrap();
    assert!(!fx.holds_old_document("acme").await);
}

#[tokio::test]
async fn a_stop_after_the_move_is_finished_at_the_next_start() {
    let fx = fixture("stop-move").await;
    fx.populated("acme").await;
    // The process stops after the files moved, before the record went.
    fx.auth().begin_tenant_deletion("acme").await.unwrap();
    fx.registry.retire_store("acme").unwrap();
    assert!(fx.auth().get_tenant("acme").await.unwrap().is_some());

    let outcomes = complete_interrupted_deletions(&fx.state).await.unwrap();
    assert_eq!(outcomes.len(), 1);
    assert!(outcomes[0].1.as_ref().unwrap().is_empty());
    assert!(fx.auth().get_tenant("acme").await.unwrap().is_none());
    assert!(fx.auth().list_users().await.unwrap().is_empty());

    fx.create("acme", false).await.unwrap();
    assert!(!fx.holds_old_document("acme").await);
}

#[tokio::test]
async fn a_start_that_cannot_finish_a_deletion_keeps_the_tenant_fenced() {
    let fx = fixture("stop-fail").await;
    fx.populated("acme").await;
    fx.auth().begin_tenant_deletion("acme").await.unwrap();
    fx.fail_database_moves.store(true, Ordering::SeqCst);

    let outcomes = complete_interrupted_deletions(&fx.state).await.unwrap();
    assert_eq!(outcomes.len(), 1);
    assert!(outcomes[0].1.is_err());
    let record = fx.auth().get_tenant("acme").await.unwrap().unwrap();
    assert_eq!(record.status, TenantStatus::Suspended);
    assert!(record.deleting_since.is_some());
    assert_eq!(fx.live_files("acme"), vec!["acme.redb".to_string()]);
}

#[tokio::test]
async fn live_tenants_are_untouched_by_start_up_completion() {
    let fx = fixture("live").await;
    fx.populated("acme").await;
    fx.populated("beta").await;
    fx.auth()
        .set_tenant_status("beta", TenantStatus::Suspended)
        .await
        .unwrap();

    assert!(
        complete_interrupted_deletions(&fx.state)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(fx.holds_old_document("acme").await);
    assert!(fx.live_files("beta").contains(&"beta.redb".to_string()));
    assert!(fx.auth().get_tenant("beta").await.unwrap().is_some());
}

#[tokio::test]
async fn creating_a_name_with_leftover_files_needs_explicit_adoption() {
    let fx = fixture("orphan").await;
    // A store file without a record: left by an earlier version that removed
    // the record first, or placed by an operator to recover or migrate.
    {
        let store = NativeBackend::open(fx.dir.join("acme.redb")).unwrap();
        store
            .create_document("docs", json!({ "_key": "secret" }))
            .await
            .unwrap();
    }
    assert_eq!(fx.live_files("acme"), vec!["acme.redb".to_string()]);

    let error = fx.create("acme", false).await.unwrap_err();
    assert!(
        matches!(error, CogniGraphError::DocumentConflict(_)),
        "{error}"
    );
    assert!(error.to_string().contains("acme.redb"), "{error}");
    assert!(
        error.to_string().contains("adopt_existing_store"),
        "{error}"
    );
    assert!(fx.auth().get_tenant("acme").await.unwrap().is_none());
    assert!(fx.registry.open_tenants().is_empty());

    let adopted = fx.create("acme", true).await.unwrap();
    assert_eq!(adopted["name"], "acme");
    assert!(fx.holds_old_document("acme").await);
}

/// Its first request would have to wait for the move, and all others with it.
#[tokio::test]
async fn a_database_of_an_earlier_format_is_not_adopted() {
    let fx = fixture("adopt-earlier").await;
    let path = fx.dir.join("acme.redb");
    crate::upgrading::tests::earlier_store(&path);
    let error = fx.create("acme", true).await.unwrap_err().to_string();
    assert!(error.contains("format 3"), "{error}");
    assert!(fx.auth().get_tenant("acme").await.unwrap().is_none());
    cognigraph_native::upgrade_store(&path).unwrap();
    fx.create("acme", true).await.unwrap();
}

#[tokio::test]
async fn adoption_needs_a_database_file_to_adopt() {
    let fx = fixture("adopt-none").await;
    let error = fx.create("acme", true).await.unwrap_err().to_string();
    assert!(error.contains("acme.redb"), "{error}");
    assert!(fx.auth().get_tenant("acme").await.unwrap().is_none());

    // Derivatives alone are leftovers, not a store: refused either way.
    std::fs::create_dir(fx.dir.join("acme.tantivy")).unwrap();
    assert!(fx.create("acme", true).await.is_err());
    let error = fx.create("acme", false).await.unwrap_err().to_string();
    assert!(error.contains("acme.tantivy"), "{error}");
    assert!(fx.auth().get_tenant("acme").await.unwrap().is_none());
}

#[tokio::test]
async fn deleting_a_name_without_a_record_reports_nothing_deleted() {
    let fx = fixture("no-record").await;
    let gone = fx.remove("ghost").await.unwrap();
    assert_eq!(gone["deleted"], false);
    assert_eq!(gone["quarantined"], json!([]));
}

/// The fixture's open stores close before its directory is removed, so a
/// store saving its text index or vector sidecar as it closes cannot leave
/// the directory behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dropped_fixture_leaves_no_directory_behind() {
    let mut runs = Vec::new();
    for n in 0..12 {
        runs.push(tokio::spawn(async move {
            let fx = fixture(&format!("dropped-{n}")).await;
            fx.populated("acme").await;
            fx.populated("beta").await;
            let dir = fx.dir.to_path_buf();
            drop(fx);
            dir
        }));
    }
    for run in runs {
        let dir = run.await.unwrap();
        assert!(!dir.exists(), "{} was left behind", dir.display());
    }
}
