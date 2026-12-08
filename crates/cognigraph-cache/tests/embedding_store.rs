//! The embedding cache keys on the exact text sent to the provider, the
//! persistent store verifies each vector's stated dimension, keeps at most
//! `max_entries` embeddings (oldest written first out), and refuses vectors
//! it could not replay.

use cognigraph_cache::{CacheConfig, InMemoryCache, PersistentCache, QueryCache};
use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};

const EMBEDDINGS: TableDefinition<'_, (&str, &str), &[u8]> = TableDefinition::new("embeddings");

fn config(max_entries: usize) -> CacheConfig {
    CacheConfig {
        enabled: true,
        max_entries,
        ..CacheConfig::default()
    }
}

#[tokio::test]
async fn casing_and_spacing_variants_keep_their_own_embeddings() {
    let dir = tempfile::tempdir().unwrap();
    let persistent = PersistentCache::open(config(100), dir.path().join("cache.redb")).unwrap();
    let memory = InMemoryCache::new(config(100));
    for cache in [&persistent as &dyn QueryCache, &memory] {
        cache
            .put_embedding("IT strategy", "m", vec![1.0, 0.0])
            .await;
        assert_eq!(cache.get_embedding("it strategy", "m").await, None);
        assert_eq!(cache.get_embedding(" IT  strategy", "m").await, None);
        assert_eq!(
            cache.get_embedding("IT strategy", "m").await,
            Some(vec![1.0, 0.0])
        );
    }
    drop(persistent);
    let reopened = PersistentCache::open(config(100), dir.path().join("cache.redb")).unwrap();
    assert_eq!(reopened.get_embedding("it strategy", "m").await, None);
    assert_eq!(
        reopened.get_embedding("IT strategy", "m").await,
        Some(vec![1.0, 0.0])
    );
}

/// Replace the stored bytes of (model, query) behind the cache's back.
fn tamper(path: &std::path::Path, model: &str, query: &str, edit: impl Fn(&mut Vec<u8>)) {
    let db = Database::create(path).unwrap();
    let txn = db.begin_write().unwrap();
    {
        let mut table = txn.open_table(EMBEDDINGS).unwrap();
        let mut bytes = table.get((model, query)).unwrap().unwrap().value().to_vec();
        edit(&mut bytes);
        table.insert((model, query), bytes.as_slice()).unwrap();
    }
    txn.commit().unwrap();
}

#[tokio::test]
async fn a_stored_vector_that_disagrees_with_its_dimension_is_a_miss() {
    type Edit = fn(&mut Vec<u8>);
    let cases: [(&str, Edit); 4] = [
        ("one float short", |bytes| bytes.truncate(bytes.len() - 8)),
        ("trailing bytes", |bytes| {
            bytes.extend_from_slice(&[0, 0, 0])
        }),
        ("one float extra", |bytes| {
            bytes.extend_from_slice(&1.0f64.to_le_bytes())
        }),
        // The bytes the store kept before vectors carried a header.
        ("headerless", |bytes| {
            let floats: Vec<u8> = 1.0f64
                .to_le_bytes()
                .into_iter()
                .chain(2.0f64.to_le_bytes())
                .collect();
            *bytes = floats;
        }),
    ];
    for (case, edit) in cases {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cache.redb");
        {
            let cache = PersistentCache::open(config(100), &path).unwrap();
            cache.put_embedding("q", "m", vec![1.0, 2.0]).await;
        }
        tamper(&path, "m", "q", edit);
        let cache = PersistentCache::open(config(100), &path).unwrap();
        assert_eq!(cache.get_embedding("q", "m").await, None, "{case}");
        // A fresh put replaces the bad row.
        cache.put_embedding("q", "m", vec![3.0, 4.0]).await;
        drop(cache);
        let cache = PersistentCache::open(config(100), &path).unwrap();
        assert_eq!(
            cache.get_embedding("q", "m").await,
            Some(vec![3.0, 4.0]),
            "{case}"
        );
    }
}

#[tokio::test]
async fn an_empty_vector_is_never_stored() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.redb");
    {
        let cache = PersistentCache::open(config(100), &path).unwrap();
        cache.put_embedding("q", "m", Vec::new()).await;
        assert_eq!(cache.get_embedding("q", "m").await, None);
    }
    let cache = PersistentCache::open(config(100), &path).unwrap();
    assert_eq!(cache.get_embedding("q", "m").await, None);
}

fn stored_rows(path: &std::path::Path) -> usize {
    let db = Database::create(path).unwrap();
    let txn = db.begin_read().unwrap();
    let table = txn.open_table(EMBEDDINGS).unwrap();
    table.iter().unwrap().count()
}

#[tokio::test]
async fn the_store_keeps_at_most_max_entries_oldest_written_first_out() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.redb");
    {
        let cache = PersistentCache::open(config(3), &path).unwrap();
        for i in 0..5 {
            cache
                .put_embedding(&format!("q{i}"), "m", vec![f64::from(i)])
                .await;
        }
        // Rewriting a kept query makes it the newest without growing the store.
        cache.put_embedding("q2", "m", vec![20.0]).await;
        cache.put_embedding("q5", "m", vec![5.0]).await;
    }
    assert_eq!(stored_rows(&path), 3);
    // A reopened cache has an empty memory layer, so these read the store.
    let cache = PersistentCache::open(config(3), &path).unwrap();
    for gone in ["q0", "q1", "q3"] {
        assert_eq!(cache.get_embedding(gone, "m").await, None, "{gone}");
    }
    assert_eq!(cache.get_embedding("q4", "m").await, Some(vec![4.0]));
    assert_eq!(cache.get_embedding("q2", "m").await, Some(vec![20.0]));
    assert_eq!(cache.get_embedding("q5", "m").await, Some(vec![5.0]));
}

#[tokio::test]
async fn a_store_written_before_the_bound_is_started_afresh() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.redb");
    {
        // An older store: the embeddings table alone, headerless vectors.
        let db = Database::create(&path).unwrap();
        let txn = db.begin_write().unwrap();
        {
            let mut table = txn.open_table(EMBEDDINGS).unwrap();
            for i in 0..10 {
                let query = format!("old{i}");
                table
                    .insert(("m", query.as_str()), 1.0f64.to_le_bytes().as_slice())
                    .unwrap();
            }
        }
        txn.commit().unwrap();
    }
    let cache = PersistentCache::open(config(3), &path).unwrap();
    assert_eq!(cache.get_embedding("old0", "m").await, None);
    cache.put_embedding("new", "m", vec![1.0]).await;
    drop(cache);
    assert_eq!(stored_rows(&path), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn store_reads_and_writes_work_on_a_single_threaded_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.redb");
    let cache = PersistentCache::open(config(10), &path).unwrap();
    cache.put_embedding("q", "m", vec![1.0]).await;
    drop(cache);
    let cache = PersistentCache::open(config(10), &path).unwrap();
    assert_eq!(cache.get_embedding("q", "m").await, Some(vec![1.0]));
}
