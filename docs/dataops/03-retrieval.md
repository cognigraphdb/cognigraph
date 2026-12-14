# 03 — Retrieval

Five search routes, one shared idea: the graph and the vectors work
together, and the cache sits in front of the embedding-based ones. All
routes are POST.

## Which route when

| Route | Input | Use when |
|---|---|---|
| `/api/search/vector` | a raw vector | you computed the query embedding yourself |
| `/api/search/text` | text | plain BM25 keyword search; the only text route that needs **no embedding provider** |
| `/api/search/semantic` | text | the standard "find by meaning" call |
| `/api/search/hybrid` | text | terminology matters as much as meaning (BM25 + vector, RRF-fused) |
| `/api/search/graph-augmented` | text | you want neighbors and **graph facts** alongside the hits |

## Vector and semantic

```sh
curl -s -X POST $COGNIGRAPH_URL/api/search/vector -H "content-type: application/json" \
  -d '{"collection": "chunks_raw", "vector": [0.12, -0.03, ...], "limit": 10, "threshold": 0.7}'

curl -s -X POST $COGNIGRAPH_URL/api/search/semantic -H "content-type: application/json" \
  -d '{"collection": "chunks_raw", "query": "data platform migration results", "limit": 10, "threshold": 0.7}'
```

- `threshold` is cosine similarity (default 0.7). If you get zero
  results on data you *know* is there, lower it before suspecting the
  data — short chunks and cross-domain phrasing commonly score 0.5–0.7.
- `collection` defaults to `embeddings` on the text routes — pass yours
  explicitly if you use self-contained documents.

## Plain text (BM25)

```sh
curl -s -X POST $COGNIGRAPH_URL/api/search/text -H "content-type: application/json" \
  -d '{"collection": "chunks_raw", "query": "migration", "fields": ["title", "content"], "limit": 10}'
```

- Word-level BM25 over the string fields you name (default
  `["content", "title"]`); scores are BM25, not cosine — there is no
  `threshold`.
- Needs no embedding provider, so it works on an offline deployment
  where the semantic routes answer 503 `provider_not_configured`.
- First query on a collection, and the first after a write to it,
  builds the tantivy index in memory; subsequent queries are
  milliseconds. On a durable backend a copy is saved next to the store in
  the background, so a restart opens it instead of rebuilding. The console's document browser uses this route for its
  search box.

Text search returns each matching document itself under its own `_id`; a
`document_id` field on it is returned as data and never followed.

**How vector hits resolve** on the semantic, hybrid and graph-augmented
routes (both conventions from guide 01 work, and collections may mix them):
a hit whose `document_id` names an existing document in another collection
(`"docs/a1"` on a row in `embeddings`) is a chunk, and the route returns
that source document. Every other hit *is* the document and is returned
under its own `_id`: a `document_id` without `/` (`"source:123"`), one
naming the hit's own collection, or one naming no existing document is
ordinary data. A chunk whose source has been deleted is therefore returned
as itself.

## Hybrid

```sh
curl -s -X POST $COGNIGRAPH_URL/api/search/hybrid -H "content-type: application/json" -d '{
  "documents_collection": "chunks_raw",
  "embeddings_collection": "chunks_raw",
  "query": "GxP validation requirements",
  "limit": 10, "threshold": 0.4
}'
```

BM25 excels exactly where embeddings blur: exact terms, acronyms, product
names, codes. The two result lists fuse by reciprocal rank (tunable
`bm25_weight` / `vector_weight` / `rrf_k`). A document that both legs find,
including one that carries its own embedding, fuses into one row. A leg
weighted 0 adds no rows. An error in either leg fails the request; an empty
collection is not an error.

BM25 only helps when the query's words occur in the collection. By default
the BM25 leg counts by that evidence: when most of the query's term weight
is unknown to the collection (a query in another language than the
documents, say) the leg weighs less, down to nothing, and the response's
`bm25_weight_applied` and `bm25_term_coverage` say so. Send
`"bm25_weight_mode": "fixed"` to apply `bm25_weight` as given; the
[HTTP reference](../reference/http-api.md) has the rule.

## Graph-augmented

```sh
curl -s -X POST $COGNIGRAPH_URL/api/search/graph-augmented -H "content-type: application/json" -d '{
  "query": "who supplies the data platform?",
  "collection": "chunks_raw",
  "edge_collection": "facts",
  "threshold": 0.5, "seed_limit": 5, "max_depth": 2
}'
```

Semantic seeds → graph expansion along `edge_collection` → plus a ranked
**`graph_facts`** array drawn from the edges that expansion traversed:
compact `A --REL--> B` lines. The example traverses `facts`, the edges
construction grounds (guide 04), and only there do accepted
`relation_rank_hint` neurons reweight the ranking. `edge_collection`
defaults to the application-written `document_relations`; over it, or any
other collection, accepted hints weigh nothing and Enterprise adds an
`inert_rank_hints` warning saying so. Only accepted hints are read, so the
cost follows their number, not the size of the `neurons` collection.
`graph_facts` is what you feed an LLM as a grounded, ontology-governed
context block — that is the GraphRAG payload.

Each result row says how it was found. A seed has `source: "semantic"` and
its cosine `score`, even when another seed also links to it. A document
reached only through the graph has `source: "graph"`, a `score` equal to
the highest seed score × path score over every seed and path that reach
it (a path scores the product of its edge confidences times `path_decay`
per hop), and a `depth` equal to the fewest hops from any seed. A fresh
answer's rows are sorted by `score`. When a weak cache hit assists
(`"cached": "assisted"`), each row also gets `fused_score`, its fresh rank
term plus weight for a document the cached list also holds, and the rows are
sorted by `fused_score` instead: a row with a lower `score` can come first,
and `score` keeps its fresh value. Those rows are what the cache stores,
so a later exact or strong hit (`"cached": true`) serves them in the same
order, `fused_score` included. Sorting such an answer by `score` discards
the order the cache contributed; the
[cache guide](../architecture/cache.md#cache-assisted-retrieval-semantic-hybrid-and-graph-augmented-search)
gives the formula.

### The answer prompt (use this one)

Prompt wording around `graph_facts` matters for recall: the exhaustive
phrasing below recovers more of the expected facts than a "list the facts
that answer" phrasing, without loosening restraint. Hand your answering
model this shape:

```text
System:
You answer questions STRICTLY from the provided graph facts.
Never invent facts; never reword them.

User:
Graph facts (the ONLY knowledge you may use):
{graph_facts, one per line}

Question: {question}

List EVERY fact from the list above that is relevant to answering the
question, copied verbatim — do not stop at the most salient ones;
include each fact that belongs in a complete answer. Never include a
fact that is not in the list. Then answer in prose using only those
facts.
```

Two properties to preserve if you adapt it: **exhaustive selection**
("EVERY … do not stop at the most salient") — models under-select on
broad questions without it — and **verbatim copying**, which lets you
symbolically verify that each cited fact really is in the trace
(anything not in the list is a fabrication; drop it before use).

## The query cache

With `COGNIGRAPH_QUERY_CACHE_ENABLED=true`, the embedding-based text routes (semantic, hybrid, graph-augmented) get:

- an **embedding cache** (query text → vector): repeated queries skip the
  provider call entirely;
- a **result cache** with *similarity-aware* hits: a query similar (≥0.97
  by default) to a cached one returns directly; moderately similar ones
  blend the cached signal into the fresh search (RRF).

Two operational facts to internalize:

1. **Writes invalidate.** Any document write drops every cached search
   result of its tenant, whatever the collection — search answers can depend
   on documents, vectors, edges and neurons together, so you never serve
   stale hits after a load. Cached query embeddings stay.
   (This also means bulk loads followed by heavy search see cold caches;
   that's correct, not broken.)
2. `COGNIGRAPH_QUERY_CACHE_BACKEND=persistent` +
   `COGNIGRAPH_QUERY_CACHE_PATH=/data/qcache.redb` makes the *embedding*
   level survive restarts — every survivor is a provider call you don't
   pay again. Results deliberately stay in-memory (they'd be stale or
   expired after a restart anyway).

Observe and reset:

```sh
cognigraph cache stats     # GET  /api/cache/stats — direct/assisted hits, evictions
cognigraph cache clear     # POST /api/cache/clear
```

## Retrieval checklist when results look wrong

1. `FOR c IN chunks_raw FILTER c._vector == null RETURN c._key` — any
   unembedded chunks? (guide 02)
2. Lower `threshold` to 0.3 once; if results appear, it's a similarity
   calibration issue, not missing data.
3. Same query through `/api/search/hybrid` — if hybrid finds it and semantic
   doesn't, your query is terminology-bound; keep hybrid for that
   surface.
4. Check `/api/cache/stats` — a high `hits_direct` count during debugging
   means you're re-reading cached results; `cache clear` and retry.

Next: [04 — Semantic Neurons](04-semantic-neurons.md).
