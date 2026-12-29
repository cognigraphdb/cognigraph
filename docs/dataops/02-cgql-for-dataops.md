# 02 — CGQL for DataOps

CGQL is the audit tool for everything the other guides build. The full
language spec is [CGQL reference](../reference/cgql.md); this page is the working
subset a data operator reaches for, with runnable examples. All queries
go through:

```sh
curl -s -X POST $COGNIGRAPH_URL/api/search/query -H "content-type: application/json" \
  -d '{"query": "...", "bind_vars": {"name": "value"}}'
# or:
cognigraph query --bind year=2026 'FOR d IN docs FILTER d.year == @year RETURN d.title'
```

`/api/search/query` is read-only. Mutations (`INSERT`/`UPDATE`/`REPLACE`/
`REMOVE`) require the separately mounted `POST /api/query` route
(`COGNIGRAPH_CGQL_MUTATIONS_ENABLED=true`) and write scope.

## Scan, filter, project

```cgql
FOR d IN docs
  FILTER d.status == "final" AND d.year >= 2025
  SORT d.year DESC, d.title
  LIMIT 20
  RETURN { title: d.title, year: d.year }
```

Numbers compare by value (`d.year == 2026` matches `2026.0`), missing
paths read as `null`, and mixed types never order — the engine is strict
so audits don't lie.

Membership beats OR-chains, and pushes down to the storage scan:

```cgql
FOR d IN docs
  FILTER d.status IN ["draft", "review"]
  RETURN d._key
```

## Counting and grouping (COLLECT)

Per-group counts:

```cgql
FOR d IN docs
  COLLECT status = d.status WITH COUNT INTO n
  RETURN { status: status, n: n }
```

A total, without a key. It is one row, 0 when nothing matches:

```cgql
FOR d IN docs
  FILTER d.status == "failed"
  COLLECT WITH COUNT INTO n
  RETURN n
```

Aggregates:

```cgql
FOR c IN chunks_raw
  COLLECT doc = c.doc_key
  AGGREGATE chars = SUM(LENGTH(c.text)), longest = MAX(LENGTH(c.text))
  RETURN { doc: doc, chars: chars, longest: longest }
```

Group members, when you need the rows themselves:

```cgql
FOR d IN docs
  COLLECT year = d.year INTO titles = d.title
  RETURN { year: year, titles: titles }
```

How many different values, and only the groups that matter. `FILTER` and `LET`
after `COLLECT` work on the groups:

```cgql
FOR c IN chunks_raw
  COLLECT doc = c.doc_key
  AGGREGATE langs = COUNT_DISTINCT(c.lang), chars = SUM(LENGTH(c.text))
  WITH COUNT INTO chunks
  FILTER chunks > 20
  LET mean = chars / chunks
  SORT mean DESC
  RETURN { doc, chunks, langs, mean }
```

After `COLLECT`, only the names it makes are in scope — the row
variable `c` is gone by design.

Deduplication:

```cgql
FOR c IN chunks_raw
  RETURN DISTINCT c.doc_key
```

## LET, joins, subqueries

Per-row bindings:

```cgql
FOR d IN docs
  LET age = 2026 - d.year
  FILTER age <= 1
  RETURN { title: d.title, age: age }
```

Joins are nested FOR + FILTER (no special syntax):

```cgql
FOR d IN docs
  FOR c IN chunks_raw
    FILTER c.doc_key == d._key AND d.status == "final"
    RETURN { doc: d.title, chunk: c._key }
```

Subqueries in LET — correlated ones run per row:

```cgql
FOR d IN docs
  LET chunk_count = (
    FOR c IN chunks_raw FILTER c.doc_key == d._key RETURN 1
  )
  RETURN { title: d.title, chunks: LENGTH(chunk_count) }
```

Un-nesting arrays:

```cgql
FOR d IN docs
  FOR tag IN d.tags
    RETURN DISTINCT tag
```

## Graph sources

Traversal as a query source:

```cgql
FOR v, e, p IN 1..3 OUTBOUND @start document_relations
  FILTER e.confidence >= 0.8
  RETURN { vertex: v._id, relation: e.relation_type }
```

(bind `start` to e.g. `"docs/a1"`; directions: `OUTBOUND`, `INBOUND`,
`ANY`). `e` is the last edge of each path, so this filter says nothing about
the edges before it. To ask it of every edge, make it an option of the
traversal, which then follows no edge below it. An edge without a confidence
counts as `1`:

```cgql
FOR v, e, p IN 1..3 OUTBOUND @start document_relations
  OPTIONS { minConfidence: 0.8 }
  RETURN { vertex: v._id, hops: p.depth }
```

Links often sit in more than one collection. List them to let a path change from
one to another, with a direction of its own where one points the other way:

```cgql
FOR v, e, p IN 1..3 OUTBOUND @start document_relations, INBOUND cites
  RETURN { vertex: v._id, by: e._id, hops: p.depth }
```

A traversal returns a row for every path, so a document reached in three ways
appears three times, and a densely linked graph soon has too many paths to
list. To ask only what can be reached, take each document once, by its
shortest path:

```cgql
FOR v, e, p IN 1..5 OUTBOUND @start document_relations
  OPTIONS { minConfidence: 0.8, uniqueVertices: "global" }
  RETURN { vertex: v._id, hops: p.depth }
```

How two documents are connected is a question with a target. `TO` names it, and
the answer is the one [shortest path](../reference/cgql.md#shortest-path-between-two-documents),
or no row:

```cgql
FOR v, e, p IN 1..100 ANY @start TO @end document_relations
  RETURN {
    hops: p.depth,
    via: (FOR x IN p.vertices RETURN x._id),
    by: (FOR x IN p.edges RETURN x._id)
  }
```

One path may rest on a single weak link. `k` asks for the best few, here by the
confidence of their edges, to see what else speaks for the connection:

```cgql
FOR v, e, p IN 1..100 ANY @start TO @end document_relations
  OPTIONS { k: 3, prefer: "score" }
  RETURN { score: p.score, hops: p.depth, by: (FOR x IN p.edges RETURN x._id) }
```

Vector search as a source:

```cgql
FOR d IN VECTOR_SEARCH(chunks_raw, @embedding)
  FILTER d._score >= 0.75
  LIMIT 10
  RETURN { key: d._key, score: d._score }
```

The `_score >=` filter is pushed into the backend search as its
threshold.

To search only some of the documents, say so in `OPTIONS`. A `FILTER` would
work on the nearest documents of the whole collection and could leave none:

```cgql
FOR d IN VECTOR_SEARCH(chunks_raw, @embedding)
  OPTIONS { filter: d.source == "handbook" AND d.year >= 2024 }
  LIMIT 10
  RETURN { key: d._key, score: d._score }
```

Full-text search as a source, here to count the hits per source system. It
needs no embeddings:

```cgql
FOR d IN TEXT_SEARCH(chunks_raw, @query, ["title", "content"])
  COLLECT source = d.source WITH COUNT INTO hits
  SORT hits DESC
  RETURN { source, hits }
```

A `FILTER`, `SORT` or `COLLECT` works on the 100 best hits, or on
`offset + count` of the `LIMIT` when that is larger. `OPTIONS { k: 5000 }` after
either search reads that many instead, up to 10,000.

## EXPLAIN — check what the engine will actually do

Prefix any query with `EXPLAIN` for the static plan (sources, pushdowns,
pipeline) without executing:

```sh
cognigraph query 'EXPLAIN FOR d IN docs FILTER d.status == "final" LIMIT 5 RETURN d.title'
```

Look for the filter and limit attached to the *source* — that means the
scan itself is doing the work (projection/filter/limit pushdown) instead
of materializing the collection. A `lookup` on a source names the index it
can be read by, `join` the fields whose values come from the rows before it.
`EXPLAIN ANALYZE` executes and adds per-stage row counts, per-source fetch
stats and the index that was read:

```sh
cognigraph query 'EXPLAIN ANALYZE FOR d IN docs FILTER d.year >= 2025 RETURN d._key'
```

Row counts are engine-comparable; timings are indicative only. Mutations
are rejected under ANALYZE.

## Budgets

Long scans on production data should run with the source-row budget on
(`COGNIGRAPH_CGQL_MAX_SOURCE_ROWS`). The time, intermediate-row and memory
budgets are on by default (`COGNIGRAPH_CGQL_TIME_BUDGET_MS`,
`COGNIGRAPH_CGQL_MAX_INTERMEDIATE_ROWS`, `COGNIGRAPH_CGQL_MAX_MEMORY_BYTES` —
see the env table in [../operations.md](../operations/README.md)). Budget errors
are a signal to add a `FILTER` the engine can push down, not to raise the
cap first.

## DataOps queries worth keeping around

(Note the shape: a subquery stands in parentheses of its own, so an inline
one is `LENGTH((FOR ... RETURN 1))` with two pairs. Binding it with `LET`
first, as here, reads better and does the same work.)

```cgql
// collections' health after a load: docs with no chunks
FOR d IN docs
  LET matches = (FOR c IN chunks_raw FILTER c.doc_key == d._key RETURN 1)
  FILTER LENGTH(matches) == 0
  RETURN d._key
```

```cgql
// chunks that never grounded a fact (after guide 04)
FOR c IN chunks
  LET used = (FOR f IN facts
    FILTER f.space_id == c.space_id AND f.evidence_chunk_id == c.chunk_id
    RETURN 1)
  FILTER LENGTH(used) == 0
  RETURN c._key
```

```cgql
// fact edges per relation type
FOR f IN facts
  COLLECT rel = f.relation_type WITH COUNT INTO n
  SORT n DESC
  RETURN { relation: rel, n: n }
```

Next: [03 — Retrieval](03-retrieval.md).
