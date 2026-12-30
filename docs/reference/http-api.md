# HTTP API reference

## API Endpoints

All application endpoints are served under the `/api` prefix (the UI owns
`/`); only `/health`, `/metrics`, and `/openapi.yaml` stay at the root.
Bun and Node applications can use the typed
[TypeScript client](../../clients/typescript/README.md) for the query,
document, batch, index, auth and health routes.

Every route table states the edition that serves it. The default Community
build does not mount the Enterprise-only groups: their governed routes
answer 404, and the tenant routes answer 403 with
`code: enterprise_feature_required`. The server's `/openapi.yaml` lists only
the routes of the running edition. `bun scripts/check-http-reference.ts`
fails when this page and `openapi.yaml` list different routes.

### Errors
**Edition:** Community and Enterprise

A request that fails answers with a JSON object. `error` is a message for a
person and can change; `code` is a stable name to test for:

```json
{ "error": "Document not found: documents/42", "code": "document_not_found" }
```

| Code | Status | When |
|---|---|---|
| `validation_error` | 400 | The request, a query or one of its values is not valid |
| `lua_syntax_error` | 400 | A Lua script does not parse |
| `unauthorized` | 401 | The credentials are missing, wrong, expired or revoked |
| `tenant_required` | 401 | A sign-in without a `tenant` matches accounts in several tenants |
| `forbidden` | 403 | The caller's role does not allow it, or the data is protected |
| `enterprise_feature_required` | 403 | The Community edition does not have the feature |
| `document_not_found` | 404 | The document does not exist |
| `collection_not_found` | 404 | The collection does not exist |
| `unknown_route` | 404 | The API has no such route |
| `document_conflict` | 409 | The write conflicts with what is stored, such as a key that is taken |
| `unique_violation` | 409 | Another document has the value of a unique constraint |
| `query_budget_exceeded` | 422 | A CGQL [execution budget](cgql.md#execution-budgets) ended the query; the body has `budget`, `limit` and `unit` |
| `lua_script_error` | 422 | A Lua script raised an error or used a value it cannot |
| `lua_limit_exceeded` | 422 | A Lua script reached one of [its limits](../architecture/lua.md#what-a-script-can-consume) |
| `rate_limited` | 429 | Too many requests, or too many failed sign-ins |
| `capacity_exceeded` | 429 | The server does as much of this as it may at once; try again after `Retry-After` |
| `internal_error` | 500 | The server failed; its log has the details |
| `provider_unavailable` | 502 | The embedding or completion provider failed |
| `provider_not_configured` | 503 | The server runs without the provider the request needs |
| `unavailable` | 503 | The store does not answer |
| `unreadable_record` | 503 | A control record the request depends on cannot be read |

Some refusals come before the route and have a text body or none: a body that
is not JSON or does not have the fields the route takes (400, 415, 422), one
that is too large (413), and a request that took too long (408).

### Documents
**Edition:** Community and Enterprise

| Method | Path | Description |
|---|---|---|
| GET | `/api/collections` | Collection catalog: names, types ("document"/"edge"), counts; system (`_`-prefixed) collections hidden |
| POST | `/api/collections` | Idempotently create an empty collection: `{name, collection_type="document"}`, where `collection_type` is `"document"` or `"edge"`; a field other than these two is 422 and creates nothing (a snapshot calls the type `type`, this route does not). One that exists with the other type is 409, naming the stored type (a collection keeps its type until dropped). A name must not be empty or contain `/`, and must not start with `_`; the routes that create a collection by writing into it refuse an empty name or one containing `/` with 400 as well |
| DELETE | `/api/collections/{name}` | Drop a non-system collection and all of its contents |
| GET | `/api/collections/{name}/indexes` | Declared indexes of a document collection (unknown collections list nothing). Each carries `used_for_reads`, whether the index can answer filters, and give the first rows of a `SORT`, at all: `true` for a single-field unique constraint and for a non-unique declaration; `false` for a compound unique constraint (enforced, never read), for a definition over the read-only `_vector` field that a store written before v2.9.45 can hold (it holds no entries, and filters on the field scan), and for a declaration that a store written before v2.9.82 holds without its collection (it answers no read until a declaration creates the collection). Whether one filter uses an index that can answer is decided per query, with the same rows either way. A range (`<`, `<=`, `>`, `>=`), a `SORT` with a `LIMIT` or a `MIN` or `MAX` needs the field right after those compared with `==`. Otherwise it needs `==`, or an `IN` list that names a small part of the collection, on every field of the index with a string, boolean or number (`null`, arrays and objects scan), and each number is looked up under every stored spelling that equals it (`0`, `0.0` and `-0.0` for zero), so the combinations multiply across numeric fields; a lookup that would read more than 256 of them (six zero-valued fields give 729) leaves the filter to a narrower index or a scan. See [index lookups](cgql.md#pushdown-collection-scans) |
| POST | `/api/collections/{name}/indexes` | Declare a unique constraint: `{fields[], unique=true, sparse=false, name?, index_type=persistent}`. Enforced on every write path; 409 `code: "unique_violation"` when existing documents violate it; idempotent; returns `{collection, index}`, the definition stored under the request's `name` or, without one, the fields joined by `_` with `_unique` (`_idx` when not unique), the name `DELETE` takes; an empty `name`, `.`, `..` or a name containing `/` or NUL returns 400, as does a declaration whose generated name would contain `/` or NUL, which then needs a `name`; unique constraints on edge collections, unsupported types and the read-only `_vector` field are 400; `unique: false` declares a non-unique index, which is not a constraint but can answer a filter with `==` on every one of its fields, a range or a `SORT` with a `LIMIT`, and give a `MIN`, `MAX` or `COUNT` without reading documents (see the `GET` row above for when a query uses it). Declaring an index of either kind on a collection that does not exist creates it as an empty document collection, which the catalog, reads and exports then show. That includes repeating a declaration that a store written before v2.9.82 holds without its collection. |
| DELETE | `/api/collections/{name}/indexes/{index}` | Drop a declared index by name, including names such as `email.v1`. Returns `dropped: false` when absent. |
| DELETE | `/api/collections/{name}/indexes` | Remove an existing index named `.` or `..` using `?name=.` or `?name=..`. Only these two names are accepted here because clients normalize them out of URL paths. Requires the same write scope and returns the same result as a drop by path. |
| POST | `/api/documents` | Create document |
| GET | `/api/documents` | List one page of a collection: `limit` 1 to 1000, 100 when omitted (400 outside that range), `offset` from 0. The reply's `next_offset` is the offset of the following page, `null` on the last one |
| POST | `/api/documents/embed` | Provider-batched embedding plus one atomic store transaction; at most four provider calls in flight, none started after a batch fails or the client goes away; `upsert: true` decides insert or merge inside the transaction; `update: true` checks stored keys before provider calls and at commit, returning 404 for a missing key or 409 for a changed or recreated document without storing any of the batch; with `update`, `expected` carries the documents as the client read them, and any difference from the stored document answers 409 before provider calls |
| GET | `/api/documents/{collection}/{key}` | Get document |
| PATCH | `/api/documents/{collection}/{key}` | Update document (partial) |
| PUT | `/api/documents/{collection}/{key}` | Replace document |
| DELETE | `/api/documents/{collection}/{key}` | Delete document |

The public backend facade treats `space_types`, `neurons`,
`review_policies`, `eval_specs`, `entities`, `chunks`, `mentions`, and `facts`
as M25-managed collections, and `side_views`, `fact_semantics` and
`construction_refusals` as machine-generated ones that only their generating
job writes. Generic reads and catalog visibility remain compatible, but
collection creation/drop/indexing, document CRUD, embedding, batch, graph,
Lua, and CGQL mutation paths reject writes to those eleven names with 403
before backend mutation. Underscore-prefixed authority collections remain hidden from
both reads and writes.

### Search
**Edition:** Community and Enterprise

| Method | Path | Description |
|---|---|---|
| POST | `/api/search/vector` | Pre-computed vector search |
| POST | `/api/search/text` | Plain BM25 full-text search over string fields (`GraphBackend::text_search`); no embedder required — backs the document browser's search box |
| POST | `/api/search/query` | Parsed, read-only CGQL; `language` may be omitted or set to `cgql`. Opaque backend-native text is disabled. |
| POST | `/api/search/semantic` | Text → embed → vector search → fetch docs |
| POST | `/api/search/hybrid` | Native BM25 + vector with RRF fusion. An error in either leg fails the request with that error's status (404 for a collection that does not exist, 403 for a system collection); an empty collection is not an error. Only the opt-in side-view leg is best-effort and reports `side_views: "skipped: …"`; such a partial answer is never stored in the query cache, so a repeat runs the side-view leg again and reports again if it still fails. Defaults: `bm25_weight` and `vector_weight` 0.5, `rrf_k` 60, `threshold` 0.7, `limit` 10 (at most 1,000); `limit: 0` answers `{"results": [], "count": 0}` without the `bm25_*` fields |
| POST | `/api/search/graph-augmented` | Semantic seeds + multi-hop graph traversal. `edge_collection` defaults to the application-written `document_relations`; pass `"facts"` to rank construct-built facts, which is the only collection where accepted `relation_rank_hint` neurons can apply. Responses computed in the request (fresh or cache-assisted) add `warnings` with code `unexpanded_seeds` when a seed was not expanded through the graph (see the traversal budget below), and Enterprise adds code `inert_rank_hints` when accepted rank hints exist but `edge_collection` is not exactly `facts`; strong cache hits omit `warnings`. Rank hints are read only from the managed `neurons` collection: Enterprise accepts `neurons_collection` only as `"neurons"` and refuses any other name with 400. |

No read returns a document's stored vector (its top-level `embedding`
field), in any storage mode: document reads, listings, search rows, CGQL
results and traversals leave it out, while vector search still uses it and a
snapshot export (`/api/admin/export`) returns the document as stored, vector
included. The vector, semantic, hybrid and graph-augmented routes refuse
`include_embedding: true` with 400; `false` or no flag is accepted. The
result cache stores the rows as returned.

A read says that a vector is stored instead: when a document's `embedding` is
a non-empty array of numbers, every read of it (the same reads as above)
carries a read-only `_vector` field, `{"dimension": 384}` for a
384-component vector. The marker is no field of the document: an export
leaves it out, and a written `_vector` is ignored on every write, with one
meaning: a replace (`PUT`, a batch `replace`, CGQL `REPLACE`) whose body
carries `_vector` and no `embedding` keeps the stored vector, so writing back
a document as it was read does not drop it. A replace with neither removes the vector, and a partial update that
does not name `embedding` keeps it. `_vector` is reserved: a document field
of that name is not stored.

The vector route rejects an empty `vector` with 400. A nonempty index
rejects an unknown length with 400 and lists its indexed dimensions. An
empty index returns no hits for a valid query. In both resident and paged
[sidecar modes](../architecture/native-storage.md#migration-path-beyond-v1),
a replaced or deleted vector's base dimension can remain indexed until
rebuild, even in an empty collection. The semantic,
hybrid and graph-augmented routes refuse their embedded query the same way,
which shows up as a 400 when the embedding model's dimension differs from
the collection's. A query vector outside the range vector search scores
(below) is refused with 400 on the same routes. `threshold` must lie between -1 and 1 on all four routes.

Vector search scores an embedding only when every component is finite and,
unless it is all zeros, its largest absolute component divided by 127 and its
Euclidean norm are both normal 32-bit floats (about
1.2e-38 to 3.4e38). A document whose stored embedding falls outside that
range is kept and readable but is never a vector hit, in every storage
mode.
Hybrid search also requires `rrf_k` greater than 0 and `bm25_weight`,
`vector_weight` and `side_view_weight` of at least 0. These numbers are
checked before the query is embedded. A leg whose weight is 0 adds no rows:
a document only it found is left out, a document another leg also found
keeps that leg's score, and when every leg weighs 0 the answer is empty.
Each fused term is finite, but weights near the largest double, or a very
small `rrf_k`, can make a document's summed score overflow; such a request
is refused with 400 and nothing is cached, while any finite score, however
large, is answered.

When the embedding provider fails or answers with something unusable (an
error status, a missing, empty or repeated vector, vectors of different
lengths, or a length other than the provider's dimension), the semantic,
hybrid and graph-augmented routes and `/api/documents/embed` answer 502 with
a fixed body, and `/api/documents/embed` stores nothing. Vectors are matched
to inputs by the `index` the provider returns, not by their order in the
answer. A provider's dimension is the configured one, or the length of the
first answer it accepted since the server started:

```json
{
  "error": "The embedding provider failed; the server log has the details",
  "code": "provider_unavailable"
}
```

A server started without `COGNIGRAPH_EMBEDDING_PROVIDER` answers the same
four routes with 503: the server is running as configured, and retrying will
not help until the provider is set.

```json
{
  "error": "No embedding provider is configured; set COGNIGRAPH_EMBEDDING_PROVIDER",
  "code": "provider_not_configured"
}
```

A result row is never built from a failed read. When a vector hit's
`document_id` names a document in another collection and the store cannot
read it, when hybrid search cannot read a document only the side-view leg
found, or when graph-augmented search cannot list its accepted rank hints,
the request fails with 503 instead of returning the hit itself or
`document: null`. A pointer to a document or collection that does not exist,
or into a collection the API does not expose, is ordinary data: the hit is
returned as itself (a side-view row keeps no document). An accepted rank
hint that does not parse is refused with 503 naming its key.

A request those routes refuse anyway (a bad parameter, a managed
collection) keeps its own answer. Full-text and vector search with a
supplied vector need no provider.

The construct routes and jobs that ask the completion provider answer the
same way with `"The completion provider failed; …"`; a failed job records
that text as its error message, and a proposal the provider could not answer
is skipped with the reason `completion error: the completion provider
failed; the server log has the details`. The provider's own status and body
never reach the caller. The server log keeps them as a `provider failed`
warning naming the provider and the step, cut to 1 KiB; the server reads at
most 8 KiB of a provider's error body.

Fresh vector and semantic results use descending exact score. Equal
exact scores retain the first-stage order, including at the `limit`
boundary. That stage ranks quantized candidates by approximate score
and uses the embedding row key for equal first-stage scores. A sidecar
delta row can outrank a base row at that stage even if their exact scores
tie. For example, with query `[1, 1, 1]`, row `z = [6, 0, 0]` can precede
`a = [4, 4, -2]` despite equal exact scores.

Fresh hybrid results use descending fusion score and break ties by
document id. Two documents found by different legs at the same rank can
tie when the legs have equal weight.

For semantic, hybrid and graph-augmented search, a weak cache hit can
change that order even when the documents are unchanged. An assisted
answer keeps each fresh `score` and sorts by descending `fused_score`.
Ties keep the fresh order. A strong hit replays the stored order, including
any `fused_score`. See the [graph retrieval example](../dataops/03-retrieval.md).

In hybrid search a chunk row or side view counts for the parent document its
`document_id` names, so the vector and side-view legs can return one parent
several times. `parent_hits` says how those hits count: `best` (the
default) counts only the parent's best hit, at that hit's rank in the leg, so
every leg gives a document at most one contribution, as the text leg does;
`sum` adds every hit at its own rank, so a document with many matching chunks
collects several contributions; `collapsed` first reduces each leg to its
distinct parents and ranks them 1, 2, 3 and so on. Any other value is
refused. `best` ranks better when queries and documents share a language;
when they do not, the text leg matches poorly, and evidence weighting
(below) lowers it or leaves it out. Before 2.9.15 the default was `sum`.

The text leg of hybrid search counts by the evidence of its own result.
Its term coverage is the share of the query's term weight whose terms occur
in the searched fields of `documents_collection`: each query term weighs
its BM25 inverse document frequency, and a term no document holds weighs the
most a term can. It is read from the text index's term dictionary along
with the hits, without reading any document. Under `bm25_weight_mode:
"evidence"` (the default) `bm25_weight` is the most the leg can weigh,
and the weight applied is `bm25_weight × min(1, max(0, 2 × coverage − 1))`:

| Term coverage | Weight applied |
|---|---|
| every term known (1.0) | `bm25_weight` |
| 0.75 | half of `bm25_weight` |
| one half or less | 0: the leg adds no rows and the vector legs rank alone |

A query in another language than the documents, or one whose distinctive
words the collection does not use, has a low coverage, so its noisy text
matches no longer outvote the vector legs. The rule cannot tell an exact
name inside a sentence in another language from noise: such a query also
counts as weak evidence. `bm25_weight_mode: "fixed"` applies
`bm25_weight` as given, as every version before this mode did; any other
value is refused. A `bm25_weight` of 0 removes the leg in either mode.

The response reports the weight in `bm25_weight_applied` and the coverage
in `bm25_term_coverage`; an answer served from the result cache reports
the values it was fused with. The mode is part of the cache key, and every
write flushes the result cache, so an answer fused against an older
vocabulary is not served.

```json
{
  "count": 2,
  "results": [ ... ],
  "bm25_weight_applied": 0.0,
  "bm25_term_coverage": 0.18
}
```

Search routes cap the counts a caller may ask for and answer 400 above the
cap: `limit` (and `seed_limit` on the graph-augmented route) at 1,000, and
`graph_facts_limit` at 10,000. The cap is checked before anything else, so it
applies even when no embedding provider is configured. Text-search field
names must not be empty or start with `-`.

Traversal is bounded the same way. `max_depth` on `/api/graph/traverse` and
on the graph-augmented route may not exceed 10, and a traversal that expands
more than 10,000 paths stops with HTTP 400 whatever depth was asked for. To
list what can be reached in a densely linked graph, set `unique_vertices` to
`"global"` on `/api/graph/traverse`, or use a CGQL traversal with
[`uniqueVertices: "global"`](cgql.md#traversal-options). A traversal whose
paths carry more than 64 MiB of vertex and edge documents (their JSON text,
counted once per path a document is on) also stops with HTTP 400: every path
repeats its prefix, so large vertices, such as ones with embeddings, reach that
limit with far fewer paths. Both budgets also apply to traversals in CGQL and to
Lua `graph.traverse`.

With a `target_vertex` the traversal looks for the best path to it, or the best `k`.
`max_depth` may then be 100, and in place of the 10,000 paths the search may look at 250,000 edges, and
[what counts toward them](cgql.md#shortest-path-between-two-documents) is the same as in
CGQL. One that needs more stops with HTTP 400; an empty `results` means that there is no
path within `max_depth`.

The graph-augmented route spends one such budget for the whole request: the
paths and document bytes of every seed's traversal are added up, and once a
seed's paths do not fit, that seed and every later one are not expanded.
Seeds are expanded best first. A seed left unexpanded, because the budget
was spent or because its own traversal was refused, keeps its own row, and
the response's `warnings` carries one entry with code `unexpanded_seeds`
listing each such seed with a `reason`. A missing edge collection is an
empty graph and is not reported.

### Graph
**Edition:** Community and Enterprise

| Method | Path | Description |
|---|---|---|
| POST | `/api/graph/relationships` | Create/upsert relationship |
| GET | `/api/graph/relationships` | Get edges by vertex and direction |
| POST | `/api/graph/traverse` | Graph traversal |

`GET /api/graph/relationships` answers one page of the vertex's edges in
`_key` order. `limit` is the page size, 100 by default and at most 1,000; a
larger `limit`, or 0, is refused with 400. `after_key` returns the edges
whose key sorts after it. The response carries `results`, `count` (the edges
in this page), `limit`, `has_more`, and `next_after_key`: the key to pass as
`after_key` for the next page, or `null` when no edges remain. An edge
written or deleted between two pages changes only whether that edge
appears; no other edge repeats or is skipped.

`POST /api/graph/traverse` takes the same options as `graph.traverse` in Lua:

| Field | Meaning | Without it |
|---|---|---|
| `start_vertex` | `_id` of the vertex to start at | required |
| `edge_collection` | The one edge collection to follow | `document_relations` |
| `edge_collections` | Several, in place of `edge_collection`: a list of names, or of `{ "edge_collection", "direction" }` for one with a direction of its own. A path may [change from one to another](cgql.md#several-edge-collections) at any vertex | |
| `direction` | `outbound`, `inbound` or `any` | `outbound` |
| `max_depth`, `min_depth` | Steps of the longest and of the shortest path returned | 3 and 1; with a `target_vertex` 100 and 1 |
| `min_confidence` | Edges below it are not followed | every edge is |
| `path_decay` | Factor on the score of a path for each step | 0.8 |
| `unique_vertices` | `path` for every path, `global` for each vertex once, by [its best path](cgql.md#traversal-options) | `path` |
| `target_vertex` | `_id` of a vertex: only the [shortest path](cgql.md#shortest-path-between-two-documents) to it is returned, or the best `k` | every path is |
| `prefer` | Which path to `target_vertex` is the shortest: `steps` for the fewest edges, `score` for the highest score | `steps` |
| `k` | How many paths to `target_vertex` to return, from 1 to 100, [the best first](cgql.md#several-paths-between-two-documents) | 1 |

The limits hold for the traversal as a whole, not for each collection. Both
`edge_collection` and `edge_collections`, an empty list, or a collection named
twice, or a `min_depth` above `max_depth` is refused with 400, and a collection that does not exist with 404.
With a `target_vertex`, `min_depth` is 0 or 1, `unique_vertices` is refused, and
`prefer: "score"` needs a `path_decay` between 0 and 1. `prefer` or `k` without a
`target_vertex` is refused too.
`global` is also the way out when a dense graph has too many paths.

Generic edges cannot use a managed collection or point into a managed vertex
collection. This prevents an ordinary relationship write from manufacturing a
`facts` edge or attaching an ungoverned edge to `entities`, while typed
construction retains narrow access through the server's internal managed
backend.

### Construction & Neurons (graph scopes)
**Edition:** Enterprise

| Method | Path | Description |
|---|---|---|
| POST | `/api/construct/governed-ingest` | Resolve the current M25 approved revision through the existing promotion head, then explicitly ground at most 1,000 supplied chunks from its embedded typed candidate; native atomic-batch capability required. The transition lock covers one batch, not a multi-request corpus generation or head-triggered switch. |
| POST | `/api/construct/directed` | Synchronous taxonomy-directed extraction over 1–32 chunks; one main-provider completion, deterministic evidence gates, and atomic replacement of the directed facts of the requested relations for supplied chunks; rule-grounded facts and other relations' directed facts stay while the chunk text is unchanged, and changed text removes every earlier occurrence of the chunk. Empty valid output replaces with zero; malformed output preserves occurrences. Missing space is auto-created rule-less once the model has answered; active deployments fence this legacy writer, checked before the model call and again before writing, and the model call does not block other governed writes. No directed job kind. [Limits and examples](../examples/construction/README.md). Gate rejections are returned as `skips` strings and, since v2.7.22, as structured `refusals` rows recorded in the generated `construction_refusals` ledger |
| POST | `/api/construct/ingest` | Ground chunks and atomically reconcile text, mentions, and independently keyed fact occurrences (accepted neurons applied; native atomic-batch capability required; write scope). Sanitized-key collisions fail closed; legacy chunks without raw `chunk_id` require a derived-collection rebuild. |
| POST | `/api/construct/evaluate` | Recall + restraint vs an eval spec (read scope despite POST). 400 when any expected or forbidden line is not `A --REL--> B` with non-empty parts and a single `--` before `-->`, naming the question and the line; answer-eval and propose refuse the same specs |
| POST | `/api/construct/answer-eval` | Answer-level recall/restraint through the graph-augmented trace (write scope, because each question costs one completion call, two with `two_pass`; at most 100 questions per request, more is 400 before any call; needs the completion provider; optional `two_pass`, `evidence_sentences`) |
| POST | `/api/construct/advise` | Gate advisor: per rule, where `require_in_sentence` is safe (suggestion) vs the author's call (REVIEW flag) — deterministic, read scope |
| POST | `/api/construct/propose` | Gap-directed neuron proposals, stored `proposed` (write scope). Gaps come from `gaps` lines, a live evaluation, or since v2.7.37 from stored side views (`side_views`: a source `collection`, optional `documents`, `min_support`, `max_candidates`, `dry_run`); side-view proposals also carry `proposed_from` and `side_view_source`, and a dry run needs no provider. Skipped gaps are also recorded as `refusals` rows with gate codes in the `construction_refusals` ledger |
| POST | `/api/construct/review` | Judge pending proposals + apply the per-space review policy (write scope; `limit` slices for cron-able drains, Lane A+ via the attested judge pair) |
| POST | `/api/construct/draft` | Ontology drafter: NEW space type from chunks into `space_type_drafts` — structurally inert (write scope). `per_document` drafts each title-grouped document separately; `async: true` (with `Idempotency-Key`) enqueues a durable `construct.draft` job instead and returns the submission envelope — required for real corpora, since drafting spends two completions per document and runs past the request timeout. A synchronous draft is refused with 409 while a `construct.draft` job for the same space is queued or running |
| POST | `/api/construct/draft/{id}/accept` | Attributed human acceptance: draft becomes vocabulary in `space_types` (write scope) |
| POST | `/api/neurons` | Author a neuron (validated; always stored `proposed`) |
| GET | `/api/neurons` | List (`space_type`/`status` filters). Pages of `limit` neurons, 100 by default and at most 1,000 (`0` or above 1,000 is 400), from `offset`; the response carries `count`, the effective `limit`, `offset` and `has_more` |
| GET | `/api/neurons/graduation` | Leave-one-out redundancy candidates. The corpus is grounded twice whatever the number of accepted neurons |
| POST | `/api/neurons/{key}/accept\|reject\|retire` | Attributed lifecycle transitions: accept or reject a proposed neuron, retire an accepted one; any other move answers 409. Each appends to `review_history` |

Graduation, review and the neuron list never run on a partial read: a failed
read of the space's chunks or neurons is 503, and so is a stored chunk
without a key or text, or a stored neuron that does not parse (the error
names its key). Review checks every proposal of its batch before judging
any. A `chunks` or `neurons` collection that does not exist yet reads as
empty.

### Side-views (graph scopes)
**Edition:** Enterprise

| Method | Path | Description |
|---|---|---|
| POST | `/api/sideviews/generate` | Convenience `sideviews.generate` job submission; requires Idempotency-Key, side-view completion, embedding, and atomic batches. Freezes up to 10,000 exact ordinary-source keys, reads text on execution, clamps requested count to 1–50. Regeneration replaces per-parent rows; deletes share cascade/publication fencing. |

Provider/model inheritance and current restrictions are in the
[operator reference](../operations/jobs.md#side-view-generation-and-configuration).
Side-views are retrieval aids, never governed facts. Hybrid retrieval opts in
with `include_side_views: true`.

### Durable governed jobs (graph scopes)
**Edition:** Enterprise

| Method | Path | Description |
|---|---|---|
| POST | `/api/jobs` | Idempotently submit `construct.ingest`, `construct.evaluate`, `construct.draft`, or `sideviews.generate` work; M21 context v4 selects verified local-CAS evaluation/job v2, M22 context v5 selects prepared-corpus derivation/job v3, and M23 context v6 selects raw-document preparation plus derivation/job v4 |
| GET | `/api/jobs` | List projected job summaries with a tenant/filter-bound cursor and `archived=exclude\|include\|only`; `offset` is refused |
| GET | `/api/jobs/{id}` | Read immutable input, result/error, and transition history; successful M21-M23 results include a durable `artifact_consumption` receipt, with a derivation receipt for M22/M23 and a nested preparation receipt for M23. A stored job record that does not parse answers 503 naming its collection and key, here and on every job route that reads it |
| POST | `/api/jobs/{id}/cancel` | Owner-or-Admin cooperative cancellation |
| POST | `/api/jobs/{id}/retry` | Owner-or-Admin idempotent resume/restart retry. Invalid work, a mismatched total, an impossible resume checkpoint or a contradictory success on replay can return 409. See [job recovery](../operations/jobs.md#catalog-reconciliation-and-archival). |
| GET | `/api/admin/jobs/status` | Admin queue limits, active/ready/running state, whether the tenant is paused and why (`pause_reason`), stranded job count, and catalog reconciliation health |
| POST | `/api/admin/jobs/recover` | Admin dry-run/apply recovery of unheld `Running` or `CancelRequested` jobs and unscheduled `Queued` jobs unless paused. Preview and apply both return 503 for unreadable job bodies, including pending cancellations. A job whose stored work cannot be scheduled is listed with `from` and `to` equal and a `refused` reason, in the preview and on apply, and the other jobs are still recovered. A tenant fenced by a failed recovery is first recovered again (jobs and promotion records); while that still fails the route answers with its error (503 for an unreadable record). `{"dry_run": true}` never retries it: for a fenced tenant it answers 409 and changes nothing. The first request to a tenant after a start can [run its recovery first](../operations/jobs.md#the-first-request-after-a-start), also when it is a preview. The JSON body is required, `{}` to apply |
| POST | `/api/admin/jobs/reconcile` | Admin bounded dry-run/apply hot/archive/catalog repair |
| POST | `/api/admin/jobs/archive` | Admin bounded dry-run/apply terminal archival; no purge |
| POST | `/api/tenants/{name}/quotas` | Host-admin quota merge; `max_active_jobs` may lower but not exceed the host cap |
| GET | `/health/jobs` | Durable job repository readiness (unauthenticated, root path) |

`GET /health/jobs` reports failures observed by startup recovery or
queue/catalog operations as `jobs: unavailable`; the failures themselves name
tenants, so they go to the server log, not to the unauthenticated caller. It
does not rescan all job history per health request. It is an operational root endpoint alongside
`/health` and `/metrics`. New submissions and retries answer 429 with
`Retry-After: 1` when tenant or process-wide job capacity is full, or while
startup recovery has not yet counted all unfinished jobs. An accepted
submission or retry can replay despite these job limits. A full tenant store
pool can also answer 429 before replay is checked; retry with the same key
once a store is free ([job capacity](../operations/jobs.md)). Quota updates and final slot
reservation share the job transition barrier. Suspended jobs remain counted
globally while their tenant queue is fenced, and worker panic cleanup clears
in-process running/scheduler occupancy after attempting a durable failed
transition. Capacity is reusable only when that terminal write succeeds; a
write failure leaves the job and its slot conservatively occupied and degrades
health.

### Signed evaluation and Semantic Repair governance (specialized scopes)
**Edition:** Enterprise

| Method | Path | Description |
|---|---|---|
| GET | `/health/promotions` | Promotion and signed-governance repository and authoritative-chain readiness (unauthenticated, root path) |
| GET | `/api/governance/status` | Tenant-local configured-root and actor status; never private material |
| GET | `/api/governance/keys` | Cursor-list root-certified public registrations |
| POST | `/api/governance/keys` | Admin submits an externally root-signed public registration |
| GET | `/api/governance/keys/{id}` | Inspect one public registration |
| POST | `/api/governance/keys/{id}/revoke` | Admin submits a prospective root-signed revocation |
| GET | `/api/governance/revocations` | Cursor-list immutable revocation history |
| GET | `/api/governance/revocations/{id}` | Inspect one immutable revocation |
| GET | `/api/governance/policies` | Cursor-list signed policy revisions |
| POST | `/api/governance/policies` | `policy-author` submits a signed immutable revision |
| GET | `/api/governance/policies/{id}` | Inspect one signed policy revision |
| POST | `/api/governance/policies/{id}/approve` | Distinct `policy-approver` signs the exact revision |
| GET | `/api/governance/approvals/{id}` | Inspect one signed approval |
| GET | `/api/governance/bindings/{approval_id}` | Resolve the exact context-v2 governance binding |
| GET | `/api/governance/artifact-attestations` | Cursor-list at most 50 compact immutable attestation summaries; full signed records remain on the detail route |
| POST | `/api/governance/artifact-attestations` | `artifact-attestor` submits a pre-signed exact-byte manifest claim |
| GET | `/api/governance/artifact-attestations/{id}` | Inspect one immutable public artifact attestation |
| POST | `/api/governance/artifact-bindings/resolve` | Resolve five active attestations to the exact context-v3/v4/v5/v6 binding set |
| POST | `/api/promotions/evidence` | `promoter` registers an immutable four-job v2 through v6 evidence bundle |
| GET | `/api/promotions/evidence` | Cursor-list promotion evidence |
| GET | `/api/promotions/evidence/{id}` | Inspect one immutable evidence bundle |
| POST | `/api/promotions/evidence/{id}/promote` | `promoter` submits a signed promote intent; gates and head CAS still apply |
| POST | `/api/promotions/evidence/{id}/reject` | `promoter` submits a signed reject intent |
| GET | `/api/promotions/decisions` | Cursor-list immutable decisions |
| GET | `/api/promotions/decisions/{id}` | Inspect one immutable decision and stored signed intent |
| GET | `/api/promotions/current/{space_type}/{channel}` | Read the repairable selection projection |
| POST | `/api/promotions/current/{space_type}/{channel}/rollback` | `promoter` submits an exact signed rollback intent |
| GET | `/api/admin/promotions/status` | Admin authority/recovery status. A stored promotion, evidence, key or attestation record that does not parse answers 503 naming its collection and key, here and on every promotion route that reads it, and fences the tenant's promotion mutations |
| POST | `/api/admin/promotions/reconcile` | Admin dry-run/apply derived-head reconciliation |
| POST | `/api/admin/promotions/recover` | Admin full signed-authority validation and recovery; a tenant fenced by a failed recovery has its jobs recovered again too. Always applies: it reads no body and has no dry run |
| GET | `/api/admin/artifact-custody/evidence/{id}` | Live Admin-only deterministic M24 recovery plan for one immutable M21-M23 evidence record; metadata only, no CAS mutation |
| GET | `/api/semantic-repairs/revisions` | Cursor-list compact immutable revision summaries (default/max 8); candidate and signature stay on detail |
| POST | `/api/semantic-repairs/revisions` | `policy-author` submits one pre-signed revision embedding the exact unchanged M22 typed candidate |
| GET | `/api/semantic-repairs/revisions/{id}` | Inspect one immutable revision and embedded candidate |
| POST | `/api/semantic-repairs/revisions/{id}/review` | Distinct `policy-approver` submits one pre-signed final approve or reject review |
| GET | `/api/semantic-repairs/reviews` | Cursor-list compact immutable review summaries (default 25, max 100); signature stays on detail |
| GET | `/api/semantic-repairs/reviews/{id}` | Inspect one immutable review |
| GET | `/api/semantic-repairs/current/{space_type}/{channel}` | Resolve only when the existing promotion head selects the exact independently approved revision digest |

The external root public key is process configuration, never tenant data. The
HTTP service and CLI accept already signed statements only; private-key fields
are rejected and no accepted authority or stored record contains signer private
material. Stable principal ids enforce author/approver/promoter/attestor duty
separation across key rotation; they are registered in canonical form (NFC,
trimmed, lower case) and compared in that form, and one user account holds
one principal. Revocation is prospective. A signed policy revision may pin
`minimum_authority_generation`; older evidence is refused at registration and
at decision time. A rejection is final for its evidence bundle.

M20 artifact records bind one canonical manifest and exact usage subject for
each of corpus, graph, oracle, scorer, and verifier. Context v3 requires all
five bindings, evidence copies the candidate and baseline sets, and the signed
promotion intent binds their aggregate authority digest. Signed locations are
audit observations: the server never fetches them, stores the external bytes,
or proves that `construct.evaluate` consumed them. Evaluation still reads the
live tenant graph. Native snapshots include authority records and manifests,
not external bytes.

M21 context v4 adds a closed loader plan and uses an optional operator-staged,
tenant-incarnation-scoped local CAS. The worker streams and rehashes every blob
named by the five stored manifests, parses verified singleton graph/oracle
JSON, and evaluates that immutable fact set and EvalSpec instead of the live
graph. Scorer/verifier blobs must match the executable-path digest pinned
through `current_exe()` at server startup but are not executed and provide no
mapped-code or independent verifier-verdict proof. The successful job's receipt
is finalized after scoring and binds the exact job execution, five consumed
slots, and canonical result. Its unkeyed hash does not authenticate authorship
by itself; evidence v4 and the signed consumption authority digest carry it
into governed authority. This adds no network fetch,
artifact upload, graph-derivation proof, external receipt signature, deployment,
quorum, or HA surface.

M22 context v5 pins loader plan v2 and a nested prepared-corpus derivation plan.
The corpus manifest must contain one canonical `corpus.json` bound to the
space, corpus revision, and preprocessing digest. The graph manifest must
contain exactly canonical `candidate.json` and `graph.json` entries. The worker
resolves the candidate's base space and accepted neurons into the effective
configuration, replays the existing Semantic Neurons grounding function over
the prepared chunks, and derives sorted unique evidence-bearing fact rows
without reading the live backend. It reconstructs the full canonical
evaluation-graph envelope and requires exact object, byte, facts-digest, and
content-address equality with the attested `graph.json` before scoring.

Job v3 stores receipt v2 with a nested corpus/candidate/configuration/plan/
fact/graph derivation binding. Evidence and decision v5, head v3, and the
domain-v3 signed promoter intent carry an explicit aggregate derivation-
authority digest. Recovery, reconciliation, and Native stored-plus-incoming
snapshot preflight validate those links; CAS bytes remain external. The
receipt's unkeyed hash is a server record bound by later signed authority, not
an independent attestation.

The derivation input begins at prepared chunks and its output is only the
canonical evaluation-fact projection. It does not replay raw-document
preprocessing or reconstruct persistent chunks, entities, mentions, indexes,
trigger spans, or storage keys. It does not publish or deploy a graph, execute
staged code, switch a consumer, remotely attest a host, or add quorum or HA.

M23 preserves that M22 meaning and adds a fresh context-v6 authority
generation upstream of it. Loader plan v3 requires the corpus attestation to
use `cognigraph.reproducible-prepared-chunk-corpus.v1` with exactly two sorted,
non-executable `application/json` entries: canonical `corpus.json` followed by
canonical `documents.json`. `documents.json` is a closed schema-v1 set bound to
the target space, corpus revision, and preparation-plan digest. Its rows are
sorted by unique non-blank NFC/control-free document id and contain an
NFC/control-free title; ids and titles are each capped at 1,024 UTF-8 bytes.
Every row also carries the exact media type `text/plain; charset=utf-8`, exact
byte length, SHA-256 digest, and canonical unpadded base64url payload. It is a
package of exact UTF-8 text bytes, not an arbitrary PDF, HTML, office-document,
archive, or OCR input surface.

The pinned preparation plan freezes Unicode 17.0.0, strips one leading UTF-8
BOM, rejects invalid UTF-8 and controls other than CR/LF/TAB, maps CRLF and
bare CR to LF, normalizes to NFC, and enforces the per-document normalized-byte
cap at that post-newline/NFC stage before whitespace collapse. It trims
line-edge Unicode whitespace, collapses interior whitespace runs, treats blank
lines as paragraph boundaries, and rejects documents with no non-blank paragraph.
Preparer version 1 joins lines and packed paragraphs with one ASCII space.
Version 2 joins lines with one LF and packed paragraphs with two LFs.
The separators count toward the chunk and aggregate normalized-byte limits.
See the [split and rejoin rules](../operations/governance/raw-documents.md#line-aware-preparation). It greedily emits
byte-bounded chunks without overlap, preferring a `.`, `!`, or `?` boundary
only when followed by whitespace or paragraph end, then a whitespace boundary,
then the largest fitting UTF-8 boundary. A chunk id is
`d-<full lowercase sha256 of the NFC document-id UTF-8>-c<eight-digit ordinal>`;
the final rows are sorted. The reconstructed canonical `corpus.json` must equal
the signed object, bytes, length, and SHA-256 address before the unchanged M22
corpus-to-graph derivation can run.

M23 uses job v4, consumption plan and receipt v3, derivation receipt v2,
preparation plan and receipt v1, context/evidence/decision v6, head v4, and
signed `cognigraph.promotion-intent.v4`. The intent explicitly binds the nested
preparation-authority digest. Earlier M22 records remain prepared-corpus
authority and are never reinterpreted as raw-document preparation; a normal
M23 adoption uses a fresh target channel.

Preparation receipts are address-durable rather than byte-self-contained.
They bind the signed corpus manifest, exact `documents.json` and `corpus.json`
content addresses, and the pinned plan. The enclosing derivation receipt and
later four-run evidence establish downstream derivation/preparation authority;
the preparation receipt does not claim that authority by itself. Neither layer
copies those byte streams into jobs or Native snapshots. Re-execution
therefore requires the external tenant-incarnation CAS, which operators must
back up and replicate separately. M23 does not extract text, run OCR, parse containers, materialize the
prepared corpus into tenant document/chunk/entity/mention collections, rebuild
the complete operational graph, publish or deploy artifacts, execute staged
code, switch a consumer, or add distributed scheduling, replication, quorum,
consensus, or HA.

M24 closes only that external byte-recovery boundary. The Admin plan endpoint
projects one immutable M21-M23 evidence record into a timestamp-free canonical
union of its exact candidate/baseline artifact sets, historically valid M20
attestation identities, and sorted unique blob addresses. The server performs
no CAS read or write for this projection. `cognigraph-artifacts` supplies the
same tenant-scope and digest verifier to online evaluation and the offline CLI.
The CLI creates and rereads a closed content-addressed bundle and restores a
complete absent scope through verified sibling staging and no-replace
publication. Into an existing scope it adds only the missing blobs, each
verified while staged and published without replacement, after rereading the
blobs already present. A final normal-CAS reread precedes the external restore
receipt, which lists the added and the already present blobs.

No M18-M23 generation changes: custody observations neither authorize
promotion nor change evaluation quality. The unkeyed receipts prove one
successful read, not ongoing custody, backup provenance, freshness,
availability, independent replication, encryption, RPO/RTO, or HA. Native
database recovery must be composed with the CAS bundle and externally
retained configuration/trust/secrets.

M25 leaves every M18-M24 promotion wire contract unchanged. It stores the
exact M22 schema-v1 construction candidate in one tenant/incarnation/target-
bound immutable statement signed by an active root-certified PolicyAuthor. It
also binds the observed base promotion-head decision id, with explicit JSON
`null` required for a fresh target rather than field omission.
One independent PolicyApprover signs the revision's only final approve or
reject review; author and approver separation uses stable principal identity,
not key id. Approval does not select or materialize anything. Governed
resolution requires the existing promotion head for the same target to select
that exact recomputed candidate digest. Missing, rejected, mismatched,
unselected, revoked-at-admission, or same-principal authority fails closed.

The signed revision and review live in the hidden
`_cognigraph_semantic_repair_revisions` and
`_cognigraph_semantic_repair_reviews` collections. Their recovery and Native
stored-plus-incoming snapshot validation join the existing signed-authority
union. The public server and CLI receive pre-signed JSON only and never receive
a private key. Legacy semantic collections remain readable, but their existing
rows are not retroactively certified. Normal adoption uses a fresh target
channel and new signed authority.

`POST /api/construct/governed-ingest` is the narrow consumption point: it
resolves the existing head and approved revision, uses the embedded candidate
directly, and invokes the normal atomic construction reconciler for the
supplied chunks. Selecting a head does not call this route automatically.
Each call is capped at 1,000 chunks and holds the tenant's promotion
transition lock through its one atomic batch; multiple calls do not form a generation-atomic
deployment and can be separated by another promotion.
M25 adds no durable repair job, drift scheduler, signed judge qualification,
new artifact kind, CAS write, retained graph generation, consumer switch,
distributed writer, or HA behavior.

The selected head is a singleton control-plane pointer, not deployment,
consensus, quorum, or HA.

Governance model: the legacy Semantic Neuron authoring workspace remains human
by default. Its measured, injection-gated LLM judge
(`cognigraph_construct::judge`, two-stage since `judge-policy-v2`: taint
screener then quality judge, versioned `POLICY_REV`) can auto-accept only an
eligible `relation_hint` under an existing `review_policies/{space}` document;
aliases, blockers, rank hints, malformed screener output, and malformed quality
verdicts all queue for a human. That policy document and its model list are not
M25 signed judge qualification. Judge output is upstream authoring evidence,
not Semantic Repair authority: only the separately signed exact candidate,
independent review, and matching existing promotion head satisfy M25.
Vocabulary drafts are structurally inert in their own collection until an
attributed typed acceptance.

Multi-tenancy follows the same structural
principle: one backend store per tenant, routed at a single choke
point — the auth middleware wraps each handler future in a task-local
tenant scope. Admission captures the immutable incarnation, concrete backend,
and cache under the tenant lifecycle lock. The `RoutedBackend`/`RoutedCache`
facades (`server/src/tenancy.rs`) retain those handles across awaited provider
work and tenant recreation; Lua transfers the context into its worker and
cleanup supervisor. User administration holds the lifecycle lock through its
shared-control-store operation. Raw CGQL needs no rewriter, and no
cross-tenant read path exists for any role (host-admin manages tenant
records under the dedicated `TenantAdmin` scope, never tenant data).
Auth lives in a separate control store.

### Verified Semantic Repair generations (M26; Promoter and governance readers)
**Edition:** Enterprise

| Method | Path | Description |
|---|---|---|
| POST | `/api/semantic-repairs/generations` | Promoter builds one immutable verified graph generation from the current M22/M23 promotion head, the approved M25 authority, their receipts and the prepared corpus in the tenant-local CAS, with its semantic impact against the baseline; building does not deploy. Authentication is required even when the rest of the server runs without it |
| GET | `/api/semantic-repairs/generations` | List generations (governance reader) |
| GET | `/api/semantic-repairs/generations/{id}` | One complete generation |
| POST | `/api/semantic-repairs/generations/{id}/deploy` | Promoter-signed deployment or one-step rollback: in one atomic batch, replaces the space's chunks, mentions and fact occurrences, validates or inserts shared entities, appends the deployment decision and advances the head; rollback first needs the signed promotion rollback |
| GET | `/api/semantic-repairs/deployments/current/{space_type}` | The space type's deployed generation, `null` before the first deployment |

M26 turns an approved M25 revision into a whole deployed graph generation, as
one atomic replacement rather than per-batch `governed-ingest` calls. The
signing, separation of duties and rollback procedure are in the
[deployment runbook](../operations/governance/deployment.md#m26-verified-semantic-repair-generation-and-deployment).

### Query (read-write CGQL)
**Edition:** Community and Enterprise

| Method | Path | Description |
|---|---|---|
| POST | `/api/query` | CGQL including mutations (INSERT/UPDATE/REPLACE/REMOVE/UPSERT); requires `COGNIGRAPH_CGQL_MUTATIONS_ENABLED=true` and, with auth, the `documents:write` scope |

#### Statuses of a CGQL query

`POST /api/query` and `POST /api/search/query` answer the same way:

| Status | When |
|---|---|
| 400 | The query does not parse or validate, a bind variable is missing or unexpected, a value the query computed has the wrong type (`FOR x IN 1`, `1 + "a"`, a non-boolean `FILTER`, an `UPSERT` search that is not an object), a `COLLATE` locale is unknown, or a mutation key is not a key of its collection |
| 403 | The query reads protected data, a mutation was sent to the read-only route, or `/api/search/query` got a `language` other than `cgql` |
| 404 | A collection the query names does not exist, or `UPDATE`/`REPLACE` names a document that does not exist |
| 408 | The request timed out while the query ran, which its time budget normally prevents. The query is stopped. What a mutation had written stays, and its last write may have been stored too: read the documents before you send it again. No JSON body |
| 409 | A mutation hit an existing key (`code: "document_conflict"`) or a unique constraint (`code: "unique_violation"`), or it could not be completed while [others changed its documents](cgql.md#documents-that-others-change) |
| 422 | The query was stopped at an [execution budget](cgql.md#execution-budgets). The body has `code: "query_budget_exceeded"`, `budget`, `limit` and `unit`. The request fails the same way if repeated, so there is no `Retry-After`. A mutation stopped at a time `limit` below the configured one [started late](cgql.md#concurrency-and-cancellation) and had begun to write: read the documents before you send it again |
| 429 | Too little of the request's time was left (`code: "capacity_exceeded"`): the query [waited](cgql.md#concurrency-and-cancellation) for an execution slot, or for clients to take earlier answers, or its request was slow to arrive. Nothing was written, so it can be sent again after `Retry-After` |
| 500 | The backend failed while executing a valid query |
| 503 | The backend is unavailable, or a control record the request depends on (its tenant or a user) cannot be read |

```json
{
  "error": "Query budget exceeded: query exceeded its memory budget (1073741824 bytes)",
  "code": "query_budget_exceeded",
  "budget": "memory",
  "limit": 1073741824,
  "unit": "bytes"
}
```

Lua `graph.query()` raises the same errors, and `POST /api/lua/execute`
answers them with the same status and `code` as the CGQL routes, the message
prefixed with `graph.query: `.

### Lua scripts

`POST /api/lua/execute` takes `{"script": "...", "params": ...}` and answers
`{"result": ...}`. `params` is any JSON value, which the script reads as the
global `params`; it is an empty object when it is left out or `null`. A field
with another name is refused with 422, so that a misspelled `params` does not
run the script without its values.

```json
{
  "script": "return graph.query(\"FOR d IN documents FILTER d._key == @key RETURN d\", params)",
  "params": { "key": "42" }
}
```

#### Lua script errors

A failure the script caused answers 4xx, and 500 is kept for a fault of the
engine or the store, so a bad script is not counted or logged as a server
error:

| Cause | Status | `code` |
|---|---|---|
| The script does not parse | 400 | `lua_syntax_error` |
| The script raised an error, indexed `nil`, called a binding without an argument it needs, with one of another type or with one too many, or returned, wrote or bound a value with no JSON form, such as a function, a list with a gap or NaN ([the rules](../architecture/lua.md#tables-and-null)), or returned more than one value | 422 | `lua_script_error` |
| The instruction limit, the time budget, the memory ceiling or the limit on nested library calls stopped the script | 422 | `lua_limit_exceeded` |
| A binding was given an option it does not have, or one with a value it cannot have: an unknown direction, a `max_depth` above 10 (100 with a `target_vertex`), a `limit` above 1,000 | 400 | `validation_error` |
| The store refused a binding's call, such as `graph.similarity` with a vector of another dimension or `graph.update_document` on a document that does not exist | as on the matching HTTP route (400, 404, 409) | as on that route |
| `graph.query()` failed | as on the CGQL routes (400, 403, 404, 409, 422 with `query_budget_exceeded`) | as on those routes |
| `graph.transaction()` gave up, because other clients changed what it reads in each of 1,000 attempts | 409 | `document_conflict` |
| `graph.embed()` without a provider, or with one that fails | 503, 502 | `provider_not_configured`, `provider_unavailable` |
| The script waited for an execution slot, or its request was slow to arrive, until too little of the request's time was left. It has written nothing and can be sent again after `Retry-After` | 429 | `capacity_exceeded` |
| A write without `documents:write` | 403 | `forbidden` |
| A store fault inside a binding, or an engine fault | 500 | `internal_error` |

The body names the place in the script: `line` is the line at which it failed,
and `traceback` the calls that led there, one per line with the innermost
first. Either is left out when there is none; a script that does not parse has
no traceback.

```json
{
  "error": "graph.update_document: Document not found: pages/home",
  "code": "document_not_found",
  "line": 2,
  "traceback": "script:2: in local 'publish'\nscript:5: in main chunk"
}
```

A binding's error reads `<binding>: <error>`, and one that Lua or the script
itself raised `Lua script error: runtime error: script:LINE: ...`. A script that
raises a table, as `error({ message = "...", ... })` does, answers 422
`lua_script_error` with that table as `data` and its `message` in `error`. An
error that is caught and raised again keeps its status and code, while one that
is caught and replaced by the script's own is a `lua_script_error`. A stop at a
limit cannot be caught. [Handling
errors](../examples/lua-scripting.md#handling-errors) shows all of this from
the script's side.

With authentication disabled a request has no user and Lua stays read-only;
a write binding or a writing `graph.query()` answers 403 with
`<binding> is refused: Lua is read-only when authentication is disabled`.
With authentication on, a caller whose role lacks the scope reads
`<binding> requires documents:write`.

```json
{
  "error": "Lua script error: Script exceeded instruction limit",
  "code": "lua_limit_exceeded"
}
```

Parsed CGQL reads may inspect the eight M25-managed ordinary collections and
the three machine-generated ones, but all five mutation forms targeting one are
rejected. Opaque backend-native query
text cannot safely prove read-only behavior, so the guarded raw-query boundary
rejects any reference to a managed collection, including collection bind
values. Direct operator database-file access is outside the HTTP/Lua product
trust boundary.

### Sessions (login needs `COGNIGRAPH_AUTH_ENABLED` and `COGNIGRAPH_JWT_SECRET`)
**Edition:** Community and Enterprise

| Method | Path | Description |
|---|---|---|
| POST | `/api/auth/login` | Exchange username/password (and optionally `tenant`, since usernames are unique per tenant) for a short-lived HS256 JWT; use API tokens for long-lived access. When the password opens accounts of that name in more than one tenant and no `tenant` is sent, 401 with code `tenant_required`. Too many failed sign-ins of one username from one address (`COGNIGRAPH_LOGIN_FAILURE_LIMIT`, 5 in 15 minutes by default) answer 429 with `Retry-After` before any password check |
| POST | `/api/auth/password` | Change the caller's own password (`current_password`, `new_password` of at least 8 characters); ends the caller's sessions, keeps API tokens |
| GET | `/api/auth/session` | The verified caller, granted scopes and server edition; any valid identity, no data or tenant-admin scope needed; `Cache-Control: no-store`. With authentication disabled `user` is `null` and `scopes` empty |
| DELETE | `/api/auth/sessions` | End every session issued to the caller so far; API tokens are not affected |

### Users & Auth (admin scope; active when `COGNIGRAPH_AUTH_ENABLED=true`)
**Edition:** Community and Enterprise

| Method | Path | Description |
|---|---|---|
| POST | `/api/users` | Create a same-tenant user (`admin`, `editor`, `viewer`, `script-runner`, `policy-author`, `policy-approver`, `promoter`, or `artifact-attestor`); tenant Admin cannot create `host-admin`. The username must not be blank or contain control characters, and the password needs at least 8 characters |
| GET | `/api/users` | List same-tenant users; host-level identities remain hidden |
| DELETE | `/api/users/{key}` | Delete a same-tenant user (revokes their tokens); the tenant's last Admin is refused with 409 |
| POST | `/api/users/{key}/password` | Reset a same-tenant user's password (`password`, at least 8 characters); ends the user's sessions, keeps API tokens |
| DELETE | `/api/users/{key}/sessions` | End every session issued to a same-tenant user so far |
| POST | `/api/users/{key}/tokens` | Create API token (plaintext returned once); `expires_in_secs` is at most 3,153,600,000 (100 years), 0 never expires |
| GET | `/api/users/{key}/tokens` | List tokens (names only, never hashes) |
| DELETE | `/api/users/{key}/tokens/{token_key}` | Revoke token |
| POST | `/api/users/{key}/tokens/{token_key}/rotate` | Rotate token in place and invalidate the old secret |

### Tenants (host-admin `TenantAdmin` scope; operational in multi-tenant mode)
**Edition:** Enterprise

| Method | Path | Description |
|---|---|---|
| GET | `/api/tenants` | List tenant records and store-open state |
| POST | `/api/tenants` | Create a tenant record. A name whose store files are already in `COGNIGRAPH_DATA_DIR` is refused (409) unless `adopt_existing_store` is `true`; adopting with no `{name}.redb` is refused (400), and so is one of an earlier format until it is [moved](../operations/recovery.md#upgrading-to-2190-the-store-is-rewritten) (503) |
| POST | `/api/tenants/{name}/admin` | Provision the tenant's first Admin (host-admin only); refused once the tenant has an Admin; the password needs at least 8 characters |
| POST | `/api/tenants/{name}` | Suspend or activate a tenant. A suspension fences the tenant at once and returns once its running job step has checkpointed, or after `COGNIGRAPH_TENANT_DRAIN_TIMEOUT_SECS`; an activation while a step from before the suspension is still finishing is refused (409) |
| DELETE | `/api/tenants/{name}` | Suspend the tenant and record the deletion, evict the store, quarantine its files (database last), then delete its credentials and record. If the running job step exceeds `COGNIGRAPH_TENANT_DRAIN_TIMEOUT_SECS`, the request returns 409. The outer request deadline can return 408 first, even with a persisted deletion intent. After either response, check the original incarnation and `deleting_since` with GET before retrying. A pending deletion can finish on retry or at startup. A concurrent delete that already removed the record leaves the delayed request with `deleted: false`. A changed tenant identity or deletion marker returns 409 without touching the replacement. Check the current tenant before retrying. The default tenant cannot be deleted |

### Batch (documents:write scope)
**Edition:** Community and Enterprise

| Method | Path | Description |
|---|---|---|
| POST | `/api/batch` | Atomic multi-op writes using Native all-or-nothing batches: `insert`, `update`, `replace`, `delete` and `upsert` (merge by `_key` if present, else insert). An `update` merges a JSON object; any other `merge` value answers 400 and the whole batch writes nothing. At most 10,000 operations; a larger batch answers 400 and writes nothing. A field that the operation does not have, such as `key` beside the `doc` of an insert, answers 422 and writes nothing; the key of an inserted document is its `_key` |

### Cache
**Edition:** Community and Enterprise

Both routes need the Admin scope.

| Method | Path | Description |
|---|---|---|
| GET | `/api/cache/stats` | Cache statistics (hits, misses, breakdown) |
| POST | `/api/cache/clear` | Clear all cache entries |

### Other
**Edition:** Community and Enterprise

| Method | Path | Description |
|---|---|---|
| GET | `/health` | Service health check: version, edition and the status `ok`, or `upgrading` while a new version moves its stores to a new format; every other path answers 503 then |
| GET | `/health/database` | Database readiness check via backend-agnostic `ping()`; HTTP 200 when connected, HTTP 503 when disconnected, with the cause in the server log only. In multi-tenant mode it checks the control store (without authentication, the data directory) and opens no tenant store |
| GET | `/metrics` | Prometheus text exposition (requests, status classes, latency, uptime, walks and reuses of vector filters) for the whole process; with authentication enabled it needs a credential with the Admin scope, or in multi-tenant mode the host administrator's |
| GET | `/openapi.yaml` | Current OpenAPI specification |
| POST | `/api/lua/execute` | Execute Lua script |
| GET | `/api/admin/export` | Export a hot JSON snapshot, streamed. With a redb store it is read from one read transaction, so writers do not wait; an error after the first byte ends the body early, so check that the snapshot is complete (`cognigraph export` does). Host-level rows are left out: host-admin users, their tokens, tenant records and tenant work markers. Other users and their tokens are kept with their hashes. An index definition over the read-only `_vector` field, which only a store written before v2.9.45 can hold, is left out too: it holds nothing and no release accepts it |
| GET | `/api/admin/logs` | Recent non-2xx responses (ring buffer): method, path, status, latency, message, tenant. Scoped to the caller's tenant: a rejected request belongs to the tenant of the caller who made it. Requests with no identifiable caller are listed too; on a multi-tenant server their path is reduced to the route (`/api/documents/…`) |
| POST | `/api/admin/import` | Import an additive JSON snapshot of at most 1 GiB per request (413 above it; `cognigraph import` sends a larger snapshot in parts). Each request is checked whole and stored in one commit: a collection entry that is not an object or gives `type` other than `"document"` or `"edge"`, `indexes` that is not an array or `documents` that is not an object keyed by `_key` (each may be left out, never null), a document that is not an object or states another identity, an edge without `_from`/`_to`, a collection of the other type, a conflicting index definition or a taken unique value refuses the request with nothing written. An index definition over `_vector`, which exports taken before v2.9.96 can carry, is skipped with a warning. Enterprise verifies signed promotion and governance records first and refuses unsigned M18 promotion evidence or decisions that the store does not already hold (403) unless `COGNIGRAPH_ALLOW_LEGACY_PROMOTION_IMPORT=true`. A job, promotion, governance or Semantic Repair document that does not parse refuses the request (400, naming its collection and key and what is wrong with its shape, without its values); a record already in the store that does not parse answers 503 instead. A snapshot that holds a host-level row (a host-admin user or its token, a tenant record or work marker), a user row with an existing host-admin's key, or a default-tenant user named `host-admin` is refused (400, naming the row) before anything else |

`/api/lua/execute` needs the `lua:execute` scope; the `/api/admin/*` routes need the Admin scope.

---
