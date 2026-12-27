# Migrating from ArangoDB: AQL to CGQL

CGQL is designed to be familiar to AQL users: the same `FOR … FILTER … SORT …
LIMIT … RETURN` shape, the same `_key`/`_id`/`_from`/`_to` document
conventions, the same `@bind` variables, the same traversal syntax, and the
same names for most built-in functions. It is not AQL. This page lists, clause
by clause, what carries over unchanged, what needs a rewrite, and what has no
equivalent. Every "supported" row is backed by the [CGQL specification](cgql.md)
or the [query corpus](../../crates/cognigraph-query/tests/corpus/); every gap
names the workaround.

Scope: external ArangoDB 3.11/3.12 AQL compared with CogniGraph CGQL.
CogniGraph uses Native storage in both editions. This guide covers query/API
migration; it does not route queries to an external database. Bring the data with the offline
[dump importer](arangodump-import.md): `cognigraph import --from-arangodump
DUMP_DIR --output STORE` turns an ArangoDB 3.11 or 3.12 `arangodump`
directory into a new Native store.

## Ten things to know before you start

1. **Strings are double-quoted only.** `'single'` quotes are a parse error.
   Backticks quote collection and field names as in AQL, but not variables;
   the `´` quotes AQL also accepts are not supported.
2. **No `LIKE`, no `=~`, no `%`.** Use `CONTAINS`, `STARTS_WITH`, `REGEX_TEST`;
   there is no modulo operator.
3. **`LIMIT` takes literal integers or bind variables**, not expressions:
   `LIMIT @offset, @count` works (since v2.7.25); `LIMIT @n + 1` does not.
4. **No `@@collection` bind variables.** Collection names are written in the
   query text, between backticks if they are not identifiers.
5. **Bracket access reads one part.** `d["attr"]`, `d[@key]`, `arr[0]` and
   `arr[-1]` work; a range (`arr[1..3]`) does not. Use `SLICE`.
6. **Of the array operators only `[*]`.** `arr[*]` and `arr[*].attr` work;
   `arr[* FILTER …]`, `[**]`, `ALL IN`, `ANY IN` and `NONE IN` do not: rewrite
   them as a subquery, `FLATTEN` or `FOR` over the array.
7. **One `LIMIT`, one `SORT`, and `FILTER` may not follow them.** AQL lets you
   filter after a limit; CGQL rejects it. Use a subquery.
8. **Results come back whole.** There is no cursor API with `batchSize`; a
   query returns its full result set. Bound it with `LIMIT` and the
   server-side row/time budgets.
9. **No named graphs and no `PRUNE`.** Traversals name their edge collections and
   a depth range, and take `uniqueVertices` and `minConfidence` as `OPTIONS`; with a
   target `prefer` takes the place of `uniqueVertices`.
10. **Mutations are gated.** `POST /api/query` must have
    `COGNIGRAPH_CGQL_MUTATIONS_ENABLED=true` and, with auth, the
    `documents:write` scope. Read-only `POST /api/search/query` never mutates.

## Endpoints and request shape

| ArangoDB | CogniGraph | Notes |
|---|---|---|
| `POST /_api/cursor` `{query, bindVars}` | `POST /api/query` `{query, bind_vars}` (read-write) or `POST /api/search/query` (read-only) | `bind_vars`, not `bindVars`. No `batchSize`, `count`, `ttl` or cursor follow-up calls. |
| `PUT /_api/cursor/{id}` | none | Whole result returned; see item 8 above. |
| `POST /_api/explain` | prefix the query with `EXPLAIN` / `EXPLAIN ANALYZE` | Static plan without bind values; `ANALYZE` executes reads. |
| `POST /_api/index` (`ensureIndex`, `type: persistent, unique: true`) | `POST /api/collections/{name}/indexes` `{fields, unique, sparse, name}` | Unique `persistent`/`hash` constraints on document collections, enforced on documents, batch, CGQL `INSERT`/`UPDATE`/`REPLACE`/`UPSERT` and import (since v2.7.26). `sparse` supported; dotted field paths supported. No TTL, geo, fulltext, inverted or vector index types; a single-field unique constraint also answers `==` filters on its field without a scan (as `_key` does), and a non-unique declaration answers `==` filters on all of its fields; both answer ranges, a `SORT` with a `LIMIT`, and `MIN`, `MAX` and `COUNT` ([rules](cgql.md#pushdown-collection-scans)); compound unique constraints are enforced but not used for reads. Violations are 409 with `code: "unique_violation"`. |
| `/_api/document/{coll}` CRUD | `/api/documents`, `/api/documents/{coll}/{key}` | `PATCH` merges, `PUT` replaces. An object inside a field is replaced whole by a `PATCH`; Arango merges it too, unless `mergeObjects=false`. |
| `/_api/collection` | `GET/POST /api/collections`, `DELETE /api/collections/{name}` | Types are `document` / `edge`. |
| `/_api/gharial` (named graphs) | `/api/graph/relationships`, `/api/graph/traverse` | Edge collections, not named graphs. |
| `/_api/transaction` | `POST /api/batch` | Atomic multi-op write batch on Native. For a transaction that also reads, run a Lua script with [`graph.transaction`](../examples/lua-scripting.md#read-decide-and-write-graphtransaction). |
| ArangoSearch views, `SEARCH` clause | `FOR d IN TEXT_SEARCH(coll, @q, ["field"])` (BM25), `/api/search/hybrid` (BM25 + vector, RRF) | No view to define; the index is built from the fields the query names. Fusing text and vector scores is an HTTP endpoint. |
| `/_api/database` | tenants (Enterprise) or one server per database | The Community build runs one tenant. |
| `arangodump` / `arangorestore` | `cognigraph import --from-arangodump DIR --output STORE` imports a 3.11/3.12 JSON dump offline into a new store ([contract](arangodump-import.md)); unique indexes become constraints, other metadata is reported | Current `cognigraph export/import` and `/api/admin/export/import` use CogniGraph JSON snapshots, not Arango dumps. See [recovery](../operations/recovery.md). |
| `arangojs` | The [TypeScript client](../../clients/typescript/README.md) (`@cognigraph/client`, Bun and Node): `query`, `mutate`, documents, `batch`, unique constraints, typed errors | Bind variables and result arrays map directly; `LIMIT @offset, @count` binds too. |

## Query structure

| AQL | CGQL | Status |
|---|---|---|
| `FOR d IN coll` | same | Supported |
| `FOR d IN coll FILTER … SORT … LIMIT … RETURN …` | same order; `FILTER`/`LET` may interleave before and after a `COLLECT`, not after `SORT`/`LIMIT` | Supported |
| Multiple `FOR` (joins, nested loops) | same; no `JOIN` keyword in either | Supported (v2) |
| `FOR x IN d.tags` (array un-nesting) | same | Supported |
| `FOR x IN [1,2,3]`, `FOR x IN someVar` | same | Supported |
| `FOR i IN 1..10` (numeric range) | not supported; `..` is traversal-only | Use an array literal or a stored list |
| `LET x = expr` | same; positional — a `FILTER` cannot reference a later `LET` | Supported |
| `LET rows = (FOR … RETURN …)` (subquery) | same; subquery always yields an array, nesting ≤ 4 | Supported |
| Subquery in `FILTER`/`RETURN`/`SORT` expression | same, lifted into a `LET` automatically | Supported except in `COLLECT … INTO x = expr` and mutation operands |
| `RETURN 1` with no `FOR` | same | Supported |
| `RETURN DISTINCT expr` | same | Supported |
| `SORT a ASC, b DESC` | same | Supported |
| `SORT … ` locale-aware | `SORT d.name COLLATE "de"` | CogniGraph-only addition |
| `SORT RAND()` | none | Not supported |
| `LIMIT n`, `LIMIT offset, n` | same; `LIMIT 0` rejected | Supported |
| `LIMIT @n`, `LIMIT @offset, @n` | same; bound values must be non-negative integer JSON numbers, checked before execution | Supported (v2.7.25) |
| `FILTER` after `SORT`/`LIMIT` | rejected | Wrap the sorted/limited part in a subquery, filter outside |
| `COLLECT k = expr` | same | Supported |
| `COLLECT … FILTER … LET …` | same, over the names the `COLLECT` makes | Supported |
| `FOR` or a second `COLLECT` after `COLLECT` | rejected | Put the grouping in a subquery: `FOR g IN (FOR … COLLECT … RETURN { … })` |
| `COLLECT … AGGREGATE s = SUM(x), m = MAX(x)` | same; `SUM`, `AVG`, `MIN`, `MAX`, `COUNT`, `COUNT_DISTINCT`, `UNIQUE` | `COUNT` counts a `null` and `COUNT_DISTINCT` takes it for one value, as in AQL. For `LENGTH` write `COUNT`, for `COUNT()` give an argument or use `WITH COUNT INTO`; for `SORTED_UNIQUE`, `VARIANCE` and `STDDEV` collect `INTO g = x` and compute after the `COLLECT`. With no grouping key and no rows, `SUM` is 0 where AQL gives null |
| `COLLECT … WITH COUNT INTO n` | same, with or without a grouping key | Supported; without a key it returns one row, 0 when nothing matches |
| `COLLECT … INTO groups` | same; bare `INTO` captures all in-scope variables, `INTO g = expr` a projection | Supported |
| `COLLECT … INTO g KEEP a, b` | not supported | Use `INTO g = { a, b }` |
| `COLLECT … OPTIONS { method: … }` | not supported | Ignore; one grouping method |
| `WINDOW` | none | Not supported |
| `SEARCH` (ArangoSearch) | `FOR d IN TEXT_SEARCH(coll, @q, ["field"])` | BM25 over whole words, any of which matches; it must be the outermost first `FOR`. No analyzers, phrases or prefixes |
| `WITH coll1, coll2` (cluster locking hint) | not needed | Drop |
| `// comment` | same | Supported |
| `/* block */` | not supported | Use line comments |

## Expressions and operators

| AQL | CGQL | Status |
|---|---|---|
| `==` `!=` `<` `<=` `>` `>=` | same; non-associative (`a == b == c` is a parse error) | Supported |
| `IN` | same | Supported |
| `NOT IN` | same | Supported |
| `AND` `OR` `NOT`, `&&` `\|\|` `!` | word forms only | Rewrite symbols to words |
| `+ - * /` | same | Supported |
| `%` | none | Not supported; compute client-side or store the remainder |
| `? :` ternary | same | Supported |
| `??` (null coalescing) | `COALESCE(a, b)` / `NOT_NULL(a, b)` | Rewrite |
| `LIKE "a%"` | `STARTS_WITH(s, "a")`, `CONTAINS(s, "x")`, or `REGEX_TEST(s, "^a")` | Rewrite |
| `=~` `!~` | `REGEX_TEST(s, pattern)` / `NOT REGEX_TEST(…)` | Rewrite |
| `ALL ==`, `ANY ==`, `NONE ==`, `ALL IN`, `ANY IN`, `NONE IN` | none | `LENGTH((FOR x IN arr FILTER x == v RETURN 1)) > 0` |
| `arr[*]`, `arr[*].attr`, `arr[*].items[*].name` | same; [what follows is read of each element](cgql.md), and what is not an array gives `[]` | Supported |
| `arr[* FILTER … LIMIT … RETURN …]` | `(FOR x IN arr FILTER … LIMIT … RETURN …)` | Rewrite |
| `arr[**]`, `arr[**].attr` | `FLATTEN(arr)`, `FLATTEN(arr)[*].attr` | Rewrite |
| `arr[0]`, `arr[-1]` | same | Supported |
| `arr[1..3]` | `SLICE(arr, 1, 3)` | Rewrite |
| `doc["attr"]`, `doc[@key]` | same | Supported |
| `arr["0"]`, `doc[0]` | `null` | Differs: AQL converts the index |
| `` doc.`attr with spaces` `` | same; a backtick in a name is doubled | Supported |
| `{ "quoted key": 1 }` | same | Supported |
| `{ [expr]: 1 }` computed key | none | Not supported |
| `{ x }` shorthand | same | Supported |
| `'string'` | `"string"` | Rewrite |
| `1e6`, `0x1F`, `.5` | not supported; digits with optional fraction only | Rewrite |
| `1..5` range value | none outside traversal depth | Not supported |
| `NOT a == b`, `! a == b` | `NOT a == b` is `NOT (a == b)` | Differs: AQL negates `a` first |
| Null semantics: missing attribute → `null`, `null` is falsy | same | Supported |
| Arithmetic on `null` or a missing attribute | `null`; write `COALESCE(x, 0)` for AQL's result | Differs: AQL reads `null` as 0 |
| Arithmetic on a string, array or object | fails the query; convert with `TO_NUMBER` | Differs: AQL converts the operand |
| Type-mixed comparison (`1 < "a"`) | `false` for ordering ops; `==`/`!=` by type | Differs from AQL's total type order |
| Numeric equality `2 == 2.0` | true | Same |
| Unicode: `é` composed vs decomposed | compare unequal; use `NORMALIZE_NFC` | Differs: AQL normalizes some inputs |

## Traversals

| AQL | CGQL | Status |
|---|---|---|
| `FOR v, e, p IN 1..3 OUTBOUND @start edges` | same; `v` alone or `v, e` also legal | Supported |
| `INBOUND`, `ANY` | same | Supported |
| `0..n` (include start vertex) | same; `e` is `null`, path has zero edges | Supported |
| Start as bind variable or string literal | same | Supported |
| Start from the enclosing row (`OUTBOUND p._id`) | same; correlated, traversed once per distinct start | Supported (v2); see the cost note in the spec |
| Start from `DOCUMENT(…)` | not supported in the start position | Bind or `LET` it first |
| Several edge collections: `OUTBOUND s edges1, edges2` | same | Supported; AQL counts a collection listed twice once, CGQL refuses it |
| A direction for one of them: `OUTBOUND s edges1, INBOUND edges2` | same | Supported |
| `OUTBOUND s GRAPH "name"` (named graph) | none | List the graph's edge collections |
| `PRUNE e.confidence < x` with the `FILTER` that goes with it | `OPTIONS { minConfidence: x }` | Supported; a missing or non-numeric confidence counts as 1 |
| Any other `PRUNE cond` | none | `FILTER` on `p`, or lower the depth |
| `OPTIONS { order: "bfs", uniqueVertices: "global" }` | `OPTIONS { uniqueVertices: "global" }` | Supported; leave `order` and `bfs` out, a traversal is always breadth first. Of equally short paths CGQL keeps the one with the highest score, AQL any one |
| `uniqueVertices: "path"` | same; it is the default | Differs: AQL's default is `"none"`, which returns to a vertex it has passed. CGQL does not, because going round a cycle reaches nothing new and only adds rows; see [paths and cycles](cgql.md#paths-and-cycles) for a query that finds cycles |
| `OPTIONS { edgeCollections: ["edges2"] }` | none | Refused; list only the collections to follow |
| Any other option (`uniqueEdges`, `vertexCollections`, `parallelism`, …) | none | Refused by name; AQL ignores one it does not know |
| `FOR v, e IN OUTBOUND SHORTEST_PATH @a TO @b edges` | `FOR v, e, p IN 0..100 OUTBOUND @a TO @b edges` | Rewrite: AQL gives a row for each vertex, CGQL [one row with the whole path](cgql.md#shortest-path-between-two-documents) in `p.vertices` and `p.edges`. A path of more than 100 edges is not found |
| `SHORTEST_PATH … OPTIONS { weightAttribute: "w" }` | `OPTIONS { prefer: "score" }` | Differs: AQL adds up a weight, CGQL multiplies the `confidence` of the edges. No other field can be the weight |
| `K_SHORTEST_PATHS`, `K_PATHS`, `ALL_SHORTEST_PATHS` | none | One path for each pair. A bounded traversal with `FILTER v._id == @b` lists every path to it |
| `p.vertices`, `p.edges` | path object with vertices and edges | Supported |
| Edge attributes `e.confidence` | same; Native traversals also carry a path score | Supported |

## Functions

Same name, same meaning (differences noted):

`LENGTH`, `UPPER`, `LOWER`, `TRIM`, `CONTAINS`, `STARTS_WITH`, `SUBSTRING`
(character-based), `CONCAT`, `SPLIT`, `ABS`, `FLOOR`, `CEIL`, `ROUND`
(half-away-from-zero), `MIN`, `MAX`, `SUM`, `AVG` (AQL also spells it
`AVERAGE`), `FIRST`, `LAST`, `UNIQUE`, `SORTED`, `SORTED_UNIQUE`, `SLICE`,
`FLATTEN`, `INTERSECTION`, `MINUS`, `TO_NUMBER` (non-numeric → `null`, not
`0`), `TO_STRING`, `TO_BOOL`, `REGEX_TEST`, `REGEX_REPLACE`, `NOT_NULL`,
`IS_SAME_COLLECTION`, `PARSE_IDENTIFIER`, `DOCUMENT`, `HAS`, `MERGE`, `UNSET`,
`KEEP` (a name that is not a string → `null`; AQL ignores a null and reads a
number as text), `COSINE_SIMILARITY`,
`TYPENAME`, `DATE_YEAR`, `DATE_MONTH`, `DATE_DAY`, `DATE_HOUR`, `DATE_MINUTE`,
`DATE_SECOND`, `DATE_TIMESTAMP`, `DATE_DIFF`, `DATE_ADD`.

Function names are case-insensitive. Unknown functions and wrong arity fail
validation; wrong argument *types* yield `null` at run time rather than an
error, which matches AQL's lenient behaviour in most cases.

Rewrites:

| AQL | CGQL |
|---|---|
| `COUNT(x)` | `LENGTH(x)` |
| `COUNT_DISTINCT(x)`, `COUNT_UNIQUE(x)` | `LENGTH(UNIQUE(x))`; in `AGGREGATE`, `COUNT_DISTINCT(x)` |
| `LENGTH(collectionName)` (document count) | `LENGTH((FOR d IN coll RETURN 1))` or `COLLECT WITH COUNT INTO n` |
| `AVERAGE(x)` | `AVG(x)` |
| `CONCAT_SEPARATOR(sep, a, b)` | `CONCAT(a, sep, b)` |
| `LIKE(s, pattern)` | `REGEX_TEST` / `CONTAINS` / `STARTS_WITH` |
| `SUBSTRING_BYTES(s, offset, length, left, right)` | `BYTE_SPAN(s, offset, offset + length, left, right)`: it takes the end, not a length, and gives `null` where AQL counts a negative offset from the end or cuts at the end of the text |
| `POSITION(arr, v)` | `v IN arr` (boolean only; no index) |
| `APPEND(a, b)`, `PUSH`, `UNSHIFT`, `POP`, `SHIFT`, `REMOVE_VALUE`, `REMOVE_NTH`, `UNION`, `UNION_DISTINCT`, `OUTERSECTION` | none — build the array with a subquery: `(FOR x IN a RETURN x)`; `UNION` of two sources is two `FOR`s or a `LET` per side and `FLATTEN([a, b])` |
| `MERGE_RECURSIVE(a, b)` | `MERGE(a, { inner: MERGE(a.inner, b.inner) })`, level by level |
| `UNSET_RECURSIVE`, `KEEP_RECURSIVE`, `ATTRIBUTES`, `VALUES`, `ZIP`, `MATCHES` | none — project the object explicitly |
| `DATE_NOW()` (ms) | `DATE_TIMESTAMP(NOW())` |
| `DATE_ISO8601(x)` | `NOW()` is already RFC 3339; there is no formatter for arbitrary inputs |
| `DATE_FORMAT`, `DATE_TRUNC`, `DATE_ROUND`, `DATE_DAYOFWEEK`, `DATE_ISOWEEK`, `DATE_DAYS_IN_MONTH` | none |
| `DATE_DIFF(a, b, "d")` | `DATE_DIFF(a, b, "days")` — units are `days`, `hours`, `minutes`, `seconds` only; no `y`, `m`, `w`, `f` |
| `DATE_ADD(d, 1, "month")` | none — calendar units are absent by design; `days`/`hours`/`minutes`/`seconds` only |
| `RAND()`, `RANGE(a, b)`, `SHUFFLE` | none |
| `SQRT`, `POW`, `EXP`, `LOG`, `SIN`, … , `MEDIAN`, `PERCENTILE`, `VARIANCE`, `STDDEV` | none — aggregate client-side or in Lua |
| `SUBSTITUTE`, `REVERSE`, `LEFT`, `RIGHT`, `LTRIM`, `RTRIM`, `FIND_FIRST`, `CHAR_LENGTH`, `MD5`, `SHA1`, `UUID`, `TO_BASE64`, `JSON_PARSE`, `JSON_STRINGIFY` | none — `REGEX_REPLACE` covers substitution and trimming |
| `IS_NULL`, `IS_NUMBER`, `IS_STRING`, `IS_ARRAY`, `IS_OBJECT`, `IS_BOOL` | `x == null`, `TYPENAME(x) == "number"`, etc. |
| `NOOPT`, `V8`, `SLEEP`, `ASSERT`, `WARN`, `FAIL` | none |
| Geo functions (`GEO_DISTANCE`, `GEO_CONTAINS`, …) | none — store and filter bounding boxes explicitly |
| Fulltext functions (`FULLTEXT`, `TOKENS`, `NGRAM_*`, `BM25`, `TFIDF`) | none as functions; [`TEXT_SEARCH`](cgql.md#text-search-source) is a source with the BM25 score in `d._score` |
| User-defined functions (`aqlfunctions`) | none — Lua scripts via `POST /api/lua/execute` with `graph.query()` |

## Mutations

| AQL | CGQL | Status |
|---|---|---|
| `INSERT {…} INTO coll RETURN NEW` | same | Supported |
| `UPDATE key WITH {…} IN coll RETURN { OLD, NEW }` | same; key is a `_key` or full `_id`, may be an expression such as `d._key` | Supported; an object inside a field is replaced whole, which AQL does only with `mergeObjects: false` |
| `UPDATE doc IN coll` (key inside the doc) | `UPDATE d._key WITH d IN coll` | Rewrite |
| `REPLACE key WITH {…} IN coll` | same | Supported |
| `REMOVE key IN coll RETURN OLD` | same | Supported |
| `UPSERT {search} INSERT {…} UPDATE {…} IN coll` | same; `_key` in the search object short-circuits, all search fields must match | Supported |
| `UPSERT … REPLACE {…}` | none | Use `UPDATE` branch, or `REMOVE` + `INSERT` in a batch |
| `FOR d IN coll FILTER … REMOVE d._key IN coll` (bulk) | same; one `FOR`, one mutation per query | Supported; atomicity is per document |
| Bulk mutation driven by two `FOR`s | not supported | Compute the set in a `LET` subquery first |
| `OPTIONS { ignoreErrors, waitForSync, overwrite, keepNull, mergeObjects, exclusive }` | none | `UPDATE` merges the fields of the document and replaces what is inside them (like `mergeObjects: false`); instead of `keepNull: false`, `REPLACE d._key WITH UNSET(d, "old") IN coll` removes a field; nothing else is configurable |
| `DOCUMENT()` inside a mutation query | rejected | Read first, pass the value as a bind variable |
| Traversal from a row variable inside a mutation | rejected | Same workaround |
| Several mutations in one query, `LET x = (INSERT …)` | none; one mutation per query, none inside subqueries | `POST /api/batch` for an atomic group |
| Stream transactions | none | `POST /api/batch` for writes alone; a Lua script with [`graph.transaction`](../examples/lua-scripting.md#read-decide-and-write-graphtransaction) to read, decide and write as one step |
| `_rev` / `If-Match` optimistic locking | none | Not needed within a statement: a row whose document another client changed is [computed again](cgql.md#documents-that-others-change), where AQL fails with a write-write conflict. Between two requests, test a field of your own in the `FILTER` |

## Search and vectors

| AQL / ArangoSearch | CogniGraph | Status |
|---|---|---|
| `FOR d IN view SEARCH ANALYZER(d.text IN TOKENS(@q, "text_en"), "text_en") SORT BM25(d) DESC` | `FOR d IN TEXT_SEARCH(coll, @q, ["text"]) LIMIT 10 RETURN { d, score: d._score }` | Best hits first, no `SORT` needed. Also `POST /api/search/text` |
| Hybrid ranking | `POST /api/search/hybrid` (BM25 + vector, reciprocal rank fusion) | Endpoint |
| `APPROX_NEAR_COSINE(d.embedding, @v, 10)` (3.12 vector index) | `FOR d IN VECTOR_SEARCH(coll, @embedding) LIMIT 10 RETURN { d, score: d._score }` | Supported; `VECTOR_SEARCH` must be the outermost first `FOR` |
| `FILTER d.lang == "de" SORT APPROX_NEAR_COSINE(d.embedding, @v) DESC LIMIT 5` | `FOR d IN VECTOR_SEARCH(coll, @v) OPTIONS { filter: d.lang == "de" } LIMIT 5` | Supported for comparisons of fields with constants joined by `AND`. A `FILTER` after the search works on its K best hits only; `OPTIONS { k: 500 }` sets K |
| `COSINE_SIMILARITY(a, b)` | same | Supported |
| Embedding at write time | `POST /api/documents/embed` | Server-side embedding with configured provider |
| Semantic search from text | `POST /api/search/semantic` | Embed → vector search → fetch |

## Worked rewrite

A typical lookup service on ArangoDB — a code table, a producer join, a grouped
count — and the same three queries in CGQL.

AQL:

```aql
FOR p IN plu
  FILTER p.code == @code
  RETURN p

FOR p IN plu
  FILTER LIKE(p.name, CONCAT("%", @q, "%"), true)
  FOR v IN 1..1 OUTBOUND p._id grown_by
    RETURN { code: p.code, name: p.name, grower: v.name }

FOR p IN plu
  COLLECT cat = p.category WITH COUNT INTO n
  SORT n DESC
  LIMIT @top
  RETURN { cat, n }
```

CGQL:

```cgql
FOR p IN plu
  FILTER p.code == @code
  RETURN p

FOR p IN plu
  FILTER CONTAINS(LOWER(p.name), LOWER(@q))
  FOR v IN 1..1 OUTBOUND p._id grown_by
    RETURN { code: p.code, name: p.name, grower: v.name }

FOR p IN plu
  COLLECT cat = p.category WITH COUNT INTO n
  SORT n DESC
  LIMIT @top
  RETURN { cat, n }
```

One edit: `LIKE` with a case-insensitive flag and `%` wildcards became
`CONTAINS(LOWER(…), LOWER(@q))`. Everything else, `LIMIT @top` included, is
byte-identical. The join
variant `FOR e IN grown_by FILTER e._from == p._id` is also valid and is
measured faster than the correlated traversal at collection scale (see the
[benchmarks](../research/benchmarks/native-backend.md)).

## What has no equivalent and no workaround

- Cursor streaming and `batchSize`
- `@@collection` bind variables
- Named graphs, `PRUNE` on anything but confidence
- `WINDOW`, geo functions, ArangoSearch analyzers inside a query
- Multi-statement and stream transactions (a Lua script has
  [`graph.transaction`](../examples/lua-scripting.md#read-decide-and-write-graphtransaction))
- `_rev`-based optimistic concurrency between requests
- User-defined AQL functions (Lua fills this role with a different model)
- Foxx microservices

If a query on this list is load-bearing for your application, it is a
reason to keep that path on ArangoDB or to redesign it around CogniGraph's
batch and Lua surfaces, not to expect a CGQL release to close it soon.
