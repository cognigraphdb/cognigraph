//! Text searches that miss the index together share one rebuild, in every
//! storage mode (CG-99). A persistent index lives in one directory per
//! collection and field set; rebuilding it from two threads at once used to
//! delete files under the other thread and fail the search.

use std::path::PathBuf;
use std::sync::Barrier;

use cognigraph_core::GraphBackend;
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::json;

const SEARCHERS: usize = 8;
const ROUNDS: usize = 12;
const LIMIT: usize = 100;
const TEXT: &[&str] = &["text"];
const TITLE: &[&str] = &["title"];
const BOTH: &[&str] = &["text", "title"];

type Mode = Option<(VectorMode, StorageMode)>;

const MODES: [(&str, Mode); 3] = [
    ("in-memory", None),
    (
        "resident",
        Some((VectorMode::Embedded, StorageMode::Resident)),
    ),
    ("paged", Some((VectorMode::Sidecar, StorageMode::Paged))),
];

/// Unique temp directory, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("cognigraph-text-race-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn open(&self, mode: Mode) -> NativeBackend {
        match mode {
            None => NativeBackend::new(),
            Some((vector, storage)) => {
                NativeBackend::open_with_modes(self.0.join("data.redb"), vector, storage, 1 << 20)
                    .unwrap()
            }
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type Outcome = Result<Vec<(String, u64)>, String>;

/// One search per thread, all released together.
fn burst(backend: &NativeBackend, searches: &[&[&str]]) -> Vec<Outcome> {
    let barrier = Barrier::new(searches.len());
    std::thread::scope(|scope| {
        let handles: Vec<_> = searches
            .iter()
            .map(|fields| {
                let barrier = &barrier;
                scope.spawn(move || {
                    let fields: Vec<String> = fields.iter().map(|f| (*f).to_string()).collect();
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .build()
                        .unwrap();
                    barrier.wait();
                    runtime
                        .block_on(backend.text_search("docs", "needle", &fields, LIMIT))
                        .map(|hits| {
                            hits.into_iter()
                                .map(|hit| {
                                    (
                                        hit.document["_key"].as_str().unwrap().to_string(),
                                        hit.score.to_bits(),
                                    )
                                })
                                .collect()
                        })
                        .map_err(|error| error.to_string())
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    })
}

async fn write(backend: &NativeBackend, key: &str) {
    backend
        .create_document(
            "docs",
            json!({"_key": key, "text": format!("needle {key}"), "title": "needle"}),
        )
        .await
        .unwrap();
}

fn agreed(mode: &str, round: usize, outcomes: &[Outcome]) -> Vec<(String, u64)> {
    let first = outcomes[0]
        .clone()
        .unwrap_or_else(|error| panic!("{mode}, round {round}: {error}"));
    for outcome in outcomes {
        match outcome {
            Ok(hits) => assert_eq!(hits, &first, "{mode}, round {round}"),
            Err(error) => panic!("{mode}, round {round}: {error}"),
        }
    }
    first
}

#[tokio::test]
async fn searches_right_after_a_write_all_succeed_and_agree() {
    for (name, mode) in MODES {
        let dir = TempDir::new();
        let backend = dir.open(mode);
        // The first round is the cold case: no index exists yet.
        for round in 0..ROUNDS {
            write(&backend, &format!("k{round:02}")).await;
            let outcomes = burst(&backend, &[TEXT; SEARCHERS]);
            let hits = agreed(name, round, &outcomes);
            assert_eq!(hits.len(), round + 1, "{name}, round {round}");
        }
    }
}

#[tokio::test]
async fn one_write_costs_one_build_however_many_searches_miss() {
    for (name, mode) in MODES {
        let dir = TempDir::new();
        let backend = dir.open(mode);
        for round in 0..ROUNDS {
            write(&backend, &format!("k{round:02}")).await;
            let before = backend.text_index_build_count();
            agreed(name, round, &burst(&backend, &[TEXT; SEARCHERS]));
            assert_eq!(
                backend.text_index_build_count() - before,
                1,
                "{name}, round {round}"
            );
            // Nothing changed, so the next burst builds nothing.
            agreed(name, round, &burst(&backend, &[TEXT; SEARCHERS]));
            assert_eq!(
                backend.text_index_build_count() - before,
                1,
                "{name}, round {round}"
            );
        }
    }
}

#[tokio::test]
async fn each_field_set_builds_once_and_none_waits_on_another_to_be_correct() {
    for (name, mode) in MODES {
        let dir = TempDir::new();
        let backend = dir.open(mode);
        for round in 0..ROUNDS {
            write(&backend, &format!("k{round:02}")).await;
            let before = backend.text_index_build_count();
            let outcomes = burst(
                &backend,
                &[TEXT, TITLE, BOTH, TEXT, TITLE, BOTH, TEXT, TITLE, BOTH],
            );
            for set in 0..3 {
                let same: Vec<Outcome> = outcomes.iter().skip(set).step_by(3).cloned().collect();
                assert_eq!(agreed(name, round, &same).len(), round + 1, "{name}");
            }
            assert_eq!(
                backend.text_index_build_count() - before,
                3,
                "{name}, round {round}"
            );
        }
    }
}

#[tokio::test]
async fn a_reopened_store_answers_a_burst_from_the_saved_index_without_building() {
    for (name, mode) in MODES.into_iter().filter(|(_, mode)| mode.is_some()) {
        let dir = TempDir::new();
        let backend = dir.open(mode);
        for key in ["a", "b", "c"] {
            write(&backend, key).await;
        }
        let expected = agreed(name, 0, &burst(&backend, &[TEXT]));
        drop(backend);

        let reopened = dir.open(mode);
        let outcomes = burst(&reopened, &[TEXT; SEARCHERS]);
        assert_eq!(agreed(name, 1, &outcomes), expected, "{name}");
        assert_eq!(reopened.text_index_build_count(), 0, "{name}");
    }
}

#[tokio::test]
async fn an_empty_or_missing_collection_builds_nothing() {
    for (name, mode) in MODES {
        let dir = TempDir::new();
        let backend = dir.open(mode);
        for outcome in burst(&backend, &[TEXT; SEARCHERS]) {
            let error = outcome.unwrap_err();
            assert!(
                error.to_lowercase().contains("not found"),
                "{name}: {error}"
            );
        }
        backend
            .ensure_collection("docs", cognigraph_core::CollectionType::Document)
            .await
            .unwrap();
        let outcomes = burst(&backend, &[TEXT; SEARCHERS]);
        assert!(agreed(name, 0, &outcomes).is_empty(), "{name}");
        if mode.map(|(_, storage)| storage) != Some(StorageMode::Paged) {
            assert_eq!(backend.text_index_build_count(), 0, "{name}");
        }
    }
}
