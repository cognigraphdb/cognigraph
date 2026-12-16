//! A store written before query vectors were keyed by query identity is
//! emptied when it is opened: its rows sit under the bare model name
//! whether or not input hints marked the query, so none can be trusted for
//! a configuration without hints.

use cognigraph_cache::{CacheConfig, PersistentCache, QueryCache};
use redb::{Database, TableDefinition};

const EMBEDDINGS: TableDefinition<'_, (&str, &str), &[u8]> = TableDefinition::new("embeddings");
const ORDER: TableDefinition<'_, u64, (&str, &str)> = TableDefinition::new("embedding_order");
const META: TableDefinition<'_, &str, u64> = TableDefinition::new("embedding_meta");

/// A row in the layout the store has used since it verified dimensions.
fn row(sequence: u64, vector: &[f64]) -> Vec<u8> {
    let mut bytes = b"CGE2".to_vec();
    bytes.extend_from_slice(&(vector.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&sequence.to_le_bytes());
    bytes.extend(vector.iter().flat_map(|v| v.to_le_bytes()));
    bytes
}

#[tokio::test]
async fn a_store_keyed_by_bare_model_names_is_started_afresh() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.redb");
    {
        let db = Database::create(&path).unwrap();
        let txn = db.begin_write().unwrap();
        {
            // A query embedded with the Qwen3 instruction, stored under the
            // model name alone.
            let mut embeddings = txn.open_table(EMBEDDINGS).unwrap();
            embeddings
                .insert(
                    ("Qwen/Qwen3-Embedding-8B", "rust"),
                    row(0, &[0.0, 1.0]).as_slice(),
                )
                .unwrap();
            let mut order = txn.open_table(ORDER).unwrap();
            order
                .insert(0, ("Qwen/Qwen3-Embedding-8B", "rust"))
                .unwrap();
            let mut meta = txn.open_table(META).unwrap();
            meta.insert("format", 2).unwrap();
        }
        txn.commit().unwrap();
    }

    let cache = PersistentCache::open(
        CacheConfig {
            enabled: true,
            ..CacheConfig::default()
        },
        &path,
    )
    .unwrap();
    assert_eq!(
        cache.get_embedding("rust", "Qwen/Qwen3-Embedding-8B").await,
        None
    );
    // The emptied store keeps working.
    cache
        .put_embedding("rust", "Qwen/Qwen3-Embedding-8B", vec![1.0, 0.0])
        .await;
    drop(cache);
    let cache = PersistentCache::open(CacheConfig::default(), &path).unwrap();
    assert_eq!(
        cache.get_embedding("rust", "Qwen/Qwen3-Embedding-8B").await,
        Some(vec![1.0, 0.0])
    );
}
