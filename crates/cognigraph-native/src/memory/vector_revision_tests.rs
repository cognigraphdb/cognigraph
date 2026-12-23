//! A sidecar search between a write's storage commit and its publication.
//! The sidecar still lists the published revision while the store already
//! holds the committed one; each hit must filter, score and return one
//! revision of its document, never one revision's model and document with
//! another revision's vector.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use cognigraph_core::{FieldPredicate, PredicateOp, SearchHit, VectorSearchOpts};
use serde_json::{Value, json};

use super::super::paged_tests::{Pause, PausePoint};
use super::super::{NativeBackend, StorageMode, VectorMode};

struct Store(std::path::PathBuf);

impl Store {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("cg-sidecar-revision-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn open(&self, storage: StorageMode) -> Arc<NativeBackend> {
        Arc::new(
            NativeBackend::open_with_modes(
                self.0.join("data.redb"),
                VectorMode::Sidecar,
                storage,
                1 << 20,
            )
            .unwrap(),
        )
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn search(backend: &NativeBackend, query: &[f64], model: Option<&str>) -> Vec<SearchHit> {
    search_where(backend, query, model, Vec::new())
}

fn search_where(
    backend: &NativeBackend,
    query: &[f64],
    model: Option<&str>,
    filter: Vec<FieldPredicate>,
) -> Vec<SearchHit> {
    backend
        .vector_search_impl(
            "c",
            query,
            &VectorSearchOpts {
                threshold: Some(0.9),
                limit: 1,
                model_name: model.map(str::to_string),
                filter,
            },
        )
        .unwrap()
}

fn model(hit: &SearchHit) -> &str {
    hit.document["model_name"].as_str().unwrap()
}

/// `c/a` starts as `{model: from, embedding: [0, 1]}` and is replaced by
/// `{model: to, embedding: [1, 0]}`. `while_committed` runs while the
/// replacement is durable and not yet published.
fn replace_paused(
    storage: StorageMode,
    from: &str,
    to: &str,
    x: f64,
    while_committed: impl FnOnce(&NativeBackend),
) -> (Store, Arc<NativeBackend>) {
    let store = Store::new();
    let backend = store.open(storage);
    backend
        .create_document_impl(
            "c",
            json!({"_key": "a", "model_name": from, "embedding": [0, 1]}),
        )
        .unwrap();
    // Builds the sidecar, so the write below reaches it as a delta.
    assert!(search(&backend, &[1.0, 0.0], Some(from)).is_empty());

    let (arrived_tx, arrived_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    *backend.paged_pause.lock().unwrap() = Some(Pause {
        point: PausePoint::Committed,
        arrived: arrived_tx,
        resume: resume_rx,
    });
    let writer_backend = backend.clone();
    let to_model = to.to_string();
    let writer = std::thread::spawn(move || {
        writer_backend
            .replace_document_impl(
                "c",
                "a",
                json!({"model_name": to_model, "embedding": [x, 0]}),
            )
            .unwrap();
    });
    arrived_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    while_committed(&backend);
    resume_tx.send(()).unwrap();
    writer.join().unwrap();
    (store, backend)
}

#[test]
fn rerank_requires_the_committed_embedding_to_be_searchable() {
    for mode in [StorageMode::Resident, StorageMode::Paged] {
        for (x, expected) in [(1e60, 0), (1e-60, 0), (1.0, 1)] {
            let (_store, backend) = replace_paused(mode, "same", "same", x, |backend| {
                for model in [None, Some("same")] {
                    assert_eq!(
                        search(backend, &[1.0, 0.0], model).len(),
                        expected,
                        "during {mode:?} {x}"
                    );
                }
                assert!(search(backend, &[1.0, 0.0], Some("other")).is_empty());
            });
            assert_eq!(
                search(&backend, &[1.0, 0.0], Some("same")).len(),
                expected,
                "after {mode:?} {x}"
            );
        }
    }
}

/// The filter holds for the revision that is scored and returned.
#[test]
fn a_filtered_hit_uses_one_revision() {
    let filter = |name: &str| {
        vec![FieldPredicate {
            path: vec!["model_name".into()],
            op: PredicateOp::Eq,
            value: json!(name),
        }]
    };
    for storage in [StorageMode::Resident, StorageMode::Paged] {
        let (_store, backend) = replace_paused(storage, "old", "new", 1.0, |backend| {
            for query in [[1.0, 0.0], [0.0, 1.0]] {
                let hits = search_where(backend, &query, None, filter("old"));
                assert!(
                    hits.is_empty(),
                    "{storage:?} {query:?}: {:?}",
                    hits[0].document
                );
            }
        });
        let hits = search_where(&backend, &[1.0, 0.0], None, filter("new"));
        assert_eq!(hits.len(), 1, "{storage:?}");
        assert_eq!(model(&hits[0]), "new");
        assert!(search_where(&backend, &[1.0, 0.0], None, filter("old")).is_empty());
    }
}

fn check_window(storage: StorageMode, from: &'static str, to: &'static str) {
    // The backend is dropped before its store directory.
    let (_store, backend) = replace_paused(storage, from, to, 1.0, |backend| {
        // The published revision has `from` with [0, 1]; the committed one
        // has `to` with [1, 0]. Neither is `from` with [1, 0].
        let hits = search(backend, &[1.0, 0.0], Some(from));
        assert!(
            hits.is_empty(),
            "{storage:?}: a {from} search with [1, 0] matched neither revision but returned {:?}",
            hits.iter()
                .map(|hit| (hit.score, hit.document.clone()))
                .collect::<Vec<(f64, Value)>>()
        );
        // Without a model filter the vector that scored a hit is the vector
        // of the document it returns.
        for hit in search(backend, &[1.0, 0.0], None) {
            assert_eq!(
                model(&hit),
                to,
                "{storage:?}: [1, 0] scored {} for a document of the revision without it",
                hit.score
            );
        }
        for hit in search(backend, &[0.0, 1.0], None) {
            assert_eq!(
                model(&hit),
                from,
                "{storage:?}: [0, 1] scored the other revision"
            );
        }
    });

    // After publication: the new revision matches, the old one is gone.
    let hits = search(&backend, &[1.0, 0.0], Some(to));
    assert_eq!(hits.len(), 1, "{storage:?}: the published {to} revision");
    assert_eq!(model(&hits[0]), to);
    assert_eq!(hits[0].score, 1.0);
    assert!(search(&backend, &[1.0, 0.0], Some(from)).is_empty());
    assert!(search(&backend, &[0.0, 1.0], None).is_empty());
}

#[test]
fn a_resident_sidecar_hit_uses_one_revision() {
    check_window(StorageMode::Resident, "alpha", "beta");
}

#[test]
fn a_resident_sidecar_hit_uses_one_revision_with_the_models_reversed() {
    check_window(StorageMode::Resident, "beta", "alpha");
}

#[test]
fn a_paged_sidecar_hit_uses_one_revision() {
    check_window(StorageMode::Paged, "alpha", "beta");
    check_window(StorageMode::Paged, "beta", "alpha");
}

/// A delete that is durable and not yet published: the sidecar and the
/// published state still list the row, the store no longer holds it. The
/// search skips it rather than failing, and afterwards it is gone.
#[test]
fn a_row_deleted_but_not_yet_published_is_skipped() {
    for storage in [StorageMode::Resident, StorageMode::Paged] {
        let store = Store::new();
        let backend = store.open(storage);
        backend
            .create_document_impl(
                "c",
                json!({"_key": "a", "model_name": "alpha", "embedding": [1, 0]}),
            )
            .unwrap();
        assert_eq!(search(&backend, &[1.0, 0.0], Some("alpha")).len(), 1);

        let (arrived_tx, arrived_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        *backend.paged_pause.lock().unwrap() = Some(Pause {
            point: PausePoint::Committed,
            arrived: arrived_tx,
            resume: resume_rx,
        });
        let writer_backend = backend.clone();
        let writer = std::thread::spawn(move || {
            assert!(writer_backend.delete_document_impl("c", "a").unwrap());
        });
        arrived_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(
            search(&backend, &[1.0, 0.0], Some("alpha")).is_empty(),
            "{storage:?}: a row the store no longer holds was returned"
        );
        resume_tx.send(()).unwrap();
        writer.join().unwrap();
        assert!(search(&backend, &[1.0, 0.0], None).is_empty());
        drop(backend);
    }
}

/// A create that is durable and not yet published, met by a cold sidecar
/// build: the build reads the store, so it lists the new row, but a
/// whole-document read does not find it yet. The search leaves it out until
/// it is published, then finds it.
#[test]
fn a_row_created_but_not_yet_published_is_not_returned_by_a_cold_build() {
    for storage in [StorageMode::Resident, StorageMode::Paged] {
        let store = Store::new();
        let backend = store.open(storage);
        backend
            .create_document_impl(
                "c",
                json!({"_key": "a", "model_name": "alpha", "embedding": [0, 1]}),
            )
            .unwrap();

        let (arrived_tx, arrived_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        *backend.paged_pause.lock().unwrap() = Some(Pause {
            point: PausePoint::Committed,
            arrived: arrived_tx,
            resume: resume_rx,
        });
        let writer_backend = backend.clone();
        let writer = std::thread::spawn(move || {
            writer_backend
                .create_document_impl(
                    "c",
                    json!({"_key": "b", "model_name": "alpha", "embedding": [1, 0]}),
                )
                .unwrap();
        });
        arrived_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        // The first search builds the sidecar now, from the store.
        assert!(
            search(&backend, &[1.0, 0.0], Some("alpha")).is_empty(),
            "{storage:?}: an unpublished row was returned"
        );
        assert!(backend.get_document_impl("c", "b").unwrap().is_none());
        resume_tx.send(()).unwrap();
        writer.join().unwrap();
        let hits = search(&backend, &[1.0, 0.0], Some("alpha"));
        assert_eq!(hits.len(), 1, "{storage:?}: the published row");
        assert_eq!(hits[0].document["_key"], "b");
        drop(backend);
    }
}
