# Retrieval cache

## Semantic Query Cache

The cache is not a simple key-value store. It is a **continuous retrieval signal** that accumulates knowledge from previous queries.

### How It Works

1. **Embedding cache**: Maps (query text, model) → embedding vector, avoiding redundant API calls.
2. **Result cache**: Maps (collection, search_mode, parameters, normalized query)
   → search results. Similarity lookup requires exact parameter identity.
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
   stored `embedding` field unless the request set `include_embedding`.
   Query vectors are kept at length one, so a similarity lookup is one dot
   product per entry of the bucket. A lookup that finds no entry at or above
   the strong threshold or above the floor copies nothing and leaves the
   eviction order as it was; a hit shares the cached list rather than
   copying it.
6. **Invalidation**: Managed document, relationship, construction,
   neuron-transition, batch, read-write CGQL, and write-capable Lua routes
   invalidate result caches conservatively. An
   invalidation generation prevents an older in-flight search from repopulating
   stale results. Direct storage writes outside the server require explicit
   clearing.

### Cache-Assisted Retrieval (Semantic Search)

```
Query → Embed → Check Cache → Best Match Found?
                                  │
                    ┌──────────── YES ──────────────┐
                    │                               │
              sim >= 0.97?                    weight = cubic(sim)
                    │                               │
                   YES                    Run fresh vector search
                    │                     (threshold, limit applied)
            Return cached                           │
            results directly            Reorder fresh rows by fused rank:
                                        1/(60 + rank + 1) for the fresh rank
                                        + weight × cached term if the cached
                                          list also holds the document
                                                    │
                                     Return and store the reordered rows
```

The cache never adds a document to a semantic response. The cached list was
built for a different query, so a document only it holds has not been compared
with this query or its threshold. An assisted response therefore holds exactly
the fresh hits: every row meets `threshold`, and the count never exceeds what
the fresh search found, whatever `limit` is.

`score` is the cosine similarity on every path (fresh, assisted and cached).
Assisted rows add `fused_score`, the value they are sorted by, and the
response carries `"cached": "assisted"`, `cache_similarity` and
`cache_weight`. The cached term for a document at cached rank `r` is
`weight / (1 + 0.15 r) / (60 + r + 1)`, so top cached documents keep about
full weight and rank 10 about 40%. Equal fused values keep the fresh order.

The reordered rows are what the cache stores for the new query, so an exact or
strong hit, or a later assist, serves only rows that met the rule for the
query that produced them. This section covers semantic search only; hybrid
and graph-augmented scores are fused rank or decayed values on every path.

---
