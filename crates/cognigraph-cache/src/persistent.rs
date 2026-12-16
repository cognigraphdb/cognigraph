//! Persistent query cache: in-memory semantics with a redb-backed
//! embedding store underneath.
//!
//! Only EMBEDDINGS persist. They are deterministic per (exact query text,
//! query identity: the model and how the provider marks a query), so surviving a restart saves real provider calls; search RESULTS
//! are TTL-bounded and go stale with the data, so they stay memory-only and
//! die with the process.
//!
//! Each stored vector carries its dimension, and a row whose bytes do not
//! match it is a miss. The store keeps at most `max_entries` embeddings and
//! removes the oldest written first, on every write and on open. Store reads and writes are blocking redb
//! transactions (a write commits with an fsync), so they run on the blocking
//! pool, never on an async worker.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use redb::{Database, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition};

use cognigraph_core::SearchHit;

use crate::memory::InMemoryCache;
use crate::traits::QueryCache;
use crate::types::{CacheConfig, CacheHit, CacheKey, CacheStats};

/// (query identity, exact query) → `MAGIC`, dimension (u32 LE), write sequence
/// (u64 LE), then the vector as little-endian f64s.
const EMBEDDINGS: TableDefinition<'_, (&str, &str), &[u8]> = TableDefinition::new("embeddings");
/// Write sequence → (query identity, exact query): the eviction order.
const ORDER: TableDefinition<'_, u64, (&str, &str)> = TableDefinition::new("embedding_order");
/// "format" → the layout version of the two tables above. Format 3 keys rows
/// by the provider's query identity; format 2 keyed them by the bare model
/// name, hinted or not, so a format-2 store is emptied like any older one.
const META: TableDefinition<'_, &str, u64> = TableDefinition::new("embedding_meta");
const FORMAT: u64 = 3;
const MAGIC: &[u8; 4] = b"CGE2";
const HEADER: usize = MAGIC.len() + 4 + 8;

pub struct PersistentCache {
    memory: InMemoryCache,
    store: Arc<Database>,
    max_entries: usize,
}

fn encode(embedding: &[f64], sequence: u64) -> Option<Vec<u8>> {
    let dimension = u32::try_from(embedding.len()).ok()?;
    let mut bytes = Vec::with_capacity(HEADER + embedding.len() * 8);
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&dimension.to_le_bytes());
    bytes.extend_from_slice(&sequence.to_le_bytes());
    bytes.extend(embedding.iter().flat_map(|v| v.to_le_bytes()));
    Some(bytes)
}

/// The sequence and vector of a stored row, or `None` when the row is not in
/// this layout or its length disagrees with its stated dimension.
fn decode(bytes: &[u8]) -> Option<(u64, Vec<f64>)> {
    let rest = bytes.strip_prefix(MAGIC)?;
    let (dimension, rest) = rest.split_first_chunk::<4>()?;
    let (sequence, floats) = rest.split_first_chunk::<8>()?;
    let dimension = u32::from_le_bytes(*dimension) as usize;
    if dimension == 0 || floats.len() != dimension.checked_mul(8)? {
        return None;
    }
    let vector = floats
        .as_chunks::<8>()
        .0
        .iter()
        .map(|chunk| f64::from_le_bytes(*chunk))
        .collect();
    Some((u64::from_le_bytes(*sequence), vector))
}

fn store_get(store: &Database, model: &str, query: &str) -> Option<Vec<f64>> {
    let txn = store.begin_read().ok()?;
    let table = txn.open_table(EMBEDDINGS).ok()?;
    let value = table.get((model, query)).ok()??;
    decode(value.value()).map(|(_, vector)| vector)
}

/// Remove the oldest-written rows until at most `max_entries` remain.
fn trim(
    embeddings: &mut redb::Table<'_, (&str, &str), &[u8]>,
    order: &mut redb::Table<'_, u64, (&str, &str)>,
    max_entries: usize,
) -> Result<(), redb::Error> {
    while embeddings.len()? > max_entries as u64 {
        let Some((_, oldest)) = order.pop_first()? else {
            break;
        };
        let (old_model, old_query) = oldest.value();
        embeddings.remove((old_model, old_query))?;
    }
    Ok(())
}

fn store_put(
    store: &Database,
    max_entries: usize,
    model: &str,
    query: &str,
    embedding: &[f64],
) -> Result<(), redb::Error> {
    let txn = store.begin_write()?;
    {
        let mut embeddings = txn.open_table(EMBEDDINGS)?;
        let mut order = txn.open_table(ORDER)?;
        let previous = embeddings
            .get((model, query))?
            .and_then(|value| decode(value.value()))
            .map(|(sequence, _)| sequence);
        if let Some(sequence) = previous {
            order.remove(sequence)?;
        }
        let sequence = order.last()?.map_or(0, |(last, _)| last.value() + 1);
        let Some(bytes) = encode(embedding, sequence) else {
            return Ok(());
        };
        embeddings.insert((model, query), bytes.as_slice())?;
        order.insert(sequence, (model, query))?;
        trim(&mut embeddings, &mut order, max_entries)?;
    }
    txn.commit()?;
    Ok(())
}

fn store_clear(store: &Database) -> Result<(), redb::Error> {
    let txn = store.begin_write()?;
    txn.delete_table(EMBEDDINGS)?;
    txn.delete_table(ORDER)?;
    txn.open_table(EMBEDDINGS)?;
    txn.open_table(ORDER)?;
    txn.commit()?;
    Ok(())
}

impl PersistentCache {
    /// Open (or create) the embedding store at `path`. Fails loudly on an
    /// unopenable file — a configured-but-broken cache path should not
    /// silently degrade to memory-only. A store written in an earlier layout
    /// is emptied: it is a cache, and its rows could be neither verified nor
    /// evicted in order. A store holding more rows than `max_entries`, because
    /// the limit was lowered since it was written, loses its oldest rows here,
    /// before anything is read from it.
    pub fn open(config: CacheConfig, path: impl AsRef<Path>) -> Result<Self, String> {
        let store = Database::create(path.as_ref())
            .map_err(|e| format!("cannot open cache store {}: {e}", path.as_ref().display()))?;
        let fail = |e: redb::Error| format!("cannot prepare cache store: {e}");
        let txn = store.begin_write().map_err(|e| fail(e.into()))?;
        {
            let mut meta = txn.open_table(META).map_err(|e| fail(e.into()))?;
            let format = meta
                .get("format")
                .map_err(|e| fail(e.into()))?
                .map(|value| value.value());
            if format != Some(FORMAT) {
                txn.delete_table(EMBEDDINGS).map_err(|e| fail(e.into()))?;
                txn.delete_table(ORDER).map_err(|e| fail(e.into()))?;
                meta.insert("format", FORMAT).map_err(|e| fail(e.into()))?;
            }
        }
        let max_entries = config.max_entries.max(1);
        {
            let mut embeddings = txn.open_table(EMBEDDINGS).map_err(|e| fail(e.into()))?;
            let mut order = txn.open_table(ORDER).map_err(|e| fail(e.into()))?;
            trim(&mut embeddings, &mut order, max_entries).map_err(fail)?;
        }
        txn.commit().map_err(|e| fail(e.into()))?;
        Ok(Self {
            memory: InMemoryCache::new(config),
            store: Arc::new(store),
            max_entries,
        })
    }

    async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Database) -> T + Send + 'static,
    ) -> Option<T> {
        let store = Arc::clone(&self.store);
        match tokio::task::spawn_blocking(move || work(&store)).await {
            Ok(value) => Some(value),
            Err(e) => {
                tracing::warn!("cache store task failed: {e}");
                None
            }
        }
    }
}

#[async_trait]
impl QueryCache for PersistentCache {
    async fn get_embedding(&self, query: &str, model: &str) -> Option<Vec<f64>> {
        if let Some(hit) = self.memory.get_embedding(query, model).await {
            return Some(hit);
        }
        // Read-through: promote a stored embedding into memory. Stored
        // embeddings do not expire (they are deterministic for the exact
        // text); promotion gives the hot ones memory speed.
        let (model_key, query_key) = (model.to_string(), query.to_string());
        let embedding = self
            .blocking(move |store| store_get(store, &model_key, &query_key))
            .await??;
        self.memory
            .put_embedding(query, model, embedding.clone())
            .await;
        Some(embedding)
    }

    async fn put_embedding(&self, query: &str, model: &str, embedding: Vec<f64>) {
        // An empty vector could only be replayed as a wrong answer.
        if embedding.is_empty() {
            return;
        }
        let max_entries = self.max_entries;
        let (model_key, query_key, stored) =
            (model.to_string(), query.to_string(), embedding.clone());
        let written = self
            .blocking(move |store| store_put(store, max_entries, &model_key, &query_key, &stored))
            .await;
        if let Some(Err(e)) = written {
            tracing::warn!("cache store write failed: {e}");
        }
        self.memory.put_embedding(query, model, embedding).await;
    }

    async fn get_results(
        &self,
        key: &CacheKey,
        query_embedding: Option<&[f64]>,
    ) -> Option<CacheHit> {
        self.memory.get_results(key, query_embedding).await
    }

    async fn put_results(
        &self,
        key: &CacheKey,
        query_embedding: Option<Vec<f64>>,
        results: Vec<SearchHit>,
        meta: Option<serde_json::Value>,
    ) {
        self.memory
            .put_results(key, query_embedding, results, meta)
            .await
    }

    fn result_generation(&self) -> u64 {
        self.memory.result_generation()
    }

    async fn put_results_if_generation(
        &self,
        expected_generation: u64,
        key: &CacheKey,
        query_embedding: Option<Vec<f64>>,
        results: Vec<SearchHit>,
        meta: Option<serde_json::Value>,
    ) -> bool {
        self.memory
            .put_results_if_generation(expected_generation, key, query_embedding, results, meta)
            .await
    }

    async fn invalidate(&self, key: &CacheKey) {
        self.memory.invalidate(key).await
    }

    async fn invalidate_collection(&self, collection: &str) {
        self.memory.invalidate_collection(collection).await
    }

    async fn invalidate_results(&self) {
        self.memory.invalidate_results().await
    }

    async fn clear(&self) {
        if let Some(Err(e)) = self.blocking(store_clear).await {
            tracing::warn!("cache store clear failed: {e}");
        }
        self.memory.clear().await
    }

    fn stats(&self) -> &CacheStats {
        self.memory.stats()
    }

    async fn entry_count(&self) -> usize {
        self.memory.entry_count().await
    }

    fn config(&self) -> &CacheConfig {
        self.memory.config()
    }
}
