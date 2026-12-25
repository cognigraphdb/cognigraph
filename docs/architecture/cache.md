# Retrieval cache

## Semantic Query Cache

The cache is not a simple key-value store. It is a **continuous retrieval signal** that accumulates knowledge from previous queries.

### How It Works

1. **Embedding cache**: Maps (exact query text, query identity) → embedding
   vector, avoiding redundant API calls. The key is the text the provider
   embedded: "IT strategy" and "it strategy" are separate entries, because
   the provider embeds them differently. The query identity is the model
   name plus, when `COGNIGRAPH_EMBEDDING_INPUT_HINTS` marks queries for that
   model, the mark (a prefix or a task type); without a mark it is the model
   name alone. Turning input hints on or off therefore embeds each query
   afresh rather than replaying a vector made the other way. A cached vector is used only when it is
   non-empty and, when the provider states a dimension, has that length;
   otherwise it is a miss, and such a vector is never cached. With
   `COGNIGRAPH_QUERY_CACHE_BACKEND=persistent` the embeddings are also kept in
   the redb file: each stored vector carries its dimension and a row whose
   bytes disagree with it is a miss; the file keeps at most
   `COGNIGRAPH_QUERY_CACHE_MAX_ENTRIES` embeddings and removes the oldest
   written first, on every write and when it is opened with a lower limit; a
   file written by an earlier release is emptied when it is
   opened. Its reads and writes (a write commits with an fsync) run on the
   blocking thread pool, not on the request workers.
2. **Result cache**: Maps (collection, search_mode, parameters, normalized query)
   → search results. Similarity lookup requires exact parameter identity.
   The normalized query alone does not make two searches the same: an entry
   is served for its own key only when the new query vector is as similar to
   the one it was stored with as the thresholds below require. "IT" and
   "it" share a key, but when the provider embeds them apart, each gets the
   answer its own vector finds; an exact repeat is a hit with similarity 1.
   Hybrid, semantic, and graph-augmented search use versioned JSON parameters,
   preserving collection/view names, ordered field arrays, and optional values.
   An omitted/null semantic model filter accepts every model;
   an empty string matches only that literal model name and has a distinct key.
3. **Continuous influence**: Cache weight follows a cubic curve based on cosine similarity between query embeddings:
   - `weight = ((similarity - floor) / (1 - floor))³`
   - High similarity (0.97+) → return cached results directly (fast path)
   - Above-floor lower similarity → reorder the fresh results by a fused rank that adds the cached signal, weighted by the curve (semantic search; see below)
   - At or below the configured floor → weight 0, fresh retrieval only
   - Per-document rank decay ensures top cached results influence more than tail results
4. **Continuous when enabled**: The cache participates between the configured floor and strong-hit threshold instead of acting only as a binary hit/miss layer. The cache itself is disabled by default.
5. **Bounds**: The result cache holds at most
   `COGNIGRAPH_QUERY_CACHE_MAX_ENTRIES` lists (at most 100,000) within
   `COGNIGRAPH_QUERY_CACHE_MAX_BYTES`, estimated over the rows, route
   metadata, keys and query vectors; the least recently used lists are
   evicted first. Rows are cached as returned, without the documents'
   stored `embedding` field, which no read returns.
   Query vectors are kept at length one, so a similarity lookup is one dot
   product per entry of the bucket. A lookup that finds no entry at or above
   the strong threshold or above the floor copies nothing and leaves the
   eviction order as it was; a hit shares the cached list rather than
   copying it.
6. **Invalidation**: Managed document, relationship, construction,
   neuron-transition and batch routes invalidate result caches conservatively.
   So does a CGQL statement or a Lua script that has tried to write, whether it
   ended well or not; one that only read leaves them. An invalidation
   generation prevents an older in-flight search from repopulating stale
   results. Direct storage writes outside the server require explicit
   clearing.

### Cache-Assisted Retrieval (Semantic, Hybrid and Graph-Augmented Search)

```
Query → Embed → Check Cache → Best Match Found?
                                  │
                    ┌──────────── YES ──────────────┐
                    │                               │
              sim >= 0.97?                    weight = cubic(sim)
                    │                               │
                   YES                     Run the fresh search
                    │                     (threshold, limit applied)
            Return cached                           │
            results directly            Reorder the fresh rows by
                                        fused_score = fresh term
                                        + weight × cached term if the cached
                                          list also holds the document
                                                    │
                                     Return and store the reordered rows
```

The cache never adds a document to a response. The cached list was built for
a different query, so a document only it holds was not found by this query's
search: not compared with its threshold, not matched by its text, not reached
through the graph. An assisted response therefore holds exactly the rows the
fresh search returned within `limit`; the cache only changes their order.

`score` keeps its route's meaning on every path (fresh, assisted and cached):

| Route | `score` | Fresh term in `fused_score` |
|---|---|---|
| Semantic | cosine similarity | `1 / (60 + rank + 1)` |
| Graph-augmented | cosine for a seed, decayed path score for a graph hit | `1 / (60 + rank + 1)` |
| Hybrid | fused rank value of the text, vector and side-view legs | the row's `score` |

Assisted rows add `fused_score`, the value they are sorted by, and the
response carries `"cached": "assisted"`, `cache_similarity` and
`cache_weight`. The cached term for a document at cached rank `r` is
`weight / (1 + 0.15 r) / (k + r + 1)`, with `k` = 60 (hybrid: the request's
`rrf_k`), so top cached documents keep about full weight and rank 10 about
40%. Equal fused values keep the fresh order. Graph-augmented search ignores
the graph facts stored with a weak hit; it has just traversed the live graph.

The reordered rows are what the cache stores for the new query, so an exact or
strong hit, or a later assist, serves only rows that the search for the query
that produced them found.

---
