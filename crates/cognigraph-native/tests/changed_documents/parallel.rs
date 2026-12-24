//! Real threads against every storage mode.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use cognigraph_query::{QueryMode, parse_and_execute_backend_with_mode};
use serde_json::{Value, json};
use tokio::sync::Barrier;

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let name = format!("cognigraph-changed-documents-{}", uuid::Uuid::new_v4());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn stores(dir: &TempDir) -> Vec<(&'static str, Arc<NativeBackend>)> {
    let open = |name: &str, vector, storage| {
        let path = dir.0.join(name);
        Arc::new(NativeBackend::open_with_modes(path, vector, storage, 1 << 20).unwrap())
    };
    vec![
        ("memory", Arc::new(NativeBackend::new())),
        (
            "embedded",
            open("embedded.redb", VectorMode::Embedded, StorageMode::Resident),
        ),
        (
            "sidecar",
            open("sidecar.redb", VectorMode::Sidecar, StorageMode::Resident),
        ),
        (
            "paged",
            open("paged.redb", VectorMode::Sidecar, StorageMode::Paged),
        ),
    ]
}

const WRITERS: usize = 60;

/// Run `query` from [`WRITERS`] tasks that start together. `@w` is the number
/// of the task.
async fn together(store: &Arc<NativeBackend>, query: &'static str) -> Vec<Vec<Value>> {
    let start = Arc::new(Barrier::new(WRITERS));
    let tasks: Vec<_> = (0..WRITERS)
        .map(|writer| {
            let (store, start) = (store.clone(), start.clone());
            tokio::spawn(async move {
                let binds = match query.contains("@w") {
                    true => HashMap::from([("w".to_string(), json!(writer))]),
                    false => HashMap::new(),
                };
                start.wait().await;
                parse_and_execute_backend_with_mode(query, &*store, &binds, QueryMode::ReadWrite)
                    .await
                    .unwrap()
            })
        })
        .collect();
    let mut answers = Vec::new();
    for task in tasks {
        answers.push(task.await.unwrap());
    }
    answers
}

async fn seed(store: &NativeBackend, docs: Vec<Value>) {
    store
        .ensure_collection("c", CollectionType::Document)
        .await
        .unwrap();
    store.bulk_insert("c", docs).unwrap();
}

async fn field(store: &NativeBackend, key: &str, field: &str) -> Value {
    store.get_document("c", key).await.unwrap().unwrap()[field].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn no_increment_is_lost() {
    let dir = TempDir::new();
    for (mode, store) in stores(&dir) {
        let docs = ["a", "b", "c", "d", "e"].map(|key| json!({"_key": key, "n": 0}));
        seed(&store, docs.to_vec()).await;
        let one = "FOR d IN c FILTER d._key == \"a\" \
            UPDATE d._key WITH {n: d.n + 1, by: @w} IN c RETURN NEW.n";
        let answers = together(&store, one).await;
        // Each saw a value of its own.
        let seen: HashSet<_> = answers
            .iter()
            .map(|rows| rows[0].as_u64().unwrap())
            .collect();
        assert_eq!(seen, (1..=WRITERS as u64).collect(), "{mode}");
        assert_eq!(field(&store, "a", "n").await, WRITERS, "{mode}");

        let all = "FOR d IN c REPLACE d._key WITH MERGE(d, {n: d.n + 1, by: @w}) IN c";
        together(&store, all).await;
        for key in ["b", "c", "d", "e"] {
            assert_eq!(field(&store, key, "n").await, WRITERS, "{mode} {key}");
        }
        assert_eq!(field(&store, "a", "n").await, 2 * WRITERS, "{mode}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn every_job_is_claimed_once() {
    let dir = TempDir::new();
    for (mode, store) in stores(&dir) {
        let docs = (0..WRITERS).map(|n| json!({"_key": format!("{n:03}"), "state": "new"}));
        seed(&store, docs.collect()).await;
        let claim = "FOR j IN (FOR x IN c FILTER x.state == \"new\" SORT x._key LIMIT 1 RETURN x) \
            UPDATE j._key WITH {state: \"taken\", by: @w} IN c RETURN NEW._key";
        let answers = together(&store, claim).await;
        let claimed: Vec<_> = answers.into_iter().flatten().collect();
        assert_eq!(claimed.len(), WRITERS, "{mode}");
        let distinct: HashSet<_> = claimed.iter().map(|key| key.as_str().unwrap()).collect();
        assert_eq!(distinct.len(), WRITERS, "{mode}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn every_removed_document_is_returned_once() {
    let dir = TempDir::new();
    for (mode, store) in stores(&dir) {
        let docs = (0..100).map(|n| json!({"_key": format!("{n:03}")}));
        seed(&store, docs.collect()).await;
        let answers = together(&store, "FOR d IN c REMOVE d._key IN c RETURN OLD._key").await;
        let removed: Vec<_> = answers.into_iter().flatten().collect();
        assert_eq!(removed.len(), 100, "{mode}");
        let distinct: HashSet<_> = removed.iter().map(|key| key.as_str().unwrap()).collect();
        assert_eq!(distinct.len(), 100, "{mode}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn parallel_upserts_of_one_key_leave_one_document() {
    let dir = TempDir::new();
    for (mode, store) in stores(&dir) {
        seed(&store, vec![]).await;
        let upsert = "UPSERT {_key: \"a\"} INSERT {_key: \"a\", by: @w} UPDATE {by: @w} IN c \
            RETURN OLD == null";
        let answers = together(&store, upsert).await;
        let inserted = answers.iter().filter(|rows| rows[0] == json!(true));
        assert_eq!(inserted.count(), 1, "{mode}");
    }
}

/// Writers that do not use CGQL are other writers too.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_replace_keeps_what_direct_updates_wrote() {
    let dir = TempDir::new();
    for (mode, store) in stores(&dir) {
        seed(&store, vec![json!({"_key": "a", "n": 0})]).await;
        let direct = store.clone();
        let updates = tokio::spawn(async move {
            for n in 0..200 {
                let patch = json!({format!("f{n}"): n});
                direct.update_document("c", "a", patch).await.unwrap();
                tokio::task::yield_now().await;
            }
        });
        together(
            &store,
            "FOR d IN c REPLACE d._key WITH MERGE(d, {n: d.n + 1}) IN c",
        )
        .await;
        updates.await.unwrap();
        let doc = store.get_document("c", "a").await.unwrap().unwrap();
        assert_eq!(doc["n"], WRITERS, "{mode}");
        for n in 0..200 {
            assert_eq!(doc[format!("f{n}")], n, "{mode}");
        }
    }
}
