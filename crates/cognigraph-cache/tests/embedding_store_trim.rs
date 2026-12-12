//! The persistent embedding store holds at most `max_entries` rows from the
//! moment it is opened: a file written under a larger limit is trimmed on
//! open, oldest written first, before any write, and its eviction order
//! stays in step with its rows.

use cognigraph_cache::{CacheConfig, PersistentCache, QueryCache};
use redb::{Database, ReadableDatabase, ReadableTableMetadata, TableDefinition};

const EMBEDDINGS: TableDefinition<'_, (&str, &str), &[u8]> = TableDefinition::new("embeddings");
const ORDER: TableDefinition<'_, u64, (&str, &str)> = TableDefinition::new("embedding_order");

fn open(path: &std::path::Path, max_entries: usize) -> PersistentCache {
    PersistentCache::open(
        CacheConfig {
            enabled: true,
            max_entries,
            ..CacheConfig::default()
        },
        path,
    )
    .unwrap()
}

/// (rows, order entries) in the file.
fn counts(path: &std::path::Path) -> (u64, u64) {
    let db = Database::create(path).unwrap();
    let txn = db.begin_read().unwrap();
    let rows = txn.open_table(EMBEDDINGS).unwrap().len().unwrap();
    let order = txn.open_table(ORDER).unwrap().len().unwrap();
    (rows, order)
}

#[tokio::test]
async fn a_lowered_limit_trims_the_file_on_open_oldest_first() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.redb");
    {
        let cache = open(&path, 4);
        for i in 0..4 {
            cache
                .put_embedding(&format!("q{i}"), "m", vec![f64::from(i)])
                .await;
        }
    }
    assert_eq!(counts(&path), (4, 4));

    // Opening alone enforces the new bound: no put has happened.
    drop(open(&path, 2));
    assert_eq!(counts(&path), (2, 2));

    // A third open with the same bound keeps them; the survivors, read from
    // the file by a fresh instance, are the two newest.
    drop(open(&path, 2));
    assert_eq!(counts(&path), (2, 2));
    let cache = open(&path, 2);
    for gone in ["q0", "q1"] {
        assert_eq!(cache.get_embedding(gone, "m").await, None, "{gone}");
    }
    assert_eq!(cache.get_embedding("q2", "m").await, Some(vec![2.0]));
    assert_eq!(cache.get_embedding("q3", "m").await, Some(vec![3.0]));

    // The order survived the trim: the next write evicts q2, the oldest.
    cache.put_embedding("q4", "m", vec![4.0]).await;
    drop(cache);
    assert_eq!(counts(&path), (2, 2));
    let cache = open(&path, 2);
    assert_eq!(cache.get_embedding("q2", "m").await, None);
    assert_eq!(cache.get_embedding("q3", "m").await, Some(vec![3.0]));
    assert_eq!(cache.get_embedding("q4", "m").await, Some(vec![4.0]));
}

#[tokio::test]
async fn a_raised_or_equal_limit_keeps_every_row() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.redb");
    {
        let cache = open(&path, 3);
        for i in 0..3 {
            cache
                .put_embedding(&format!("q{i}"), "m", vec![f64::from(i)])
                .await;
        }
    }
    drop(open(&path, 3));
    assert_eq!(counts(&path), (3, 3));
    drop(open(&path, 10));
    assert_eq!(counts(&path), (3, 3));
    let cache = open(&path, 10);
    assert_eq!(cache.get_embedding("q0", "m").await, Some(vec![0.0]));
}
