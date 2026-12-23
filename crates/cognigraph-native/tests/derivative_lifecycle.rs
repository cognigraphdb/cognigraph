//! Rebuildable derivatives (vector sidecar files, text index directories and
//! the in-memory indexes) exist only for collections that exist: a search of
//! an unknown collection is refused and writes nothing, a drop removes them,
//! a store opened with leftovers of dropped collections removes those, and
//! the text index cache is bounded.

use std::path::{Path, PathBuf};

use cognigraph_core::{CogniGraphError, CollectionType, GraphBackend, VectorSearchOpts};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::json;

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cognigraph-native-derivatives-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const PERSISTENT: [&str; 3] = ["resident-embedded", "resident-sidecar", "paged-sidecar"];

fn open(dir: &TempDir, mode: &str) -> NativeBackend {
    let path = dir.0.join("store.redb");
    match mode {
        "memory" => NativeBackend::new(),
        "resident-embedded" => NativeBackend::open(&path).unwrap(),
        "resident-sidecar" => {
            NativeBackend::open_with_modes(&path, VectorMode::Sidecar, StorageMode::Resident, 0)
                .unwrap()
        }
        "paged-sidecar" => {
            NativeBackend::open_with_modes(&path, VectorMode::Sidecar, StorageMode::Paged, 4096)
                .unwrap()
        }
        other => panic!("{other}"),
    }
}

/// Derivative entries beside the store: `.vectors` files and `.tantivy`
/// directories, by kind.
fn derivatives(dir: &Path) -> (usize, usize) {
    let mut vectors = 0;
    let mut tantivy = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        if name.ends_with(".vectors") {
            vectors += 1;
        } else if name.ends_with(".tantivy") {
            tantivy += 1;
        }
    }
    (vectors, tantivy)
}

fn opts() -> VectorSearchOpts {
    VectorSearchOpts {
        threshold: None,
        limit: 5,
        model_name: None,
        filter: Vec::new(),
    }
}

fn fields(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

async fn seed(backend: &NativeBackend, collection: &str) {
    backend
        .ensure_collection(collection, CollectionType::Document)
        .await
        .unwrap();
    for (key, text) in [("a", "alpha beta"), ("b", "beta gamma")] {
        backend
            .create_document(
                collection,
                json!({"_key": key, "text": text, "title": text, "embedding": [1.0, 0.5]}),
            )
            .await
            .unwrap();
    }
}

/// A vector search and text searches over two field lists, which make the
/// derivatives of `collection`.
async fn search(backend: &NativeBackend, collection: &str) {
    assert_eq!(
        backend
            .vector_search(collection, &[1.0, 0.5], &opts())
            .await
            .unwrap()
            .len(),
        2
    );
    for list in [fields(&["text"]), fields(&["text", "title"])] {
        assert_eq!(
            backend
                .text_search(collection, "beta", &list, 5)
                .await
                .unwrap()
                .len(),
            2
        );
    }
    // Text index copies are saved in the background; the counts below are
    // of what is on disk once they are.
    backend.flush_text_index_saves();
}

#[tokio::test]
async fn an_unknown_collection_is_refused_and_creates_nothing() {
    for mode in [
        "memory",
        "resident-embedded",
        "resident-sidecar",
        "paged-sidecar",
    ] {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        let vector = backend.vector_search("ghost", &[1.0, 0.5], &opts()).await;
        assert!(
            matches!(&vector, Err(CogniGraphError::CollectionNotFound(name)) if name == "ghost"),
            "{mode}: vector search of an unknown collection gave {vector:?}"
        );
        let text = backend
            .text_search("ghost", "beta", &fields(&["text"]), 5)
            .await;
        assert!(
            matches!(&text, Err(CogniGraphError::CollectionNotFound(name)) if name == "ghost"),
            "{mode}: text search of an unknown collection gave {text:?}"
        );
        assert_eq!(derivatives(&dir.0), (0, 0), "{mode}");
        assert_eq!(backend.derivatives_in_memory("ghost"), 0, "{mode}");
    }
}

#[tokio::test]
async fn a_drop_removes_the_collections_derivatives_on_disk_and_in_memory() {
    for mode in PERSISTENT {
        let dir = TempDir::new();
        let backend = open(&dir, mode);
        seed(&backend, "docs").await;
        seed(&backend, "kept").await;
        search(&backend, "docs").await;
        search(&backend, "kept").await;
        let sidecar = usize::from(mode != "resident-embedded");
        assert_eq!(
            derivatives(&dir.0),
            (2 * sidecar, 4),
            "{mode} before the drop"
        );
        assert!(backend.derivatives_in_memory("docs") > 0, "{mode}");

        backend.drop_collection("docs").await.unwrap();
        assert_eq!(derivatives(&dir.0), (sidecar, 2), "{mode} after the drop");
        assert_eq!(backend.derivatives_in_memory("docs"), 0, "{mode}");
        search(&backend, "kept").await;

        // Recreated under the same name, it searches its own data.
        seed(&backend, "docs").await;
        search(&backend, "docs").await;
        assert_eq!(derivatives(&dir.0), (2 * sidecar, 4), "{mode} recreated");
    }
}

#[tokio::test]
async fn the_in_memory_indexes_of_a_dropped_collection_go_too() {
    let backend = NativeBackend::new();
    seed(&backend, "docs").await;
    search(&backend, "docs").await;
    backend
        .ensure_collection("links", CollectionType::Edge)
        .await
        .unwrap();
    backend
        .create_edge("links", json!({"_from": "docs/a", "_to": "docs/b"}))
        .await
        .unwrap();
    backend
        .get_edges("links", "docs/a", cognigraph_core::Direction::Outbound)
        .await
        .unwrap();
    assert!(backend.derivatives_in_memory("docs") > 0);
    backend.drop_collection("docs").await.unwrap();
    backend.drop_collection("links").await.unwrap();
    assert_eq!(backend.derivatives_in_memory("docs"), 0);
    assert_eq!(backend.derivatives_in_memory("links"), 0);
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[tokio::test]
async fn opening_a_store_removes_derivatives_of_collections_it_no_longer_has() {
    for mode in PERSISTENT {
        let dir = TempDir::new();
        let aside = TempDir::new();
        {
            let backend = open(&dir, mode);
            seed(&backend, "docs").await;
            seed(&backend, "kept").await;
            search(&backend, "docs").await;
            search(&backend, "kept").await;
            // What an earlier version left behind on a drop.
            for entry in std::fs::read_dir(&dir.0).unwrap() {
                let entry = entry.unwrap();
                let name = entry.file_name();
                if entry.file_type().unwrap().is_dir() {
                    copy_dir(&entry.path(), &aside.0.join(&name));
                } else if name.to_string_lossy().ends_with(".vectors") {
                    std::fs::copy(entry.path(), aside.0.join(&name)).unwrap();
                }
            }
            backend.drop_collection("docs").await.unwrap();
        }
        for entry in std::fs::read_dir(&aside.0).unwrap() {
            let entry = entry.unwrap();
            let target = dir.0.join(entry.file_name());
            if target.exists() {
                continue;
            }
            if entry.file_type().unwrap().is_dir() {
                copy_dir(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), &target).unwrap();
            }
        }
        // A text index of the same collection built for another database
        // (a store restored over this one, for instance).
        let foreign = dir.0.join(format!("store.redb.{}.tantivy", "f".repeat(64)));
        std::fs::create_dir_all(&foreign).unwrap();
        std::fs::write(
            foreign.join("IDENTITY"),
            serde_json::to_string(&(Some("another-database"), "kept", ["text"])).unwrap(),
        )
        .unwrap();
        std::fs::write(foreign.join("REVISION"), "0").unwrap();
        let sidecar = usize::from(mode != "resident-embedded");
        assert_eq!(
            derivatives(&dir.0),
            (2 * sidecar, 5),
            "{mode} leftovers restored"
        );

        let backend = open(&dir, mode);
        assert_eq!(derivatives(&dir.0), (sidecar, 2), "{mode} after opening");
        search(&backend, "kept").await;
        assert_eq!(
            derivatives(&dir.0),
            (sidecar, 2),
            "{mode} kept still searches"
        );
    }
}

async fn text(backend: &NativeBackend, list: &[String]) -> usize {
    let hits = backend
        .text_search("docs", "beta", list, 5)
        .await
        .unwrap()
        .len();
    backend.flush_text_index_saves();
    hits
}

/// Searches `list` and reports whether that took a build.
async fn built(backend: &NativeBackend, list: &[String]) -> bool {
    let before = backend.text_index_build_count();
    text(backend, list).await;
    backend.text_index_build_count() > before
}

#[tokio::test]
async fn the_text_index_cache_and_its_directories_are_bounded() {
    for mode in ["resident-sidecar", "paged-sidecar"] {
        let dir = TempDir::new();
        let limit = NativeBackend::TEXT_INDEX_LIMIT;
        let hot = fields(&["text"]);
        {
            let backend = open(&dir, mode);
            seed(&backend, "docs").await;
            assert_eq!(text(&backend, &hot).await, 2);
            // Field lists naming fields that do not exist still make an
            // index each; the list searched between them stays in use.
            for i in 0..limit + 8 {
                text(&backend, &[format!("f{i}")]).await;
                assert!(
                    !built(&backend, &hot).await,
                    "{mode}: the index in use was evicted"
                );
            }
            assert!(backend.derivatives_in_memory("docs") <= limit, "{mode}");
            assert!(
                derivatives(&dir.0).1 <= limit,
                "{mode}: {:?}",
                derivatives(&dir.0)
            );
            // The least recently used go first: the second newest is kept.
            assert!(
                !built(&backend, &[format!("f{}", limit + 6)]).await,
                "{mode}: a recently used index was evicted"
            );
        }
        // A second process with as many other lists, then a third opening,
        // which keeps the newest directories.
        {
            let backend = open(&dir, mode);
            for i in 0..limit {
                text(&backend, &[format!("g{i}")]).await;
            }
            assert!(
                derivatives(&dir.0).1 > limit,
                "{mode}: the second process kept the first's"
            );
        }
        let backend = open(&dir, mode);
        assert!(
            derivatives(&dir.0).1 <= limit,
            "{mode} reopened: {:?}",
            derivatives(&dir.0)
        );
        assert!(
            !built(&backend, &[format!("g{}", limit - 1)]).await,
            "{mode}: the newest directory was not kept"
        );
    }
}
