# CGQL Specification

The language has grown well past its v1 read-only scope; this document
tracks it.

CogniGraph Query Language (CGQL) is the native query language for CogniGraph:
an executable, read-write language covering iteration, filtering, LET
bindings, graph traversal, vector search, full-text search, grouping (COLLECT
with AGGREGATE, INTO, and WITH COUNT), sorting, projection, 30+ built-in functions, and
permission-gated mutations. The [in-memory test executor](#in-memory-test-execution)
is read-only. It can show a mutation's plan with plain `EXPLAIN`.
The shared corpus in `crates/cognigraph-query/tests/corpus/` checks both
executors on supported reads. To test a write, use a
[backend](#graphbackend-execution) such as `NativeBackend::new()` with
`QueryMode::ReadWrite`.

CGQL is inspired by AQL/XQuery-style iteration:

```cgql
FOR d IN documents
FILTER d.category == @category
RETURN { id: d._id, title: d.title }
```

## Case Rules

Keywords and built-in source names are case-insensitive:

```cgql
for d in documents return d
FoR d In documents ReTuRn d
FOR d IN documents RETURN d
```

Identifiers are case-sensitive. `d`, `D`, `documents`, and `Documents` are
distinct.

## Query Shape

The original v1 shape had exactly one `FOR` clause and one `RETURN` clause.
Current CGQL keeps that form valid and extends it with zero-FOR expressions,
multiple `FOR` clauses, positional `LET`/`FILTER` semantics, LET subqueries,
grouping, and mutations.

A read query is a body of zero or more `FOR`, `LET` and `FILTER` clauses in
any order, executed as written, then an optional `COLLECT` with `LET` and
`FILTER` clauses of its own, and the tail clauses in this order:

```text
FOR | LET | FILTER ...   // zero or more, any interleaving
COLLECT ...              // optional (grouping)
LET | FILTER ...         // only after COLLECT, for each group
SORT ...                 // optional, one or more keys
LIMIT ...                // optional
RETURN [DISTINCT] ...
```

A body with no `FOR` evaluates once (`RETURN 1 + 1`). A mutation query is an
optional `FOR` with its `LET` and `FILTER` clauses, one mutation clause and an
optional `RETURN` (see [Mutations](#mutations)). Either kind may be prefixed
with `EXPLAIN` or `EXPLAIN ANALYZE`.

`LET name = expr` binds a per-row variable. The body executes in written
order: a `LET` sees variables bound above it, and a following `FILTER` sees
that binding. A filter cannot reference a later `LET`; validation reports
that as use-before-definition. Later sort keys, projections, and `LET`s can
reference earlier bindings.

`COLLECT name = expr [, ...] [AGGREGATE name = FUNC(expr) [, ...]] [INTO name [= expr]] [WITH COUNT INTO total]` groups rows
by the evaluated key tuple (numeric-aware equality), preserving
first-occurrence order. After `COLLECT`, only its own names (the group
bindings, the aggregates, the `INTO` variable and the count variable) are in
scope: see [after COLLECT](#after-collect). `INTO name [= expr]` captures each group's rows as an array: with an expression, the projected value per row; bare, an object per row of the in-scope variables the query names (keys sorted): its `FOR`, `LET` and named traversal variables, and in a subquery the outer ones, but not an inline subquery's result or the edge and path of a traversal that did not name them. `AGGREGATE` computes [aggregates](#aggregates) of each group. `WITH COUNT INTO` binds the group size. With a key, no rows give no groups; without one there is always one group (see [below](#grouping-without-a-binding)).

`RETURN DISTINCT expr` deduplicates the projected results, preserving
first-occurrence order, using numeric-aware equality. After a mutation it
shapes only the returned results: every row is still written.

`FILTER` after `SORT` or `LIMIT` is invalid. Repeated `SORT` or repeated
`LIMIT` is invalid.

## Collection Queries

Collection queries bind one variable to documents from a collection:

```cgql
FOR d IN documents
RETURN d
```

The variable is an identifier. The collection is a name: an identifier, or any
text between [backticks](#names). Collection names are case-sensitive.

## Names

An identifier is an ASCII letter or `_` followed by ASCII letters, digits and
`_`. Variables, functions and bind variables are always identifiers.
Collections and fields are named by the data, so their names can be any text;
one that is not an identifier, or is a [reserved word](#query-text-limits) and
names a collection, goes between backticks:

```cgql
FOR o IN `my-orders`
FILTER o.`first-name` == "Ann"
RETURN { "total (EUR)": o.total, `ship-to`: o.address.`post code` }
```

- Quoting changes nothing but the spelling: `` `orders` `` and `orders` are the
  same collection, `` d.`title` `` and `d.title` the same field.
- A backtick in a name is written twice. No other character is special, so
  `` d.`a.b` `` is one field named `a.b`, not the field `b` of `a`.
- After a dot, a reserved word needs no quotes: `d.count`, `d.filter`.
- An empty name is a parse error.
- An object key can also be a string, `{ "first-name": 1 }`.
- A variable is declared without quotes. The names the engine gives its own
  variables, which begin with `$sq`, `$edge_` and `$path_`, cannot be read.

## Traversal Queries

Traversal queries bind a vertex, and optionally an edge and a path:

```cgql
FOR v, e, p IN 1..3 OUTBOUND @start relationships
FILTER e.confidence >= @min_confidence
RETURN { vertex: v, edge: e, path: p }
```

Only the vertex is required — `FOR v IN …` and `FOR v, e IN …` are both legal.
Nothing is bound for a variable that is not named, and the engine skips building
it, which matters most for the path: it carries every vertex and edge along the
way (see the [native backend benchmarks](../research/benchmarks/native-backend.md)).

The traversal from one start vertex shows the graph as it was at one moment, its
edges and its vertices, also while other requests write: a batch that moves an
edge is seen whole or not at all.

The path is an object with `vertices` and `edges` (in order from the start),
`depth` (the number of edges) and `score`: the product of the edges'
`confidence` values, a missing, null or non-numeric one counting as `1.0`,
times `0.8` per edge.

Traversal directions:

- `OUTBOUND`
- `INBOUND`
- `ANY`

The depth range is inclusive. `1..3` means minimum depth 1 and maximum depth 3.
The parser rejects ranges where the minimum exceeds the maximum.

A range starting at `0` includes the start vertex itself: the vertex variable
binds the start vertex, the edge variable binds `null`, and the path has zero
edges with a score of `1.0`.

A traversal returns one row per path, not per vertex: a vertex reached in three
ways is three rows. A traversal that expands more than 10,000 paths stops with
an error (HTTP 400), whatever its depth range. The engine enumerates every
path without a repeated vertex, so the cost follows the number of paths: a dense
graph reaches the budget at a small depth, a chain never does. Narrow the
traversal with a lower
depth, one direction instead of `ANY`, fewer edge collections, or the options
below. A `FILTER` drops paths only after they have been expanded, except
`e.confidence >= x` on a depth of exactly `1..1`, which the traversal applies
itself.

### Paths and cycles

A path never returns to a vertex it has passed. If Ann knows Bob and Bob knows
Ann, a traversal from Ann gives Bob and stops there; it does not go back to Ann
and count her as a result two steps away. Going round a cycle reaches nothing
new, but every round would add rows and use up the path budget. The rule holds
for each path by itself: two paths may still reach the same vertex, and each is
a row. For one row per vertex use `uniqueVertices: "global"`
([traversal options](#traversal-options)).

Other databases differ. By default Cypher and AQL only forbid using the same
edge twice in a path, so a path can return to a vertex. On a graph with cycles
the same traversal can give more rows there. Compare results or timings only
when both sides follow the same rule.

A traversal therefore does not return a cycle itself. To find the cycles through
a vertex, look for an edge that leads from the end of a path back to the start:

```cgql
FOR v, e, p IN 1..4 OUTBOUND @start pays
  FOR back IN pays
    FILTER back._from == v._id AND back._to == @start
    RETURN {
      accounts: (FOR x IN p.vertices RETURN x._id),
      closed_by: back._id,
      hops: p.depth + 1
    }
```

With `@start` set to `accounts/a`, where a pays b, b pays a and c, and c pays a,
this gives two rows: a, b with two hops and a, b, c with three. The closing edge
adds one hop, so `1..4` finds cycles of two to five edges. An edge from a vertex
to itself is not among them.

### Several edge collections

A traversal can follow more than one edge collection. A path may then change
from one to another at any vertex:

```cgql
FOR v, e, p IN 1..4 OUTBOUND @person signed, INBOUND cites, part_of
RETURN { vertex: v._id, by: e._id, hops: p.depth }
```

The direction before the start is that of every collection without its own. A
collection may have its own, written before its name: this query follows
`signed` and `part_of` from `_from` to `_to`, and `cites` from `_to` to
`_from`.

- Each collection is listed once; a second time is an error, with another
  direction too. Use `ANY` to follow one in both directions.
- Every listed collection must exist, and needs the same access as when it is
  read by itself.
- Two collections may hold edges with the same `_key`; they are different edges.
  `e._id` names the collection an edge is in, and
  `IS_SAME_COLLECTION("cites", e._id)` tests it.
- The depth range, the path budget and the options below hold for the traversal
  as a whole, not for each collection.
- Rows come by depth. At each vertex the collections are followed in the order
  listed, the edges of each in `_key` order, outbound before inbound. Add a
  `SORT` when the order matters to the reader of the query.

A traversal over HTTP ([`/api/graph/traverse`](http-api.md#graph)) and
`graph.traverse` in Lua take them as `edge_collections`.

### Traversal options

`OPTIONS` after the edge collections holds what the traversal itself applies
while it expands:

```cgql
FOR v, e, p IN 1..5 OUTBOUND @start relationships
  OPTIONS { minConfidence: 0.8, uniqueVertices: "global" }
RETURN { vertex: v._id, hops: p.depth, score: p.score }
```

| Option | Value | Default |
|---|---|---|
| `minConfidence` | a number; every edge of a path must have at least this confidence | no minimum |
| `uniqueVertices` | `"path"`: a row for every path [without a repeated vertex](#paths-and-cycles). `"global"`: one row for each vertex | `"path"` |

A value is a literal or a bind variable, never something read from a row. An
unknown option, one given twice and a value of another kind are errors. The word
`OPTIONS` is not reserved: a collection or variable may still have that name.

**`minConfidence`** is the `min_confidence` of the HTTP and Lua traversals. The
limit is inclusive, and a missing, null or non-numeric `confidence` counts as
`1.0`. An edge below it is not followed, so nothing is reached through it. This
is what a `FILTER` on `e` cannot say: `e` is the last edge of the path, and the
filter keeps a vertex that was reached over a weak edge as long as the last one
is strong.

**`uniqueVertices: "global"`** answers "what can be reached from here". Each
vertex is expanded once, so the cost follows the number of edges and not the
number of paths, and the budget of 10,000 counts vertices. For each vertex the
row holds the path with the fewest edges. Of paths equally short it is the one
with the highest score. Equal scores do not leave it open either: vertices are
expanded in the order they were reached, at each the edge collections in the
order listed, the edges of each in `_key` order, outbound before inbound, and
the first path found stays. The path kept for a
vertex always continues the one kept for the vertex before it.

- The start vertex counts as reached at depth 0. It is returned only when the
  range starts at `0`, and never again over a cycle.
- A vertex nearer than the minimum depth is not returned: `2..5` gives the
  vertices whose shortest path has two to five edges.
- With `minConfidence`, only paths whose edges all pass are compared.
- A `FILTER` runs on the one row that was kept. `FILTER e.type == "cites"` drops
  a vertex whose kept path ends in another type, even if a `cites` edge reaches
  it too.

### Shortest path between two documents

`TO` after the start names a target. The traversal then returns the one shortest
path from the start to the target, as one row, or no row when there is none:

```cgql
FOR v, e, p IN 1..100 OUTBOUND @from TO @to signed, INBOUND cites
RETURN {
  hops: p.depth,
  score: p.score,
  via: (FOR x IN p.vertices RETURN x._id)
}
```

`v` is the target, `e` the last edge and `p` the whole path. Directions,
[several edge collections](#several-edge-collections) and `minConfidence` work as
in any traversal. The search follows edges and not paths, from both ends, and reads only the
documents of the paths it returns, so it can look much further than a traversal
without a target. For more than one path, see
[several paths](#several-paths-between-two-documents).

The range starts at `0` or `1` and ends at `100` at most. A path with more edges
than its end is not found. When start and target are the same document, `0..n`
returns the path without edges, and `1..n` returns no row.

`OPTIONS` can say which path is the shortest:

```cgql
FOR v, e, p IN 1..10 OUTBOUND @from TO @to relationships
  OPTIONS { prefer: "score", minConfidence: 0.5 }
RETURN { hops: p.depth, score: p.score }
```

| `prefer` | The path returned |
|---|---|
| `"steps"` (default) | The one with the fewest edges and, of those, the highest product of confidences. It is the path that `uniqueVertices: "global"` keeps for the target |
| `"score"` | The one with the highest score within the range and, of equal scores, the fewest edges. Scores that differ by rounding alone are equal |

With `"score"` a longer path wins when its edges are more certain. Two edges with
a confidence of 0.9 score 0.518, one edge with 0.1 scores 0.08.

- Where the rule for `"score"` leaves more than one path, the one that a traversal
  lists first is returned. The same data always gives the same path.
- `"score"` compares a confidence above 1 as 1 and one below 0 as 0, so a detour
  never raises a score. The `p.score` of the row is calculated from the values
  as they are stored.
- `minConfidence` leaves edges out before paths are compared. A `FILTER` runs on
  the one row that was found: `FILTER e.type == "cites"` returns nothing when
  that path ends in another type, and looks for no other path.
- `prefer` needs a target, and `uniqueVertices` cannot be given with one.
- A vertex on the path, or a target, that has edges but no document stands there
  with its `_id` alone.

Start and target may both come from rows. Each distinct pair is searched once,
and a pair without a path has no row:

```cgql
FOR a IN people
FILTER a.team == @team
FOR b IN people
FILTER b.team == @other
FOR v, e, p IN 1..6 ANY a._id TO b._id knows
RETURN { from: a._key, to: b._key, hops: p.depth }
```

One search may look at 250,000 edges. Every vertex on the way counts as one edge
more for each collection and direction, and an edge below the minimum confidence
counts like any other. The search works from both ends, and an edge counts each
time one of them reads it: twice at most, or four times with `ANY`. To follow an
edge again that was read counts as a sixteenth of one. A search that needs more
stops with an error (HTTP 400) that
names both ends, so it is never mistaken for "no path". Ask for fewer paths, lower
the end of the range, follow fewer collections or one direction, use `"steps"`, or
set a minimum confidence: what lies behind the edges it leaves out is not looked
at. The limit of 10,000 paths does not apply to a search, the one of 64 MiB of
documents along the paths does. Each search counts as one document read toward the
row budget and every path after the first as one more. With a start or target from
the row of an earlier `FOR`, each path found for a row counts as one again. The time
budget is checked between searches.

#### Several paths between two documents

`k` asks for more than the one shortest path: up to 100, the best first, each as a
row of its own.

```cgql
FOR v, e, p IN 1..100 ANY @from TO @to relationships
  OPTIONS { k: 3, prefer: "score" }
RETURN {
  score: p.score,
  hops: p.depth,
  via: (FOR x IN p.vertices RETURN x._id)
}
```

- `k` is a whole number from 1 to 100, written out or as a bind variable, and 1
  when it is left out. It needs a target.
- No path passes a vertex twice. Two paths are different when they differ by one
  edge, so they may share others, and two edges between the same documents make two
  paths.
- With `"steps"` the path with the fewest edges comes first and, of equally many, the
  one with the highest product of confidences. With `"score"` the highest score comes
  first and, of equal scores, the fewest edges. What is still equal comes in the
  order in which a traversal lists it.
- The first row is always the path that the same query returns without `k`. With
  `"steps"` that is the one `uniqueVertices: "global"` keeps, also where a traversal
  lists an equal one before it.
- A confidence below 0 counts as 0 when paths are compared, except for that first path
  with `"steps"`. Of paths with a score of 0 over equally many edges, the one with
  fewer edges of confidence 0 comes first, then the one whose other edges are more
  certain.
- Fewer rows than `k` mean that there are no more paths within the range. A search that
  reaches its limit stops with an error and returns no part of the list.
- `FILTER` and `LIMIT` act on the rows that were found. A path they drop is not
  replaced by the next one, so give the number of paths as `k` and not as `LIMIT`.

With fewer than `k` paths between two documents, the search has to look at everything
in reach of one of them to know that there are no more. In a large graph that can
take it to its limit where one path is found at once: lower the end of the range, or
ask for fewer paths.

#### The word `TO`

`TO` is not reserved. A collection or variable may be named `to`, and queries
that use the name keep their meaning. Only a target variable named like a
mutation keyword (`insert`, `update`, `replace`, `remove`, `upsert`) is written in
backticks.

### Where a traversal may appear, and what it may start from

A traversal is an ordinary `FOR`: it may be the first one or a later one, and it
may appear inside a `LET` subquery. The start is an ordinary expression,
validated against the variables bound above it, so it can read the enclosing
row:

```cgql
FOR p IN persons
FILTER p.specialty == "Oncology"
FOR c IN 1..1 INBOUND p._id contract_party
COLLECT person = p.full_name WITH COUNT INTO n
RETURN { person: person, contracts: n }
```

Rejected at validation: a start that could never be an identifier — a number,
boolean, null, array or object literal. Anything that might evaluate to a string
is left to the run, where a start that is absent or not a string contributes no
rows for that row rather than failing the query. The same holds for a
[target](#shortest-path-between-two-documents).

Two costs follow from how a **correlated** start executes, and they are worth
knowing before reaching for it:

- The backend is traversed once per **distinct start value**, or distinct pair of
  start and target, not once per outer row, and the plan runs twice — once to discover the starts, once to answer.
  Over a whole collection that is one call per member; the calls of one round
  run concurrently, at most eight in flight. A chain of correlated traversals
  (`FOR b IN 1..1 OUTBOUND a._id …` after `FOR a IN 1..1 OUTBOUND p._id …`)
  runs the plan once more per level: each level's starts exist only after the
  previous level resolved. The rows a run reads from the collections are
  fetched once and shared by every run, not copied per run.
- The join rewrite (`FOR e IN edges FILTER e._to == p._id`) is roughly **twice
  as fast** for a 1-hop question at that scale, because the edge site is grouped
  once and answered by hash lookup; for a few people
  [only their edges are read](#pushdown-collection-scans). Prefer the traversal
  when the outer side is bounded, when the depth exceeds 1 — which no single
  join clause expresses — or for readability. Measured numbers are in the
  [native backend benchmarks](../research/benchmarks/native-backend.md).

`EXPLAIN` reports `correlated` on each traversal source, which is the quickest
way to tell which of the two costs a query has.

A start or target that names no variable — a bind variable such as `@start`, or a string
literal such as `"documents/abc"` — is uncorrelated and is fetched once before
the run, as it always was, wherever the `FOR` sits.

## Vector Search Source

Vector search is a first-class source:

```cgql
FOR d IN VECTOR_SEARCH(documents, @embedding)
LIMIT 10
RETURN { document: d, score: d._score }
```

The vector input is semantically valid when it is:

- a bind variable
- a numeric array literal, for example `[0.1, 0.2, -0.3]`

At run time the query vector must be nonempty and its components finite.
Unless all components are zero, both the Euclidean norm and the largest
absolute component divided by 127 must be normal 32-bit floats. An invalid
query raises a validation error. Empty and out-of-range stored embeddings
cannot produce hits.

A nonempty index rejects an unknown query length and lists its indexed
dimensions. An empty index returns no rows for a valid vector. A resident
or paged [sidecar](../architecture/native-storage.md#migration-path-beyond-v1)
can retain the base dimension of replaced or deleted vectors until rebuild,
even when the collection has no rows.

The search reads the K nearest documents, in descending score order, and
the rest of the query works on those. Without the
[option `k`](#search-options), `LIMIT` is K when nothing between the search
and `LIMIT` can drop or reorder rows: `VECTOR_SEARCH` is the query's only
`FOR`, there is no `SORT` or `COLLECT`, and the only filter is one
`d._score >= x` (or `> x`) threshold. Otherwise K is 100, or the `LIMIT`'s
`offset + count` when that is larger, so a `FILTER`, `SORT` or `COLLECT`
works on at least the 100 nearest documents, not only on the first `LIMIT`
of them:

```cgql
FOR d IN VECTOR_SEARCH(documents, @embedding)
FILTER d.lang == "de"
LIMIT 10
RETURN d
```

returns up to 10 German documents among the 100 nearest, and none when those
are all in other languages. To find the nearest German documents wherever they
are, let the search itself look at German documents only:

```cgql
FOR d IN VECTOR_SEARCH(documents, @embedding)
  OPTIONS { filter: d.lang == "de" }
LIMIT 10
RETURN d
```

EXPLAIN shows K as `top_k` on the `vector_search` source, `limit_pushdown` when
`LIMIT` is K, and the options `model` and `filter`.

`VECTOR_SEARCH` is reserved as a source name. It is not valid as a normal
function call.

### Search options

`OPTIONS` after the search says what is searched and how much of it is read:

```cgql
FOR d IN VECTOR_SEARCH(documents, @embedding)
  OPTIONS {
    k: 500,
    model: "text-embedding-3-small",
    filter: d.lang == @lang AND d.year >= 2020
  }
FILTER LOWER(d.status) == "published"
SORT d.year DESC
LIMIT 10
RETURN d
```

| Option | Value | Default |
|---|---|---|
| `k` | a whole number from 1 to 10,000: how many of the nearest documents are read | the `LIMIT` rule above |
| `model` | a string: only documents with this `model_name` are searched, compared exactly | every model |
| `filter` | comparisons that a document must pass to be searched | every document |

`TEXT_SEARCH` takes `k` only.

- `k` counts what is read, `LIMIT` what is returned. The search reads `k`
  documents, or fewer if there are no more, and the rest of the query works on
  those: with `k: 5` and `LIMIT 10` there are at most 5 rows. A larger `k`
  costs memory and time, since each of those documents is read whole.
- `model` and `filter` hold before the nearest are taken, a `FILTER` after. So
  `OPTIONS { k: 5, model: "a" }` gives the 5 nearest of model `a`, and
  `OPTIONS { k: 5 } FILTER d.model_name == "a"` those of model `a` among the 5
  nearest of all.
- `filter` holds one or more comparisons joined by `AND`. Each compares a field
  of the search variable with a constant by `==`, `!=`, `<`, `<=`, `>` or `>=`,
  or looks it up in a list with `IN`. A constant is a string, a number,
  `true`, `false`, `null`, a bind variable, or a list of those. They mean what
  they mean in a `FILTER`: a missing field is null, and values of different
  types are never ordered. Equalities on one field may be joined by `OR`,
  since they are such a list: `d.lang == "de" OR d.lang == "fr"`. Anything
  else, such as another `OR`, a function or another variable, is an error here
  and belongs in a `FILTER` with a larger `k`.
- `d._score` is not known before the search, so a threshold on it is a `FILTER`.
- Values of `k` and `model` are literals or bind variables. An unknown option,
  one given twice and a value of another kind are errors.

The filter is checked for each vector as the index is scanned. In paged mode,
where documents are not in memory, the nearest documents are read and checked
first, which is quick when many documents pass. When too few of them do, the
search reads the documents that an index on a field compared with `==` or a
short `IN` list names, as a `FILTER` does, or without such an index the whole
collection. What that finds is
[kept in memory for the next search](../architecture/native-storage.md) with the
same filter. An index on the filtered field is worth having there when its value
changes from search to search.

## Text Search Source

Full-text search is a source as well, with the collection, the words to look
for and the fields to look in:

```cgql
FOR d IN TEXT_SEARCH(documents, @query, ["title", "content"])
FILTER d.lang == "en"
FOR v, e IN 1..1 OUTBOUND d._id relationships
FILTER e.confidence >= 0.8
RETURN { document: d._key, score: d._score, related: v._key }
```

- The query is a string literal or a bind variable that holds a string.
- The fields are a nonempty array of string literals, or a bind variable that
  holds such an array. Each names a string at the top level of a document;
  other values hold no text. A name must not be empty, start with `-`, be
  `_key` or `_key_rank`, or occur twice.

The hits, their scores and their order are those of
[`POST /api/search/text`](http-api.md) for the same input. A document matches
when any word of the query occurs in any of the fields, with words read as
described under [plain text search](../dataops/03-retrieval.md#plain-text-bm25).
There is no phrase or prefix syntax.
Equal scores come in key order. A query without a word, an empty collection and
a field no document has give no rows.

`d._score` is the BM25 score. It is above zero, has no upper bound and depends
on the collection, so it ranks the hits of one search and does not compare with
the `_score` of a `VECTOR_SEARCH`.

The search reads the K best hits under the rule of the
[vector source](#vector-search-source): `OPTIONS { k: 500 }` sets it. Without
that, `LIMIT` is K when `TEXT_SEARCH` is the only `FOR`, there is no `SORT` or
`COLLECT`, and the only filter is one `d._score >= x` (or `> x`) threshold.
Otherwise K is 100, or the `LIMIT`'s `offset + count` when that is larger. In
the example above the filter and the traversal work on the 100 best hits, and a
`COLLECT WITH COUNT` counts at most that many: give a `k` to count more.
EXPLAIN shows the fields and K (`top_k`) on the `text_search` source.

Like `VECTOR_SEARCH`, it is the first `FOR` of the outermost query and not a
function. Its name is not reserved: `text_search` can still name a variable or
a collection. The first search of a collection and field list builds the text
index, and so does the first one after a write to the collection.

## Filters

Filters accept expressions:

```cgql
FILTER d.category == @category
FILTER d.active == true AND d.score >= 0.75
```

Multiple `FILTER` clauses are allowed and are evaluated cumulatively.

## Sort

Sort accepts one or more expressions, each with an optional direction:

```cgql
SORT d.created_at
SORT d.created_at DESC
SORT d.category ASC, d.score DESC
```

Multiple keys compare lexicographically, each with its own direction.
If no direction is provided, a key sorts ascending.

SORT uses the same total order as `SORTED`. Numbers compare by value,
strings by codepoint (or by `COLLATE`), and `false < true`. Arrays compare
element by element, then the shorter first; objects compare by their sorted
key lists, then value by value (strings inside arrays and objects compare by
codepoint, also under `COLLATE`). Values of different kinds are ordered
null < bool < number < string < array < object, and a missing attribute
reads as null, so it sorts first ascending and last descending. The sort
is stable: rows whose keys compare equal keep the order they arrived in.
`DESC` reverses all of this except that order of equal rows.

## Limit

Limit accepts either count or offset plus count. Each operand is an unsigned
integer literal or a bind variable; the two may be mixed:

```cgql
LIMIT 20
LIMIT 10, 20
LIMIT @count
LIMIT @offset, @count
LIMIT 10, @count
```

Validation rejects `LIMIT 0` and a count above 10,000; the cap is fixed, no
setting changes it. A bound operand must be supplied as a non-negative integer JSON
number; strings, floats (including `2.0`), negatives, booleans and null are
rejected before execution with
`LIMIT count bind variable `@count` must be a non-negative integer` (or
`offset`). A bound count of zero or above the maximum raises the same errors
as a literal. Bound values are resolved after the bind-variable presence
check and before any storage access, including inside `LET` subqueries, so
an invalid value never starts a scan. Expressions (`@n + 1`, `-@n`,
`d.count`) are not operands. Plain `EXPLAIN` shows the bind names
(`LIMIT @offset, @count`); pushdown behaves as for literals with the resolved
values.

## Return

### Conditional expression

`cond ? then : else`. Only `true` takes the then-branch — a non-boolean condition
takes the else-branch, matching how `FILTER` decides truth. `COALESCE`/`NOT_NULL`
express the common null-defaulting case without a branch.

```cgql
FOR f IN fee_tables
RETURN { spent: f.spent == null ? 0 : f.spent, same: COALESCE(f.spent, 0) }
```

### Subqueries in expression position

In supported expression positions, a parenthesized read subquery is lifted into
a synthetic `LET` before the clause that uses it. `LENGTH((FOR … RETURN …))`
therefore uses the same subquery execution as a hand-written `LET`. The inner
parentheses enclose the query; the outer pair belongs to the function call:

```cgql
FOR d IN documents
FILTER LENGTH((FOR e IN relationships FILTER e._from == d._id RETURN 1)) > 1
RETURN d._key
```

This is the executable [filter corpus case](../../crates/cognigraph-query/tests/corpus/exec/sq_expr_filter.cgql).
The current positions and restrictions are:

| Position | Support and checked example |
|---|---|
| `FOR` source, `LET` expression, `FILTER` | Supported: [iteration](../../crates/cognigraph-query/tests/corpus/exec/sq_expr_for.cgql), [LET and object projection](../../crates/cognigraph-query/tests/corpus/exec/sq_expr_let_return.cgql), and the filter above |
| `SORT` or `RETURN` in a read query | Supported: [sorting](../../crates/cognigraph-query/tests/corpus/exec/sq_expr_sort.cgql) and [nested read queries](../../crates/cognigraph-query/tests/corpus/exec/sq_expr_nested.cgql) |
| `COLLECT` grouping expressions and `AGGREGATE` arguments | Supported; computed for each row, before grouping: [group key](../../crates/cognigraph-query/tests/corpus/exec/sq_expr_collect.cgql), [aggregate](../../crates/cognigraph-query/tests/corpus/exec/sq_expr_aggregate.cgql) |
| `LET`, `FILTER`, `SORT` or `RETURN` after `COLLECT` | Supported; computed for each group, whose names it can read: [LET](../../crates/cognigraph-query/tests/corpus/exec/sq_aftercollect_let.cgql), [SORT](../../crates/cognigraph-query/tests/corpus/exec/sq_postcollect_sort.cgql), [RETURN](../../crates/cognigraph-query/tests/corpus/exec/sq_postcollect_return.cgql) |
| Inline subquery in `COLLECT … INTO name = expression` | Not lifted; rejected by validation: [rejection](../../crates/cognigraph-query/tests/corpus/validate_err/sq_into_inline.cgql). Precompute it with `LET`, then project the variable: [working form](../../crates/cognigraph-query/tests/corpus/exec/sq_precollect_into.cgql) |
| Inline subquery in a mutation selector or payload (`INSERT`, `UPDATE`, `REPLACE`, `REMOVE`, or an `UPSERT` operand) | Not lifted; rejected by validation: [payload rejection](../../crates/cognigraph-query/tests/corpus/validate_err/sq_mutation_operand.cgql). Use the supported body forms described under [Mutations](#mutations) |
| Mutation inside a subquery | Rejected by the read-query grammar: [rejection](../../crates/cognigraph-query/tests/corpus/parse_err/sq_contains_mutation.cgql) |
| Subquery in a mutation's `RETURN` | Rejected during parsing/desugaring: lifted, it would run before the write and could not see `NEW` or `OLD` ([rejection](../../crates/cognigraph-query/tests/corpus/parse_err/sq_mutation_return.cgql)). Return `NEW` or `OLD` and read related documents in a separate query |

A subquery after a `COLLECT` cannot read a variable that ended there. Carry
the value [through the `COLLECT`](#after-collect), as this query does with a
subquery computed before it:

```cgql
FOR d IN documents
LET size = LENGTH((FOR x IN documents RETURN 1))
COLLECT size = size WITH COUNT INTO n
RETURN {size, n}
```

This [corpus case](../../crates/cognigraph-query/tests/corpus/exec/sq_postcollect_rewrite.cgql)
returns `[{"size":4,"n":4}]` on the shared corpus. The rejected inline positions
currently report `subqueries are only allowed as LET values`; that diagnostic
describes the validator's internal form, not a ban on supported expression
syntax. Both `POST /api/query` and the read-only `POST /api/search/query`
return 400 for parse/validation failures, including EXPLAIN and EXPLAIN ANALYZE.
Their error bodies retain the same diagnostic with a `Validation error:` prefix.

Nested read subqueries are supported up to the depth limit below. Generated
`$sqN` bindings are unique across the complete parsed query, including nested
and sibling bodies; numbering is deterministic for each parse. The former
collision defect is resolved, with the
[original reproducer](../../crates/cognigraph-query/tests/corpus/exec/sq_nested_binding_collision.cgql)
and [correlated explicit-LET example](../../crates/cognigraph-query/tests/corpus/exec/sq_nested_correlated.cgql)
now in the execution corpus. User-variable shadowing remains invalid.

### Object shorthand

`{ x }` is `{ x: x }`, and may be mixed with explicit fields: `{ title, id: d._id }`.

### After COLLECT

`FILTER` and `LET` may follow a `COLLECT`, in any order and number, before
`SORT`, `LIMIT` and `RETURN`. They run once for each group:

```cgql
FOR d IN docs
  COLLECT lang = d.lang AGGREGATE size = SUM(d.size) WITH COUNT INTO n
  FILTER n > 20
  LET mean = size / n
  SORT mean DESC
  RETURN { lang, n, mean }
```

A `FILTER` here chooses groups, not rows. A condition on the rows belongs
before the `COLLECT`, where it also narrows what is read.

Every variable bound above ends at the `COLLECT`, in a subquery the enclosing
ones too. Reading one after it is an error that names it:

```text
variable `d` ends at the COLLECT; after it only the names the COLLECT makes are in scope, so take the value along as a key, an aggregate or with INTO
```

A name that ended is free again: `COLLECT` itself, a `LET` after it or a
`FOR` in a subquery may bind it. A second `FOR` or `COLLECT` cannot follow in
the same query; put the grouping in a subquery and iterate over it:

```cgql
FOR g IN (FOR d IN docs COLLECT lang = d.lang WITH COUNT INTO n RETURN { lang, n })
  FOR l IN languages
    FILTER l._key == g.lang
    RETURN { name: l.name, n: g.n }
```

### Aggregates

`AGGREGATE name = FUNC(expr)` evaluates `expr` for each row and gives the
group's values to one of these functions, whose name may be in any case:

| Function | Value | Skips | Over no rows |
|---|---|---|---|
| `SUM` | the total, a double | what is not a number | `0.0` |
| `AVG` | the mean, a double | what is not a number | `null` |
| `MEDIAN`, `PERCENTILE` | the number in the middle, or below which a share of them lies; see [statistics](#statistics) | what is not a number | `null` |
| `VARIANCE`, `VARIANCE_SAMPLE`, `STDDEV`, `STDDEV_SAMPLE` | how far they lie from their mean, a double | what is not a number | `null` |
| `MIN`, `MAX` | the first and the last value in [`SORT`](#sort) order | `null` | `null` |
| `COUNT` | how many values, an integer | nothing | `0` |
| `COUNT_DISTINCT` | how many different values, an integer | nothing: `null` is one value | `0` |
| `UNIQUE` | an array of the different values, each as it first came | nothing: `null` is one value | `[]` |

Each equals the array function over the group's list: with `INTO xs = expr`,
`COUNT` is `LENGTH(xs)`, `COUNT_DISTINCT` is `LENGTH(UNIQUE(xs))` and the
others are the function of the same name. A missing field is `null`, so
`COUNT(d.lang)` is the size of the group, as `WITH COUNT INTO` is. To count
the rows that have a value, count what is not `null`:

```cgql
FOR d IN docs
  COLLECT AGGREGATE langs = COUNT_DISTINCT(d.lang), tagged = SUM(d.lang != null ? 1 : 0)
  RETURN { langs, tagged }
```

`PERCENTILE` takes the share, and the method if it is not the default, after the
value. They are one for the whole group, so each is a constant or a bind
variable:

```cgql
FOR r IN requests
  COLLECT route = r.route AGGREGATE p95 = PERCENTILE(r.ms, 95), typical = MEDIAN(r.ms)
  SORT p95 DESC
  RETURN { route, p95, typical }
```

Values are compared as `COLLECT` keys are, so `2` and `2.0` are one.
`COUNT_DISTINCT` and `UNIQUE` keep a key for each different value of a group,
and `MEDIAN` and `PERCENTILE` every number (they are exact), which counts
towards the [memory budget](#memory); no aggregate
keeps the group's rows. Any other name is refused, with the list of these.

### Grouping without a binding

`COLLECT WITH COUNT INTO n` is valid with no grouping binding — it counts the
rows reaching the clause. All of them form one group, so the clause returns
exactly one row, also when no row reaches it:

```cgql
FOR d IN docs
  FILTER d.status == "missing"
  COLLECT AGGREGATE total = SUM(d.size), largest = MAX(d.size)
  INTO rows = d._key WITH COUNT INTO n
  RETURN { n, total, largest, rows }
```

returns `[{ "n": 0, "total": 0.0, "largest": null, "rows": [] }]` when nothing
matches: the count is 0, `INTO` binds an empty array, and an aggregate is its
function over an empty array ([see above](#aggregates)). The same holds in a
subquery, which then yields `[0]` and not `[]` for a count. To keep the row
only when something matched, drop it with `FILTER n > 0`.

`RETURN` accepts any expression:

```cgql
RETURN d
RETURN d.title
RETURN { id: d._id, title: d.title }
RETURN [d._id, d.title]
```

Object projection field names must be unique after validation.

## Expressions

Supported literals:

- strings with the full JSON escape set
  (`\"`, `\\`, `\/`, `\b`, `\f`, `\n`, `\r`, `\t`, `\uXXXX`)
- numbers with required leading digits, for example `1`, `1.5`, `-1`, `1e-7`,
  `1.5E+3`. A number without a fraction and an exponent is an integer (64-bit,
  signed or unsigned) and stays one in results and stored documents; any other,
  and an integer too large for 64 bits, is a double, so `1e3` is `1000.0`. One
  too large for a double (`1e400`) is refused
- booleans: `true`, `false`
- `null`
- arrays
- objects

Supported references:

- identifiers: `d`
- paths: `d.title`, `d.metadata.source`, `` d.`first-name` ``
- elements and computed fields: `d.tags[0]`, `d["title"]`, `d[@field]`
- one part of every element: `d.lines[*].price`
- bind variables: `@category` (one token: `@ category` does not parse)

A field may also be read off a parenthesised expression or a function result,
not only off a variable:

```cgql
RETURN DOCUMENT(e._to).name
RETURN (cond ? a : b).label
```

Square brackets after any value read one part of it, chosen by an expression:

```cgql
FOR d IN documents
FILTER d.tags[0] == "ai"
RETURN { last: d.tags[-1], chosen: d[@field], total: d.lines[@i].price }
```

- An array takes a number: `0` is the first element, `-1` the last. A fraction
  is cut off.
- An object takes a string, the name of the field.
- Everything else gives `null`: an index past either end, a field that is not
  there, a string for an array, a number for an object or any index of another
  value.

`d["title"]` with a string written in the query is the path `d.title`, with the
same pushdown and index use. An index that is a number, a bind variable or
another expression is evaluated per row, after the document is read.

`[*]` after any value reads every element of an array. What follows it is applied
to each element, and the result is an array of the same length:

```cgql
FOR v, e, p IN 1..3 OUTBOUND @start relationships
FILTER "documents/b" IN p.vertices[*]._id
RETURN { ids: p.vertices[*]._id, scores: p.edges[*].confidence }
```

| Expression | Gives | The same as |
|---|---|---|
| `d.lines[*]` | the elements | `(FOR x IN d.lines RETURN x)` |
| `d.lines[*].item.name` | a field of each | `(FOR x IN d.lines RETURN x.item.name)` |
| `d.lines[*].tags[0]`, `d.pairs[*][0]` | an element of each | `(FOR x IN d.lines RETURN x.tags[0])` |
| `d.lines[*].parts[*].id` | an array for each element | an array of arrays; `FLATTEN` makes one of them |
| `(d.lines[*].name)[0]` | the first name | parentheses end what is read of each element |

- A field an element does not have is `null` in the result.
- A value that is not an array gives `[]`. A `FOR` over it, as in the
  subquery, fails unless it is `null`.
- `d.tags[*].name` is not the path `d.tags.name`. It is evaluated per row and
  no index on `tags.name` is used.
- The new array counts against the [memory budget](#memory).
- An index after it, as in `d.pairs[*][d.at]`, reads the row and not the element.
  It is computed once for all elements.
- It works wherever an expression does, also where a subquery does not: in the
  `RETURN` of a mutation and after `INTO`.
- Nothing else can stand between the brackets. For the `FILTER`, `LIMIT` and
  `RETURN` that AQL allows there write a subquery, and for `[**]` write
  `FLATTEN`.

Supported operators, from highest to lowest precedence:

| Precedence | Operators |
|------------|-----------|
| 1 | unary `-` |
| 2 | `*`, `/`, `%` |
| 3 | `+`, `-` |
| 4 | `==`, `!=`, `<`, `<=`, `>`, `>=`, `IN`, `NOT IN` |
| 5 | `NOT` |
| 6 | `AND` |
| 7 | `OR` |

A leading `NOT` covers the whole comparison after it: `NOT d.a == 1` is
`NOT (d.a == 1)`, and `NOT d.a IN @list` is `NOT (d.a IN @list)`, which can
also be written `d.a NOT IN @list`. `IN` is false when its right side is not
an array, so `NOT IN` is then true. After an operator, `NOT` applies to the
one operand that follows: `a == NOT b` is `a == (NOT b)`.

Numbers compare by exact value regardless of their JSON representation: a
stored integer `2` equals the literal `2` and `2.0`, an integer equals a
double only when the double is exactly that integer, and integers above 2^53
that round to the same double stay apart (`9007199254740993 !=
9007199254740992`). `==`, `!=`, `<`, `<=`, `>`, `>=`, `IN`, `SORT`,
`COLLECT`, `DISTINCT`, the match of `UPSERT`, `MIN`, `MAX`, `SORTED`,
`UNIQUE`, `SORTED_UNIQUE`, `INTERSECTION` and `MINUS` all follow this rule,
including inside nested arrays and objects.

Arithmetic on two integers gives an integer while the result is exact: `+`,
`-` and `*` when the result lies between -2^63 and 2^64 - 1, whether each
operand is signed or unsigned, and `/` when it also leaves no remainder
(`6 / 2` is `3`, `7 / 2` is `3.5`). So `9223372036854775809 -
9223372036854775808` is `1` and `9223372036854775807 + 1` is
`9223372036854775808`. Otherwise the operation runs on doubles, where
division by zero yields `null`. Unary `-` keeps an integer in the same
range.

`%` gives what is left over by a division, with the sign of the number before
it: `7 % 3` is `1`, `-7 % 3` is `-1`, `7 % -3` is `1` and `5.5 % 2` is `1.5`. Of
two integers it is always an exact integer; by zero it is `null`. For a result
from `0` up to `n` whatever the sign, write `((x % n) + n) % n`.

Arithmetic on `null` gives `null`: `d.price * 2` is `null` for a document
without a `price`. Use `COALESCE(d.price, 0)` where a missing number counts as
zero, in particular in an update such as `{ n: COALESCE(d.n, 0) + 1 }`, which
would otherwise store `null`. An operand that is neither a number nor `null`
fails the query, whatever the other operand is.

A unique index keys a value by its JSON spelling, so it treats `7` and `7.0`
as different values although `==` calls them equal; an equality filter
answered from an index still finds every spelling.

Comparison operators are non-associative: `a == b == c` is a parse error and
must be written with explicit parentheses or logical operators.

Parentheses override precedence:

```cgql
FILTER (d.a == 1 OR d.b == 2) AND d.c == 3
```

Function calls are parsed:

```cgql
FILTER LENGTH(d.title) > 3
```

`VECTOR_SEARCH` and `TEXT_SEARCH` are sources and cannot be called here.

## Built-in Functions

Function names are case-insensitive. Unknown function names and wrong
argument counts are rejected at validation time. Argument *types* are
lenient at execution time: a wrong type yields `null` (which is falsy in
`FILTER`).

| Function | Arity | Semantics |
|----------|-------|-----------|
| `LENGTH(v)` | 1 | string → char count; array/object → element count; else null |
| `NORMALIZE_NFC(s)` | 1 | explicit NFC text normalization; non-string → null; opaque identifiers should retain their exact form |
| `UPPER(s)` / `LOWER(s)` / `TRIM(s)` | 1 | string transforms; non-string → null |
| `CONTAINS(s, needle)` | 2 | substring test → bool |
| `STARTS_WITH(s, prefix)` | 2 | prefix test → bool |
| `SUBSTRING(s, start[, len])` | 2–3 | char-based, so not for the byte offsets of a [stored span](#byte-spans); negative arguments → null; fractions truncate toward zero; a start or length past the end, however large, clamps at the end |
| `BYTE_SPAN(s, start, end[, left[, right]])` | 3–5 | the text from byte `start` up to byte `end`, in UTF-8, with up to `left` characters before it and `right` after it; see [byte spans](#byte-spans) |
| `BYTE_LENGTH(s)` | 1 | length in UTF-8 bytes; non-string → null |
| `CONCAT(...)` | 1+ | strings/numbers/bools concatenated, numbers printed as `TO_STRING` prints them; nulls skipped; arrays/objects → null |
| `CONCAT_SEPARATOR(sep, v, ...)` | 2+ | `CONCAT` with `sep` between the values; one array after `sep` stands for its elements (`CONCAT_SEPARATOR(", ", ["a", null, "b"])` is `"a, b"`); a null leaves no separator behind, an empty string does; a `sep` that is not a string → null |
| `SPLIT(s, sep)` | 2 | array of strings; empty separator → null |
| `REVERSE(v)` | 1 | an array's elements or a string's characters, last to first; else null |
| `ABS(n)` / `FLOOR(n)` / `CEIL(n)` / `ROUND(n)` | 1 | an integer gives an integer, exact over the whole 64-bit range (`ABS(-5)` is `5`, `FLOOR(9007199254740993)` is itself); a double gives a double (`FLOOR(2.5)` is `2.0`); non-number → null; ROUND is half-away-from-zero |
| `SQRT(n)` / `EXP(n)` / `LOG(n)` / `LOG10(n)` | 1 | square root, e to the power of `n`, natural and decimal logarithm, as a double; non-number → null, and so is the root of a negative number and the logarithm of zero or less |
| `POW(base, exponent)` | 2 | of two integers an exact integer while 64 bits hold it (`POW(3, 39)`), otherwise a double (`POW(2, -1)` is `0.5`); non-number → null |
| `MIN(arr)` / `MAX(arr)` | 1 | the first and the last element in the [`SORT`](#sort) order, nulls skipped, returned as given: numbers by exact value (an integer stays an integer, `MAX([2, 2.5])` is 2.5), strings by codepoint, so ISO dates in chronological order (`MIN(["2026-02-01", "2025-12-31"])` is `"2025-12-31"`); in a list of several types, bool < number < string < array < object; of equal values the first; none → null |
| `SUM(arr)` | 1 | sum of numeric elements, as a double; integers are added exactly and the total is rounded once, so `SUM([9007199254740993, -9007199254740992])` is 1, and a total above 2^53 is the nearest double; none → 0; never a negative zero (`SUM([-0.0])` is 0) |
| `AVG(arr)` | 1 | mean of numeric elements, as a double, from the same total as `SUM`; none → null; never a negative zero |
| `MEDIAN(arr)` | 1 | the middle one of the numeric elements; see [statistics](#statistics) |
| `PERCENTILE(arr, p[, method])` | 2–3 | the number below which `p` percent of the numeric elements lie; see [statistics](#statistics) |
| `VARIANCE(arr)` / `STDDEV(arr)` | 1 | variance and standard deviation of the numeric elements; see [statistics](#statistics) |
| `VARIANCE_SAMPLE(arr)` / `STDDEV_SAMPLE(arr)` | 1 | the same of what they are a sample of; see [statistics](#statistics) |
| `RANGE(start, stop[, step])` | 2–3 | an array of numbers from `start` to `stop`, both included; see [ranges](#ranges) |
| `POSITION(arr, value[, as_index])` | 2–3 | whether an element equals `value`; with `true` the index of the first that does, from 0, and -1 for none. `SORT POSITION(["high", "low"], d.level, true)` sorts in the order of a list |
| `FIRST(arr)` / `LAST(arr)` | 1 | element or null |
| `UNIQUE(arr)` | 1 | dedupe under `==`, first occurrence kept, input order |
| `SORTED(arr)` | 1 | ascending, in the SORT clause's order (without collation); non-array → null |
| `SORTED_UNIQUE(arr)` | 1 | `SORTED` then deduped under `==` (`1` and `1.0` are one value, also inside arrays and objects), first of each tie kept |
| `SLICE(arr, start[, length])` | 2–3 | negative `start` counts from the end; negative `length` drops that many from the end; fractions truncate toward zero first (`-1.5` is `-1`, `-0.5` is `0`); out-of-range arguments, however large, clamp |
| `FLATTEN(arr[, depth])` | 1–2 | depth defaults to 1 |
| `INTERSECTION(a, b, ...)` | 2+ | values in EVERY argument, deduped, first-argument order; non-array → null |
| `MINUS(a, b, ...)` | 2+ | values in the first and in none of the others, deduped |
| `TO_NUMBER(v)` | 1 | number as-is; a string of digits that fits 64 bits → that integer, as the literal (`"42"` → `42`), so `TO_NUMBER(TO_STRING(n))` gives an integer back exactly; any other numeric string → the nearest double (`"42.0"`, `"1e3"`); bool → 1/0; otherwise **null** (not 0) |
| `TO_STRING(v)` | 1 | scalars rendered: an integer as itself, a double without a fraction below 2^53 in magnitude without `.0` (`4096.0` → `"4096"`), any other double as JSON writes it; containers → null |
| `TO_BOOL(v)` | 1 | bool as-is; number ≠ 0; non-empty string; otherwise null |
| `REGEX_TEST(s, pattern[, ci])` | 2–3 | bool; non-string or uncompilable pattern → null |
| `REGEX_REPLACE(s, pattern, repl[, ci])` | 3–4 | replaces every match; `$1` / `${name}` reference groups |
| `COALESCE(...)` / `NOT_NULL(...)` | 1+ | first non-null argument; all null → null |
| `IS_SAME_COLLECTION(collection, doc_or_id)` | 2 | does the id (or the document's `_id`) live in `collection`? non-identifier (no `/`, or an empty collection or key) → null |
| `PARSE_IDENTIFIER(doc_or_id)` | 1 | `{ collection, key }` from a `collection/key` id, split at the first `/` (a key may contain `/`); non-identifier (no `/`, or an empty collection or key) → null |
| `DOCUMENT(id_or_array)` | 1 | fetch by `collection/key`; array → array of results, positions preserved. Missing or non-identifier → null. See below |
| `HAS(obj, key)` | 2 | attribute existence → bool |
| `MERGE(obj, ...)` | 1+ | one object with the fields of all, the last value of each; shallow; one argument may be the array of the objects; see [objects](#objects) |
| `UNSET(obj, name, ...)` | 2+ | the object without the named fields; names are strings or arrays of strings |
| `KEEP(obj, name, ...)` | 2+ | the object with only the named fields; names as for `UNSET` |
| `ATTRIBUTES(obj[, without_own[, sorted]])` | 1–3 | the names of the fields, sorted; with `true` without those that start with `_`. `sorted` is accepted and changes nothing |
| `VALUES(obj[, without_own])` | 1–2 | the values of the fields, in the order of `ATTRIBUTES` |
| `ZIP(names, values)` | 2 | the object with these fields: an array of strings and an array of as many values, else null; the last value of a name that comes twice |
| `COSINE_SIMILARITY(a, b)` | 2 | cosine similarity of two numeric arrays; null on mismatch/zero norm |
| `TYPENAME(v)` | 1 | "null", "bool", "number", "string", "array", "object" |
| `NOW()` | 0 | UTC time as an RFC 3339 string, sampled once on first use and shared by all rows and lookup passes in that execution |
| `DATE_YEAR/MONTH/DAY/HOUR/MINUTE/SECOND(s)` | 1 | integer component of the moment [in UTC](#dates); accepts RFC 3339 or `YYYY-MM-DD` (four-digit year, two-digit month and day, years 0000–9999); bad input → null |
| `DATE_DAYOFWEEK(s)` | 1 | from 0 for Sunday to 6 for Saturday, in UTC |
| `DATE_TRUNC(s, unit)` | 2 | the start of the unit the moment lies in, [in UTC](#dates), as an RFC 3339 string; unit: "year", "quarter", "month", "week" (from Monday), "day", "hour", "minute", "second", "millisecond", also in the plural |
| `DATE_TIMESTAMP(s)` | 1 | unix epoch milliseconds |
| `DATE_DIFF(from, to, unit)` | 3 | signed, fractional; unit: "days", "hours", "minutes", "seconds" |
| `DATE_ADD(date, amount, unit)` | 3 | RFC 3339 string; same units as `DATE_DIFF`, so the two are inverses. Calendar units (months, years) are absent: they are not a fixed number of seconds. A fractional amount is kept to the millisecond; an amount or result outside the supported range (years 0000–9999) → null |

Arithmetic producing non-finite numbers (for example division by zero)
yields `null`.

### Statistics

`MEDIAN`, `PERCENTILE`, the variances and the standard deviations take the
numbers of an array, or of a group in [`AGGREGATE`](#aggregates), and skip
everything else, as `SUM` and `AVG` do. Without a number they are `null`.

| Of `[1, 2, 3, 10]` | Result | |
|---|---|---|
| `MEDIAN(xs)` | `2.5` | the mean of the middle two; of an odd number of values the middle one as it is |
| `PERCENTILE(xs, 75)` | `3` | the first element with at least 75 percent of the values up to it |
| `PERCENTILE(xs, 70, "interpolation")` | `6.5` | a double that may lie between two elements |
| `VARIANCE(xs)`, `STDDEV(xs)` | `12.5`, `3.5355…` | of exactly these values: the squared distances from the mean over their number |
| `VARIANCE_SAMPLE(xs)`, `STDDEV_SAMPLE(xs)` | `16.66…`, `4.0824…` | of what they are a sample of: over one less than their number, so `null` for a single value |

- The share of `PERCENTILE` is a number from 0, the least value, to 100, the
  largest. Any other share or method gives `null`. The default method is
  `"rank"`; `"interpolation"` divides the values into one more step than there
  are values, so that the first and the last step give the least and the largest.
- The result does not depend on the order of the values, but for the last digits
  of a variance.
- The variances are computed from the distances to one of the values, so they
  stay right for large numbers close to each other, such as timestamps.

### Ranges

`RANGE(1, 5)` is `[1, 2, 3, 4, 5]`. With a third argument it counts in steps of
that size: `RANGE(0, 1, 0.25)` is `[0.0, 0.25, 0.5, 0.75, 1.0]` and
`RANGE(3, 1, -1)` is `[3, 2, 1]`.

- When `start` lies past `stop` in the direction of the step, the range is
  empty. `RANGE(1, 0)` is `[]`, so `FOR i IN RANGE(1, LENGTH(d.items))` makes no
  row for an empty list.
- Without a step the ends are cut to whole numbers. With one, whole numbers stay
  integers as long as `start` and `step` are integers.
- Fractions are doubles, and no number of a range lies past `stop`. So
  `RANGE(0, 1.7, 0.1)` ends at `1.6`: 17 times 0.1 is a little more than 1.7.
  For a list that surely ends where it should, count in whole numbers:
  `(FOR i IN RANGE(0, 17) RETURN i / 10)`.
- A step of zero, or an argument that is not a number, gives `null`; so does an
  end that 64 bits do not hold, in a range without a step.
- A range counts [32 bytes a number](#memory) and is refused before it is made
  when it would pass the memory budget.

### Dates

A date function takes an RFC 3339 time with its offset, or a `YYYY-MM-DD` date,
which is the start of that day in UTC. `DATE_YEAR` to `DATE_SECOND`,
`DATE_DAYOFWEEK` and `DATE_TRUNC` read the moment in UTC, so the same moment has
the same month however it is written: `"2026-02-28T23:00:00-05:00"` is in March.

```cgql
FOR o IN orders
  COLLECT month = DATE_TRUNC(o.placed_at, "month") AGGREGATE total = SUM(o.total)
  SORT month
  RETURN { month, total }
```

- `DATE_TRUNC` gives a string such as `"2026-03-01T00:00:00+00:00"`, which other
  date functions take and which sorts in the order of time.
- For the calendar of a place with a fixed offset, shift the moment first:
  `DATE_TRUNC(DATE_ADD(d.at, 2, "hours"), "day")`.
- `DATE_ADD` keeps the offset its argument is written with.
- A moment whose year in UTC is not one of 0000–9999 has no parts: `null`.

### Mixed numeric totals

`SUM` and `AVG` use the same accumulator for arrays and grouped aggregates.
Integer inputs add exactly. Double inputs add in order using double precision.
When the double subtotal is a whole number and both it and the combined sum
fit a signed 128-bit integer, the two subtotals combine before rounding.
For example, `SUM([9007199254740992, -9007199254740992.0, 1])` is `1.0`
and the average is one third. Other mixed totals use double addition.
Rounding within the double subtotal can still discard small terms.

### DOCUMENT()

`DOCUMENT("persons/p1")` resolves a document by its full identifier. It is the
way to read across a **heterogeneous edge collection** — one whose `_to` points
into more than one collection — because no single `FOR` can range over them:

```cgql
FOR e IN contract_party
LET party = DOCUMENT(e._to)
RETURN {
  kind:  IS_SAME_COLLECTION("persons", e._to) ? "person" : "organization",
  label: COALESCE(party.full_name, party.name)
}
```

In read queries it works in expression positions such as `LET`, `FILTER`,
`SORT`, `COLLECT`, and `RETURN`, and accepts an array of ids, returning results
in the same order. Queries containing a mutation reject `DOCUMENT()` during
validation, including calls in nested read subqueries and mutation `RETURN`.
See [Mutations](#mutations) for the current limitation.

An absent document (`Ok(None)` from the backend) returns `null`. Non-string
values and strings without a collection/key separator also return `null`
without a backend lookup. Backend errors abort the whole query, including
array lookups and `EXPLAIN ANALYZE`; they never become successful null values
or partial result rows. Public HTTP query routes and uncaught Lua
`graph.query()` errors return 403 for forbidden access, 503 for backend
connection failures, and 500 for other backend execution failures. A Lua
script may catch the error with `pcall`, which gives it the same `code` as the
HTTP answer has, and handle it; ordinary script error text cannot impersonate a typed backend failure. Plain `EXPLAIN` remains
inert.

Two behaviours follow from how it executes, and are worth knowing:

- **Fetches are grouped, not per row.** Row evaluation is synchronous, so a
  query runs, records the ids it could not resolve, fetches those together,
  and runs again with them available. Each distinct id costs one lookup for
  the whole query regardless of how many rows ask for it. The lookups of one
  round go to the backend concurrently, at most eight in flight, and so do
  its correlated traversals; each lookup is charged to the source-row budget
  before it is sent. Each lookup and traversal checks the wall-clock budget
  and the query's cancellation as it is sent, so once the budget has passed
  or the query is cancelled, also by a read of the same round, no further
  one starts. Reads are
  side-effect free, so the repeat is safe. A fetched document is kept for
  the rest of the query and counts against the memory budget once, when it
  arrives.
- **Nesting resolves level by level.** `DOCUMENT(DOCUMENT(x)._id)` resolves,
  because a later round sees the ids the earlier one produced. A query may
  take one round per `DOCUMENT()` call and correlated traversal it contains,
  plus one: a chain of dependent reads is never longer than the number of
  reads in the query, so every query settles within that, however deeply it
  nests. Each round runs the query again; any wall-clock budget spans all
  rounds.
- **Only the settled values decide an error.** Until its document is
  fetched, a read stands as `null` for its round, so `DOCUMENT(id).n + 1`,
  a non-boolean `FILTER` or a `FOR` source that is not an array, built on
  that placeholder (`FOR y IN (DOCUMENT(id).n == 7 ? [1] : 42)`), does not
  fail the query; the round is run again with the document. A type error
  that remains once every read is fetched (a string in arithmetic, a `FOR`
  source that is still a scalar) still fails, as do the query's budgets. A
  document that does not exist reads as `null`, so arithmetic on it is `null`.

A traversal start that names no variable (a literal, a bind variable or an
expression of those) is evaluated once before the query runs, so `DOCUMENT()` is
not available in it: give such a start as an id. Validation refuses a
`DOCUMENT()` call there with `DOCUMENT() is not supported in a traversal start
that reads no variable: pass the start id, or bind the document with LET and
start from that variable`. With a [target](#shortest-path-between-two-documents)
the rule is about both ends together, and the message names both. A start that
reads a variable bound above it is
correlated, resolved per row, and may use `DOCUMENT()`, as in
`FOR o IN 1..1 OUTBOUND DOCUMENT(p.owner)._id manages` or
`LET g = DOCUMENT("growers/g1") FOR o IN 1..1 OUTBOUND g._id manages`.
An uncorrelated start that is not a string, whether written as a literal or
passed as a bind variable, fails with `traversal start must be a document id
string, got <kind>` (`a number`, `a boolean`, `null`, `an array` or
`an object`). A correlated start that is not a string for some row yields no
rows for that row.

## Bind Variables

Bind variables start with `@` followed by an identifier:

```cgql
@category
@embedding
@min_confidence
```

Bind variable names are collected into the parsed AST in sorted unique order.

Execution matches provided bind variables against the declared set strictly and
eagerly, before any storage access: a missing bind variable fails with
`missing bind variables: <names>`, and an extra one fails with
`unexpected bind variables: <names>`.

## Unicode Semantics

Strings are Unicode throughout. `LENGTH` and `SUBSTRING` operate on
characters (codepoints), never bytes; `UPPER`/`LOWER` use full Unicode case
mapping (`UPPER("straße")` is `"STRASSE"`). Only `BYTE_SPAN` and
`BYTE_LENGTH` count bytes.

- **Collation**: `SORT` orders strings by codepoint by default; append
  `COLLATE "de"` (any BCP-47 locale) to a SORT clause for locale-aware
  comparison of its string keys (ICU4X). Invalid locales are rejected at
  validation time.
- **Exact identity**: literals decode JSON escapes without normalization;
  bind variables and stored caller-owned strings retain the same exact Unicode
  representation. Composed `é` (U+00E9) and decomposed `e`+U+0301 compare unequal
  and can name different documents. This applies to `DOCUMENT()` literals,
  endpoint predicates, model names, and nested payloads.
- **Explicit text normalization**: `NORMALIZE_NFC(s)` produces NFC for a string
  and null for other inputs. Use `NORMALIZE_NFC(d.title) == NORMALIZE_NFC(@title)`
  when canonical text comparison is intended. Do not normalize opaque handles
  to choose a target. This supersedes implicit literal/write normalization;
  existing data is not migrated. Construction evidence still uses its explicit
  NFC boundary before hashes and byte spans.

### Byte spans

A fact that [construction](../dataops/04-semantic-neurons.md) (Enterprise) built
stores where its evidence is as UTF-8 byte offsets, `trigger_start` and
`trigger_end`, into the text of its chunk as stored, which is NFC, not into the
file it came from. `BYTE_SPAN` takes both as they are.
In a text with letters outside ASCII, `SUBSTRING` would return other words
without an error. With `@text` "Zoë Müller is chief medical officer of the
group":

```cgql
RETURN {
  evidence: BYTE_SPAN(@text, 16, 37),
  passage: BYTE_SPAN(@text, 16, 37, 3, 7),
  wrong: SUBSTRING(@text, 16, 21)
}
```

returns `"chief medical officer"`, `"is chief medical officer of the"` and
`"ief medical officer o"`.

- The end is an offset, not a length, and is not part of the text returned.
- `left` and `right` add context, counted in characters, and stop at the ends of
  the text. `left` alone is for both sides. An offset moved by hand, such as
  `start - 40`, can fall inside a letter; the context never does.
- An offset inside a character or past the end, an end before the start, and an
  argument that is not a whole number of zero or more give `null`.

[Reading the evidence of a fact](../dataops/04-semantic-neurons.md#read-the-evidence-of-a-fact)
has the query from a fact to its text.

### Objects

`MERGE`, `UNSET` and `KEEP` make an object out of others, so a query can return
or store a document with one field more or fewer without listing the rest. With
`p` being `{ name: "Ada", old: 1, meta: { x: 1, y: 2 } }`:

| Expression | Result |
|---|---|
| `MERGE(p, { old: 2, z: 3 })` | `{ name: "Ada", old: 2, meta: { x: 1, y: 2 }, z: 3 }` |
| `MERGE(p, { meta: { x: 9 } })` | `{ name: "Ada", old: 1, meta: { x: 9 } }` |
| `MERGE(p, { meta: MERGE(p.meta, { x: 9 }) })` | `{ name: "Ada", old: 1, meta: { x: 9, y: 2 } }` |
| `UNSET(p, "old", "meta")` | `{ name: "Ada" }` |
| `KEEP(p, "name", "zz")` | `{ name: "Ada" }` |

- `MERGE` is shallow, as `UPDATE` is: an object inside a field is replaced
  whole. A null is a value like any other and does not remove the field.
- A name is a field of the object itself, not a path: `"meta.x"` names a field
  spelled with a dot. A name the object does not have is ignored.
- An argument that is not an object where one is expected gives `null`, a null
  or missing one too, and so does a name that is not a string.
  `MERGE(p, p.extra)` is null for a document without `extra`; write
  `MERGE(p, COALESCE(p.extra, {}))` if it may be missing.
- A document read by a query carries `_vector` in place of its `embedding`
  (see [the HTTP reference](http-api.md)), so the field to leave out is
  `_vector`.

[Removing a field](#mutations) from a stored document is a `REPLACE` with
`UNSET`.

## Null Semantics

Accessing a missing attribute path on a document yields `null` rather than an
error. Only an out-of-scope root identifier is an error, and validation rejects
that before execution.

`null` is falsy in every boolean context: a filter expression evaluating to
`null` excludes the row, `NOT null` is `true`, and `null` behaves as `false`
as an `AND`/`OR` operand. Any filter result other than `true`, `false`, or `null` is a
type error. Comparisons other than `==`/`!=` between values of different types
(including `null`) evaluate to `false`.

## Execution Budgets

Four budgets bound a query's cost. Exceeding one fails the query with a
deterministic error and no partial result. Over HTTP the answer is 422 with
`code: "query_budget_exceeded"` and the fields `budget` (`source_rows`,
`intermediate_rows`, `memory` or `time`), `limit` and `unit`; see
[HTTP statuses of a query](http-api.md#statuses-of-a-cgql-query).

| Budget | Server setting | Default | Counts |
|---|---|---|---|
| Source rows | `COGNIGRAPH_CGQL_MAX_SOURCE_ROWS` | unlimited | Rows materialized from sources; units below |
| Intermediate rows | `COGNIGRAPH_CGQL_MAX_INTERMEDIATE_ROWS` | 100,000,000 | Rows every `FOR` produces and rows `COLLECT` and `SORT` read |
| Memory | `COGNIGRAPH_CGQL_MAX_MEMORY_BYTES` | 1,073,741,824 (1 GiB) | Approximate bytes of what the query fetches, builds and keeps |
| Time | `COGNIGRAPH_CGQL_TIME_BUDGET_MS` | nine tenths of the request timeout | Wall-clock time of the execution, from when the query starts to run |

`0` switches a budget off. The settings apply to both HTTP query routes and
to Lua `graph.query()`.

The time budget is checked per row in every stage: scans, joins, `LET`,
`FILTER`, `COLLECT`, `SORT`, projection and mutation loops. A sort of more
than 16,384 rows is done in runs and merges so that it can stop as well.
A single built-in function call is not interrupted: the budget is checked
between rows, not inside a call. Nor is a source read in progress, but none
starts after the budget is spent: it is checked before each scan, each
traversal and each `VECTOR_SEARCH` or `TEXT_SEARCH`, in subqueries too, so a query whose
parsing and planning used up the budget starts no read, and a query that
runs out of time during one read stops there instead of starting the next. Each built-in takes time about linear in the size of
its arguments, or of its result for `RANGE` and `CONCAT_SEPARATOR`, except
`SORTED` and `SORTED_UNIQUE` (n log n comparisons) and
`REGEX_TEST` and `REGEX_REPLACE` (pattern size times text length), so one
call on arguments inside the memory budget ends in time set by their size.
`UNIQUE`, `INTERSECTION` and `MINUS` hash their values to get there.
Unset, the budget is nine tenths of `COGNIGRAPH_REQUEST_TIMEOUT_SECS`
(27 seconds by default), so that the query's own 422 arrives before the
request timeout's 408.

### Concurrency and cancellation

Over HTTP a query does not run on the server's async workers. Each one is
handed to a separate thread, and at most
`COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES` run at once (default: the number of
CPUs). A query beyond that waits for a slot. Lua scripts take their
slots from the same number, one for a script and the queries it runs.

Waiting does not use the time budget, but the request timeout counts from the
arrival of the request. So that no query is stored and then answered with 408:

- A query that has no slot after nine tenths of the request timeout is not run.
  It gets 429 with `capacity_exceeded` and `Retry-After`.
- One that starts late, after a wait or because its request was slow to arrive,
  may run until 95 % of the request timeout have passed. With the default
  settings a delay of up to 1.5 seconds changes nothing. If the time is not
  enough, the answer is 429 as well, as long as the query has not begun to
  write, and otherwise 422 with the shorter `limit`.
- The time is checked right before every document is written, after what the
  row itself reads, such as the search of an `UPSERT`.

With a time budget that is off, or is longer than 95 % of the request timeout by
itself, a query that has started runs until the request ends. Its last
write can then be stored although the answer is 408.

A query that needs more than its whole budget also gets 429 when it starts late,
so limit how often a client repeats it. Without a delay it gets 422.

A query stops when the request that asked for it goes away, because the
client disconnected or the request timed out. It reads that signal where it
reads the time budget, so it ends at its next check, also when the time
budget is off. A mutation that is stopped keeps the documents it had already
written, as with any budget.

The limit also bounds what running queries and scripts can hold at once: about
twice the number of concurrent queries times the memory budget. A query is counted by
what it builds and keeps, and its answer is written as text before the rows are
gone. A script can hold more than a query, because the budget applies on its own
to the script's Lua values, to each value it hands over and to the query it is
running.

An answer no longer needs a slot while it is sent. When clients have yet to take
answers of as much text as all slots together may hold, further queries and
scripts wait, as they do for a slot, until enough of it is sent. The server logs
`a query waits` with the two numbers. Everything together stays within about
three times the number of concurrent queries times the memory budget. See the
[capacity notes](../operations/running.md#capacity-notes) for how much memory to
plan.

### Intermediate rows

One counter covers the whole query, subqueries and retried passes included.
A `FOR` is charged the rows it produces, and a join is charged before it is
built: the second `FOR` of `FOR a IN c FOR b IN c` is charged
`rows(a) x rows(b)` and refused if that exceeds the budget, without
allocating the product. `COLLECT` and `SORT` are charged the rows they read.
A filter that the scan applies itself leaves only the rows that passed.

A join `FILTER a.x == b.y` is served from a hash index whatever type the key
has, and is charged for the rows that match. A missing field joins as `null`,
as `==` compares it, so rows without the field match each other.

`x IN list` costs the same per row however long the list is when the list
is a bind variable (`IN @ids`), an array of literals, or a variable bound to
a subquery that does not read the row (the semi-join
`LET allowed = (FOR …) FOR u IN users FILTER u.role IN allowed`): the query
builds a hash set from it once. Any other list, such as an attribute of the
row, is compared element by element. `REGEX_TEST` and `REGEX_REPLACE`
compile a pattern once and reuse the compiled pattern for every row.

### Memory

The budget counts an estimate of the memory a query builds, modelled on how
the engine holds JSON. It is not an allocator measurement.

| Item | Estimated bytes |
|---|---|
| Any value | 32 |
| String | 16 more, plus its length |
| Array | 16 more, plus its elements |
| Object | 640 per six fields (rounded up), plus 16 and the key's length per field, plus what each field's value holds beyond its 32 bytes |
| Row variable | 160, plus 16 and the name's length, plus what the value holds beyond its 32 bytes |

A small object costs about 700 bytes however few fields it has, because its
field map is allocated a node at a time.

- Kept until the query ends: what each scan, vector search and traversal
  fetched (a correlated traversal once per distinct start, however many rows
  or passes ask for it, and only the variables the query names), each document
  `DOCUMENT()` fetched (each distinct id once, in the same way), each `LET`
  value, each row a join
  produces (its variables: the outer row's values and the document the
  inner `FOR` binds, or the vertex, edge and path of a traversal, are shared
  with it, not copied, so a large document on
  either side is counted once, where it was fetched, however many rows it
  joins), what `COLLECT` keeps per group (its keys, one running value per
  aggregate, the different values of `UNIQUE`, and the values `INTO`
  captures), and each result, a mutation's
  `RETURN` values included. A `LET` whose subquery does not read the row,
  such as `LET allowed = (FOR r IN roles RETURN r._key)`, is held once and
  shared by every row, so it is counted once however many rows follow it.
- Kept for the duration of the step: `SORT` keys, the documents an
  `UPSERT` search reads, by `_key` or by a scan (a search over the budget
  fails before its own row is written, and earlier rows stay written), the
  rows a subquery
  builds, which are returned when the subquery finishes, the keys by which
  `COUNT_DISTINCT` and `UNIQUE` tell values apart, the numbers of `MEDIAN`
  and `PERCENTILE` in `AGGREGATE` (32 bytes each), and the rows of a
  pass that is repeated to resolve `DOCUMENT()` or a correlated traversal.
- Kept for one row of a mutation, whichever kind it is, and only when
  `RETURN` uses them: `OLD`, the stored document, until the row is done, and
  `NEW`, until the row is written. The reservation for an update covers the
  stored document with its patch applied. For each of `_key` and `_id` it
  uses the larger of the stored and proposed values because Native retains
  the stored identity. Inserts and replacements reserve the supplied object.
  The same rules apply to the corresponding branches of `UPSERT`.
  If the reservation fails, the current row has yet to be written. Earlier
  rows stay committed.
- After the write, `RETURN` pays for the value it copies. Even a direct
  `RETURN NEW` can exceed the budget here. For example, with 750 bytes,
  `INSERT {_key:"a"} INTO m RETURN NEW._key` fits, while returning the whole
  `NEW` from the same insert on a fresh Native store includes `_id`,
  `created_at` and `updated_at` and can fail after storing `m/a`. Check the
  row before retrying a mutation that reports a projection error.
- While one expression is evaluated, every variable, attribute, bind
  parameter and string literal it reads and every function result counts
  towards the same limit, before the value is copied. That is what stops
  `CONCAT(a, a, a, …)` chains and nested array literals. `RANGE`, `SPLIT`,
  `CONCAT_SEPARATOR` and `REGEX_REPLACE`, whose results can be far larger than
  their arguments, stop before the oversized value exists; with the budget
  switched off, each of their results may still take at most 1 GiB. The list on
  the right of `IN` is read where it is, not copied, and is not counted.

The documents a scan fetches are counted when they arrive, whether the
query keeps them or filters them out afterwards, so a large collection read
in full stops at the budget even when the result is small. A filter the
scan applies itself, and the fields the query reads (projection), reduce
what arrives. Returning a document counts the copy as well:
`FOR d IN c RETURN d` counts every document twice.

`SORT` followed by `LIMIT` picks the rows the limit keeps and sorts only
those; the others are dropped before the sort.

### Source rows

The row cap uses one counter across initial materialization, backend resolution,
query-head and deferred-tail passes, and nested plans. Its units are:

- Collection-scan, vector-search, and static-traversal rows count when
  materialized. Reusing these cached sites does not count as another fetch.
  With a cap set, a collection scan asks the backend for no more than the
  rows the cap has left plus one, so a scan over the cap fails after
  fetching that many, not the whole collection.
- Each `UPSERT` search counts once, found or not, plus any further candidate
  it reads (only when a search field is `null`). Like a scan, such a search
  asks for no more candidates than the cap has left plus one. A search over
  the cap fails before its own row is written. Rows the statement wrote
  before it stay written, because each row
  [commits on its own](#mutations): with a cap of 3 and two candidates to
  read (the two array elements count as well), `FOR k IN ["a", "b"] UPSERT {f: null} …` fails at its first row and
  changes nothing, and with a cap of 5 it fails at its second with the first
  written.
- Each distinct backend `DOCUMENT()` lookup counts once, including a missing
  document. Duplicate IDs share the lookup. Non-string values and strings
  without a collection/key separator cause no backend lookup and cost no
  lookup unit. The charge happens before sending the lookup.
- A correlated traversal counts its fetched paths once per distinct
  site/start pair, plus the paths expanded into rows on every execution pass.
- Array/variable source expansion counts its elements on every pass, including
  nested plans. Work performed during an unresolved speculative pass remains
  charged, even though its intermediate results are discarded.

`EXPLAIN ANALYZE` follows these same backend budget rules. Configured limits may
reject dynamic queries that previously passed because each phase received a
fresh allowance. Source-row units describe fetched data and runtime source
expansions, not every intermediate join row or a bound on backend scan effort.

Lua `graph.query()` applies the same source-row, intermediate-row and memory
caps in read-only and writable modes, each per query. For Lua, the configured time allowance is shared across one script's
execution and all graph callbacks; another query does not renew it. Parsing
and planning consume the remaining allowance. A script that is cancelled
stops a running `graph.query()` at its next deadline check. Other backend
calls are cooperative: a synchronous operation must return before the script
stops, and completed writes are not rolled back.

## Query Text Limits

Query text is checked before it is parsed, on every surface (both HTTP query
routes, `EXPLAIN` and Lua `graph.query()`). Text beyond a limit is refused
with a parse error and HTTP 400.

| Limit | Value | What counts |
|---|---|---|
| Length | 262,144 bytes | The query text. Bind-variable values are separate. |
| Nesting | 32 | Open `(`, `[` and `{`, plus the `?` of each unfinished conditional and each prefix `NOT` or `-` in a row. |
| Depth | 256 | Nesting, plus the binary operators (`+ - * /`, comparisons, `AND`, `OR`, `IN`) and the field accesses chained at each level. |

A comma or a clause keyword ends a chain, so wide queries are fine: a
5,000-element array literal, hundreds of `LET` clauses or a 500-field object
do not count as deep. The same holds inside a subquery: each of its clauses
is counted on its own, and the subquery as a whole is one operand of the
expression it stands in. A long `a == 1 OR a == 2 OR …` chain does count;
pass the values as a bind variable and test them with `IN`.

Clause and operator keywords are reserved and cannot name a variable, or a
collection outside [backticks](#names):
`AGGREGATE`, `ANALYZE`, `AND`, `ANY`, `ASC`, `COLLATE`, `COLLECT`,
`COUNT`, `DESC`, `DISTINCT`, `EXPLAIN`, `FALSE`, `FILTER`, `FOR`, `IN`,
`INBOUND`, `INTO`, `LET`, `LIMIT`, `NOT`, `NULL`, `OR`, `OUTBOUND`,
`RETURN`, `SORT`, `TRUE`, `VECTOR_SEARCH` and `WITH`, in any case. The
mutation keywords (`INSERT`, `UPDATE`, `REPLACE`, `REMOVE`, `UPSERT`) are
valid names. Where an operand is expected such a name is read as one: in
`LET insert = 1 RETURN insert + insert`, neither `insert` after `RETURN`
starts a clause or ends the chain.

A path such as `d.address.city` is one step however many names it has. A
field access on anything else (`FIRST(xs).a.b`, `{a: 1}.a`, `@doc.a`) is one
level each, and so is each `[index]` and each `[*]`.

### Value nesting

A query reads no value nested deeper than 256 arrays and objects (`1` is 0,
`[1]` is 1). The check runs when a variable, a bind variable or a
`DOCUMENT()` result is read, so it covers values the query built in earlier
clauses as well as values passed in. The query fails with HTTP 400 and
"value nesting exceeds the limit of 256". Reading a shallow field of a
deeper value is fine. Stored documents nest at most 100 levels.

The limits exist because the parser and every later pass recurse over the
expression tree and over values. They are sized from measured stack use.

## Parse Errors

A parse error names the position (line and column, from 1), the text found
there, what could stand in its place and, where one is near enough, the word
that was probably meant:

```text
parse error at line 1, column 16: unexpected `FLITER`: expected an operator, FOR, LET, FILTER, COLLECT, SORT, LIMIT, RETURN, INSERT, UPDATE, REPLACE, REMOVE or UPSERT; did you mean `FILTER`?
```

A suggestion is also made for the operators of other languages (`=`, `&&`,
`||`, `!`), for a string between single quotes and for a misspelt function
name (`` unknown function `LENGHT`; did you mean `LENGTH`? ``). The form
`parse error at line L, column C: <message>` is stable; the message is written
for people and may change.

## Comments

Line comments are supported:

```cgql
// only published documents
FILTER d.published == true
```

## Semantic Validation

The validator checks:

- referenced root identifiers are in scope, and a `FILTER` or `LET` reads only
  variables bound above it
- variables are declared once, and traversal variables are distinct
- variable names do not use reserved words
- object projection fields are unique
- every function name is known and called with an accepted number of
  arguments; `VECTOR_SEARCH` and `TEXT_SEARCH` are not used as functions
- `LIMIT` is greater than zero and at most 10,000; a `LIMIT`
  bind variable is checked before execution to be a non-negative integer
- traversal depth is at most 10, or 100 with a target; a traversal start or
  target is not a literal that could never be an id, and does not call
  `DOCUMENT()` when neither of them reads a variable
- a traversal lists each [edge collection](#several-edge-collections) once
- a [traversal option](#traversal-options) is known, given once, and a literal
  of its kind or a bind variable; a bound value is checked before the traversal
- vector search input is a bind variable or numeric array literal; a text
  search has a string query and an array of field names, each a literal or a
  bind variable; and either search has its number of arguments and is the first
  `FOR` of the outermost query
- a [search option](#search-options) is known, given once, and of its kind; a
  bound value is checked before the search
- subqueries are `LET` values (expression-position subqueries are rewritten
  into `LET`s first) and nest no deeper than 4 levels
- `COLLATE` names a valid locale
- after a `COLLECT` no expression, and no `FOR` source, names a variable bound
  before it
- `AGGREGATE` names one of its [functions](#aggregates)
- mutation rules: no `COLLECT` with a mutation, an `UPSERT` search names a
  field, a mutation query contains no `DOCUMENT()` and no correlated traversal
  start, and `EXPLAIN ANALYZE` is refused for a mutation

## Logical Planning

The non-executing planner validates a parsed query and converts it into a
logical plan. A logical plan contains:

- the body: an ordered list of operations executed as written — `FOR` over a
  collection scan, vector search, traversal, array variable or array
  expression; `LET`; `LET` subqueries, planned in advance and marked
  correlated or not; `FILTER`; and at most one `COLLECT`
- optional `SORT` and `LIMIT`, and whether `RETURN` is `DISTINCT`
- an optional mutation clause
- the projection from `RETURN` (optional in a mutation query)
- the `EXPLAIN` and `EXPLAIN ANALYZE` flags, the sorted unique bind variable
  names and the `LIMIT` ceiling
- where the body's tail begins when its operations only feed the projection;
  those run after `SORT` and `LIMIT`, on the surviving rows

Planning does not evaluate expressions, access storage or translate CGQL into
another query language. Choices that depend on the data — index lookups,
hashed joins and pushdown — are made by the executor and reported by
[EXPLAIN](#explain).

## In-Memory Test Execution

The `cognigraph-query` crate includes an in-memory executor for correctness
testing. It is not a production storage backend.

The executor supports the same language semantics exercised by the
file-driven dual-engine corpus, including:

- collection scans over named in-memory collections
- filters
- sorting
- limit/offset
- object and array projections
- bind variables
- the full built-in function registry and expression semantics
- vector search over document `embedding` arrays using cosine similarity
- traversal over one or several edge collections with `_from` and `_to` fields
- LET bindings and subqueries, multiple FOR sources, COLLECT/AGGREGATE/INTO,
  DISTINCT, and EXPLAIN/EXPLAIN ANALYZE of reads

It is read-only. `parse_and_execute` and `execute_plan` take an
`InMemoryDataset` and no query mode; a mutation fails with
`ExecutionError::MutationUnsupported` and the dataset is unchanged. Plain
`EXPLAIN` of a mutation returns its plan, since it runs nothing, and
`EXPLAIN ANALYZE` of one is refused by validation. Mutations run only against
a `GraphBackend`, through `parse_and_execute_backend_with_mode` (or its
`_with_options` and `_controlled` forms) with `QueryMode::ReadWrite`; to
check one in a test, use a `NativeBackend::new()`, which keeps its data in
memory. `parse_and_execute_backend` is read-only and refuses a mutation with
`ExecutionError::MutationNotAllowed`.

| Query | In-memory dataset | Backend, `ReadOnly` | Backend, `ReadWrite` |
|---|---|---|---|
| `FOR d IN c RETURN d._key` | rows | rows | rows |
| `INSERT {_key: "a"} INTO c RETURN NEW._key` | `MutationUnsupported` | `MutationNotAllowed` | writes, returns `"a"` |
| `EXPLAIN INSERT {_key: "a"} INTO c` | plan | plan | plan |

The executor is the correctness reference used to keep native backend
execution byte-identical for the shared corpus; it is not a storage engine.

## GraphBackend Execution

CGQL can also execute against any `GraphBackend` implementation through the
query crate's backend executor. This path maps logical sources to backend trait
calls:

- collection scan -> `list_documents`, `list_documents_projected`, or
  `list_documents_filtered` as the plan permits
- vector search -> `vector_search`
- text search -> `text_search`
- traversal -> `traverse`

Sorting, residual filters, limits, and projections are evaluated by the CGQL
layer after the backend source operation returns rows. Projection, supported
filter conjuncts, scan limits, vector thresholds, traversal options and
exact-depth-1 traversal confidence can be pushed into backend capabilities; the detailed semantic
guards are in the Pushdown section below.

Lua uses one query entry point: `graph.query(query, bind_vars)` executes parsed
CGQL on Native storage. `graph.query_language` reports `cgql`. Query text is
parsed under the caller's read/write permissions and execution budget; there is
no opaque query passthrough. Bind variables follow the
[rules for Lua tables](../architecture/lua.md#tables-and-null): `{}` is an empty
list, `graph.object()` an empty object, and `graph.null` a `null`, which a
plain `nil` cannot bind. The [parameters of a script](../examples/lua-scripting.md#parameters)
can be passed on as bind variables as they are.

## Mutations

Unique constraints declared on a document collection
(`POST /api/collections/{name}/indexes`) apply to `INSERT`, `UPDATE`,
`REPLACE` and `UPSERT`: a violating statement fails with a conflict that the
HTTP routes return as 409 with `code: "unique_violation"`, and a duplicate
`_key` is likewise 409. Atomicity of a multi-row mutation is still per
document; rows before the failing one remain applied.

CGQL supports data modification, executed only in read-write mode
(`QueryMode::ReadWrite`; the `POST /api/query` endpoint, gated by
`COGNIGRAPH_CGQL_MUTATIONS_ENABLED`). `/api/search/query` always parses CGQL in
read-only mode, whether `language` is omitted or explicitly `cgql`. Lua
`graph.query()` is read-only without auth and is lifted to CGQL mutation mode
only for callers with the write scope. With authentication disabled, Lua remains
read-only. Every query enforces the system-collection boundary.

```cgql
INSERT { title: "New" } INTO documents RETURN NEW
UPDATE "key" WITH { reviewed: true } IN documents RETURN { old: OLD, new: NEW }
REPLACE "key" WITH { title: "Rewritten" } IN documents
REMOVE "key" IN documents RETURN OLD
FOR d IN documents FILTER d.stale == true REMOVE d._key IN documents
```

- **UPDATE merges (partial update); REPLACE swaps the whole document.** The
  merge is shallow, and a null in it is stored as a null. For one level more,
  merge the field in the query. `MERGE` with a field that is missing or holds
  something else than an object is null, and the null would be stored. Say what
  a missing field starts from, and filter if it can hold something else:

  ```cgql
  FOR p IN people
  UPDATE p._key WITH { meta: MERGE(COALESCE(p.meta, {}), { x: 9 }) } IN people
  ```
- **To remove a field, replace the document with itself without it**:

  ```cgql
  FOR p IN people
  FILTER HAS(p, "old")
  REPLACE p._key WITH UNSET(p, "old") IN people
  ```

  Everything else stays, `created_at`, the stored embedding and the ends of an
  edge included; `updated_at` is new. `UNSET(p, "_vector")` removes the
  embedding. A change that another client makes to the document in between
  [is kept](#documents-that-others-change). A field inside a field goes with an
  `UPDATE` of the documents that have it:

  ```cgql
  FOR p IN people
  FILTER HAS(p.meta, "old")
  UPDATE p._key WITH { meta: UNSET(p.meta, "old") } IN people
  ```
- `UPSERT search INSERT doc UPDATE merge IN collection`: the search object
  selects a candidate by `_key` when present, then checks every search field.
  Otherwise it selects the first document (key order) whose fields all equal
  the search fields. Both paths use numeric-aware equality; an absent field
  does not match an explicit null. The search object must name at least one
  field: `UPSERT {}` is a validation error, and an empty object from a bind
  variable fails the statement before it writes.
  Found → partial UPDATE merge (`OLD` = prior document); absent → the
  INSERT document is created as-is (`OLD` = null).
- An `UPSERT` without `_key` passes its search fields to the storage scan,
  which reads only matching documents and stops at the first; a unique index
  on a search field turns it into a lookup. A field searched for `null` is
  checked after the scan, so such a search reads every document matching its
  other fields.
- The search and the write are separate steps. Two statements running at
  the same time with the same search can both find nothing and both insert.
  With `_key` in the search and in the new document, or with a unique index on
  a search field, the second one finds the document of the first and updates
  it.
- `OLD` and `NEW` are read only when the statement's `RETURN` uses them; a
  mutation without `RETURN` issues only its writes (and an `UPSERT` its
  search). Under a [memory budget](#memory), an `UPDATE` whose `RETURN` uses
  `NEW` reads the stored document first, to know how large `NEW` will be.
- `NEW` is the document that the statement stored, also when another client
  changes or deletes it before the statement answers.
- `RETURN DISTINCT` returns each distinct projected value once, in the order
  it first occurred, as for a read; the statement still writes every row.
- Keys accept a plain `_key` or a full `collection/key` id of the mutation's
  own collection. An id is split once from the left, as `PARSE_IDENTIFIER`
  does. An id that names another collection is an error (HTTP 400), so
  `REMOVE e._to IN persons` fails when `_to` is `organizations/42` instead of
  deleting `persons/42`. A key that itself contains `/` must be given as a
  full id: `REMOVE "docs/a/b" IN docs` targets key `a/b`. In a multi-row
  mutation the rows before the failing one remain applied.
- `NEW` and `OLD` are in scope only in a mutation's `RETURN`; `OLD` is null
  for INSERT, `NEW` is null for REMOVE.
- Mutation operands are additive expressions (parenthesize to use
  comparison operators inside them).
- Mutations cannot be combined with `COLLECT`; one mutation per query.
- **Read subqueries may supply mutation inputs through the body.** A mutation
  keeps one optional top-level `FOR`, followed by its `LET`/`FILTER` clauses.
  Its `FOR` source may be a read subquery, or a body `LET` may compute one for
  the mutation payload. See the checked [FOR-source](../../crates/cognigraph-query/tests/corpus/parse_ok/sq_mutation_for.cgql)
  and [LET-input](../../crates/cognigraph-query/tests/corpus/parse_ok/sq_mutation_let.cgql)
  forms. Inline subqueries in mutation selectors/payloads are not lifted;
  compute the value in the body and reference its variable instead. Subqueries
  contain only reads; no mutation can occur inside them. The dynamic-read
  restriction below still applies throughout the enclosing mutation.
- **Dynamic backend reads are rejected before execution.** A mutation
  query cannot contain `DOCUMENT()` or a traversal whose start or target
  references a row variable. The restriction covers its source, filters, LETs, nested read
  subqueries, selectors, payloads, UPSERT branches, and `OLD`/`NEW` return
  expressions, including unused branches and `EXPLAIN`. Validation returns
  `DOCUMENT() is not supported in mutation queries`,
  `correlated traversal starts are not supported in mutation queries` or
  `a traversal target that reads a variable is not supported in mutation queries`
  before materialization or any write. Direct `OLD`/`NEW` access, ordinary
  subqueries, and traversals whose start and target are literals or bind
  variables remain supported.
  Read the required document separately and pass the value as a mutation bind
  variable when appropriate; separate queries do not guarantee a shared
  transactional snapshot. No committed mutation is replayed to resolve reads.
- **CGQL bulk-mutation atomicity is per document**: a FOR-driven mutation that
  fails midway leaves earlier operations applied. Each row is written and
  committed on its own, so a row sees what the rows before it wrote (an
  `UPSERT` finds a document an earlier row inserted). A row's `RETURN` value is
  computed after the row is written, so a value that fails (over the memory
  budget, or an error) stops the statement with that row written. On a persistent
  native store the rows of one statement do not each wait for the disk: they
  are made durable together, with one sync when the statement ends, also when
  it fails. If the server stops before that sync, the statement's rows are
  lost together; it had not answered. For explicitly atomic groups
  of heterogeneous writes, use `GraphBackend::execute_batch`, `POST /api/batch`,
  or `graph.batch`; the native backend commits the whole group in one redb
  transaction.

### Documents that others change

A mutation reads its documents, computes each row and writes it. If another
client changes or deletes the document of a row in between, the row is not
written over that change. It is computed again from the current documents, with
its `FILTER`s and `LET`s, and then written. Counters, claims and edits of a
whole document therefore need no lock and no retry in the client:

```cgql
FOR d IN counters
FILTER d._key == @key
UPDATE d._key WITH { n: d.n + 1 } IN counters
RETURN NEW.n
```

```cgql
FOR job IN (
  FOR j IN jobs FILTER j.state == "new" SORT j.created_at LIMIT 1 RETURN j
)
UPDATE job._key WITH { state: "taken", worker: @worker } IN jobs
RETURN NEW
```

- A row whose document no longer passes the `FILTER`s, or is gone, is left out
  of the answer. If the rows come from a subquery or a search and none is
  written yet, the statement starts over, so each worker above takes a job of
  its own.
- `OLD` is the document that the write replaced.
- `UPSERT` searches again if the document it found has changed, or if one it
  did not find is in the way of its insert.
- Only the document a row writes is protected. A value taken from other
  documents, such as a total, is as they were when the row was computed.
- `UPDATE "a" WITH { seen: true } IN c` reads nothing that could be out of
  date and is written as it is. The same is true of a `FOR` over a list or
  another collection, unless a `LET` reads the collection that is written.
- A row that is computed again also reads what the statement itself has written
  by then. If that could be the reason why the row has other values now, or is
  not found, the statement fails with a conflict (409) and the rows before it
  stay written. This does not happen to a row computed only from its own
  document, or from documents looked up by `_key` that the statement has not
  written, if the `FOR` reads a collection, the vertices one step away or a
  subquery that returns whole documents (`RETURN j` above). In any other
  subquery a changed row cannot always be told from the others.
- A search looks for the document among its `k` best hits again. If it is not
  there any more and the statement has written rows, that is a conflict too.
- A statement tries until its time budget ends. Without one it answers 409
  after 10,000 refused writes in a row.

## v2: Multiple FOR, positional semantics, subqueries (2026-07-04)

The iteration
model follows AQL conventions; the CGQL rules below and its fixed corpus define
the implemented contract. No external database is needed to execute or test it.

### Positional body semantics (breaking change vs v1)

The body — `FOR` / `LET` / `FILTER` in any order — executes **in written
order**; each clause sees exactly the variables bound above it. A FILTER
referencing a later LET is a use-before-definition validation error (v1
evaluated all LETs first). A body with zero FORs runs on one synthetic row:
`RETURN 1` and `LET x = (…) RETURN x` are valid queries.

### Multiple FOR: joins and array iteration

There is no JOIN keyword. `FOR x IN <source>` nests loops, and the source
is anything that evaluates to an array:

```
FOR d IN documents                       // collection scan
  FILTER d.category == "research"        // applies BEFORE the next FOR
  FOR e IN relationships                 // nested loop (join)
    FILTER e._from == d._id              // join predicate
    FOR t IN d.tags                      // array un-nesting
      RETURN [d._key, e._key, t]
```

Bare identifiers resolve as in-scope variables first, then as collection
names; shadowing is rejected. `FOR x IN [1, 2, 3]` and `FOR x IN someVar`
work. Iterating `null` yields no rows (missing document fields); iterating
any other non-array is an error.

Execution: every collection-scan site is **materialized once** per query
with its own projection/filter pushdown, in the order written; nested loops
run in memory. When few rows reach a collection `FOR b` with a condition
`b.path == expr`, only the documents with their values are read from it (see
[joins](#pushdown-collection-scans)). A top-level `FILTER`
conjunct `b.path == expr` on a collection `FOR b`, where `expr` does not read
`b` and reads only variables bound before `FOR b` (no subquery), groups
that collection by `b.path` once and answers each outer row by hash lookup;
the whole `FILTER` still applies to what the lookup returns. When `expr`
reads `b` anywhere (inside a conditional, a function argument, a field of a
call), or reads a variable bound by a later `FOR`, the pair is evaluated
row by row instead. A document that is not read, or that the lookup does not
return, cannot fail the query through another condition. EXPLAIN shows
each source's strategy. LIMIT pushdown applies only to single-FOR bodies.

### Subqueries (LET and expression positions)

```
FOR d IN documents
  LET related = (FOR e IN relationships FILTER e._from == d._id LIMIT 5 RETURN e._to)
  RETURN {doc: d._key, related}
```

The parenthesized body is the full read grammar (COLLECT/SORT/LIMIT/
DISTINCT included) and always evaluates to an array. Subqueries referencing
outer variables are correlated and run per row; uncorrelated ones run once.
The `COLLECT` scope rule holds inside a subquery: after its `COLLECT` only
the group names are in scope, so what follows it cannot read the enclosing
row's variables. To use one there, carry it through the grouping
as a group binding, an aggregate or an `INTO` projection. A `COLLECT` name
may reuse the name of an enclosing variable: the clauses before the
`COLLECT` read the enclosing value, those after it read the group
binding, and the subquery is correlated when it reads the enclosing value.
A bare `COLLECT … INTO` reads every enclosing variable it captures, so a
subquery holding one, at any depth, is correlated whenever the enclosing
query has a variable of its own, and it always captures the bindings written
before it, the same values a reference to them would read.
Expression-position subqueries are lowered to this LET form as described
[above](#subqueries-in-expression-position); the remaining placement restrictions
are listed there. Subqueries contain no mutations and nesting depth is at most
4. `VECTOR_SEARCH` and `TEXT_SEARCH` are restricted to the outermost first
FOR. In read queries, a traversal may appear inside a subquery and start from
the enclosing row; mutation queries retain the [dynamic-read restrictions](#mutations).

Budgets: `max_source_rows` counts all materialized source rows — scans,
array expansions, and each correlated re-execution — against one shared
budget.

## EXPLAIN

Prefix any query — read or mutation — with `EXPLAIN` to get a static,
engine-independent description of the logical plan instead of executing it.
`EXPLAIN` never touches data, never resolves bind variables (values need not
be provided), and never executes a mutation, so it is safe on read-only
endpoints.

```
EXPLAIN FOR d IN documents FILTER d.score >= 2 AND d.category == @cat LIMIT 3 RETURN d.title
```

returns a single row:

```json
{
  "sources": [{
    "kind": "collection_scan",
    "collection": "documents",
    "var": "d",
    "depth": 0,
    "pushdown": {
      "projection": ["category", "score", "title"],
      "predicates": [".score >= 2", ".category == @cat"],
      "all_filters_pushed": true,
      "fetch_limit": 3
    }
  }],
  "pipeline": ["FOR d", "FILTER", "LIMIT 3", "RETURN"],
  "bind_vars": ["cat"]
}
```

`sources` lists every FOR site in execution (pre-)order — kinds:
`collection_scan`, `var_ref`, `expression`, `vector_search`, `text_search`,
`traversal`, with its options as `min_confidence` and `unique_vertices` and
its edge collections in `edges`, each as
`{"collection": "cites", "direction": "INBOUND"}`, and with its `target`,
`prefer` and `k` when it has a target;
`depth` > 0 marks subquery nesting. `pipeline` lists the clause stages in
written order, including `LET x = subquery (correlated, per row)` entries.
A `collection_scan` that can be read for the values or the bounds of a
[join](#pushdown-collection-scans) lists the fields as `"join": ["customer"]`.

Both executors return the identical document, except that a storage
backend adds `lookup` to a `collection_scan` with an index it can read
instead of scanning, for a pushed `==`, `IN` or range or for a join:
`"lookup": {"index": "email_unique", "field": "email"}`, or
`{"index": "primary", "field": "_key"}` for the primary key, or
`{"index": "adjacency", "field": "_from"}` for the edges of a vertex (see
[index lookups](#pushdown-collection-scans)). With an `order`, as in
`{"index": "total", "field": "total", "order": "DESC"}`, the index gives the
first rows of the `SORT` without a scan ([sorted reads](#pushdown-collection-scans)).
Instead of `lookup`, a `collection_scan` whose `COLLECT` is
[known from indexes](#pushdown-collection-scans) has `aggregates`, the index of
each result by its name:
`"aggregates": {"n": {"index": "primary", "field": "_key"}, "m": {"index": "total", "field": "total"}}`.
Plain `EXPLAIN` decides it from the paths, without bind values, the size of a
list or the width of a range. `EXPLAIN` and `ANALYZE` are reserved words.

### EXPLAIN ANALYZE

`EXPLAIN ANALYZE <query>` EXECUTES the query — bind variables are required
and budgets apply — and returns a statistics report instead of rows:

```json
{
  "analyze": true,
  "sources": [{ "kind": "collection_scan", "...": "...", "rows": 1250, "fetches": 1, "fetch_ms": 0.4 }],
  "stages": [
    {"stage": "FOR d", "depth": 0, "rows": 1250, "runs": 1, "attempted_rows": 1250, "attempted_runs": 1},
    {"stage": "FILTER", "depth": 0, "rows": 1250, "runs": 1, "attempted_rows": 1250, "attempted_runs": 1},
    {"stage": "LET related = subquery (correlated, per row)", "depth": 0, "rows": 1250, "runs": 1, "attempted_rows": 1250, "attempted_runs": 1},
    {"stage": "FOR e", "depth": 1, "rows": 12500, "runs": 1250, "attempted_rows": 12500, "attempted_runs": 1250},
    {"stage": "RETURN", "depth": 0, "rows": 10, "runs": 1, "attempted_rows": 10, "attempted_runs": 1}
  ],
  "stats": {"total_ms": 2.1, "source_rows": 1260, "result_rows": 10, "document_fetches": 0, "document_fetch_ms": 0.0}
}
```

Normal backend execution and analysis use the same `DOCUMENT()` and correlated
traversal resolver, including dependent LETs, nested plans, and deferred
projections. `stats.result_rows` counts only the settled result. Stage `rows`
and `runs` exclude speculative resolution passes; correlated subqueries still
aggregate across their per-row executions. Each stage also reports
`attempted_rows` and `attempted_runs`, including all discarded passes.

Materialized sources report actual `rows`, `fetches`, and `fetch_ms`; a
correlated traversal aggregates fetches for its distinct start values.
On a storage backend `lookup` is the index a collection was read by, with
`order` when it was read in the order of the `SORT`, and is
absent when it was scanned; for an index on several fields `field` names them
all, as in `"team, status"`. A collection read for the values of a join has
`join_values`, the number of values for each field: `{"customer": 12}`. One
read for bounds has `join_ranges`, the number of ranges after those that
overlap or touch are joined: `{"total": 5}`.
With `aggregates` the results were known from indexes: `rows` is 0, no document
was read.
`stats.document_fetches` counts distinct backend lookup attempts, including
absent documents, and `stats.document_fetch_ms` measures their combined wall
time. `stats.source_rows` is the cumulative budget-unit count defined above.
These work counts may differ from the in-memory engine, which resolves
documents immediately; every `*_ms` field is wall time, not an engine-parity
metric. Static sources remain materialized once across resolution retries.

Mutations are REJECTED under EXPLAIN ANALYZE — running
a write behind an analysis prefix is a footgun this language refuses
(unlike Postgres).

### Pushdown (collection scans)

The executor delegates work to the backend when semantics allow:

- **Projection pushdown** — when the plan only touches `var.attr` paths,
  only those top-level fields (plus `_key`/`_id`) are cloned.
  `KEEP(var, "a", "b")` with the names written in the query counts as those
  paths. Any whole-document use (`RETURN d`, `MERGE(d, …)`, bare `INTO`)
  disables it.
- **Filter pushdown** — `AND`-conjuncts of the form
  `var.path <op> literal-or-@bind` with `==  !=  <  <=  >  >=  IN` are
  applied by the backend during the scan, so non-matching documents are
  never materialized. A literal can be a negative number or a list. `IN` takes a
  list of literals and bind variables, or a bind variable
  (membership by CGQL value equality; the flipped form — `literal IN
  var.path` — is array-contains on a document field and stays in-engine). Semantics are identical to in-engine evaluation (numbers
  compare by value, strings lexicographically, mixed types never order,
  missing paths read null); the engine re-applies filters after the fetch
  as a correctness belt. An `OR` whose every term is an equality, or an `IN`
  with a written list, on the same field is pushed as the one list it is:
  `d.kind == "a" OR d.kind == "b"` is `d.kind IN ["a", "b"]`. Anything else
  (another `OR`, functions, other variables) stays in-engine as a residual
  filter.
- **Index lookups** — a pushed `var._key == value` reads that one
  document, a pushed `var._key IN [...]` (literal list or bound list)
  reads the listed keys that exist, and a pushed `var.field == value` on a single-field unique
  index reads the documents the index names, instead of scanning; the
  other pushed predicates are then checked on what was read, so results
  are those of the scan. On an edge collection `_from` and `_to` are looked
  up in the index that traversals use. The value must be a string, a boolean or a number
  (stored integers and doubles that equal it are all found; above 2^53 an
  integer finds only itself); `null`, arrays and objects scan. A path
  segment that itself contains `.` names a literal key and never uses an
  index. Pushed `==` predicates on every field of a non-unique index read
  the documents it names the same way, unless the equal spellings across
  its fields come to more than 256 combinations (five zero-valued fields
  give 243, six give 729); then a narrower index answers or the filter
  scans, with the same rows. Compound unique constraints are not
  used for reads. EXPLAIN reports a single-field index as `lookup`; an equality
  lookup through a compound non-unique index is shown by `EXPLAIN ANALYZE` only.
- **Lists** — an `IN` list, an `OR` of equalities included, is looked up
  value by value in the same indexes, also together with `==` on the other
  fields of a compound one. It is looked up while it is short: its values and
  the documents they name may come to an eighth of the collection, or 16 when
  that is more. Past that one scan costs less than as many single reads, and
  the collection is scanned; a list of `_key` values has no such limit. A list
  with `null`, an array or an object in it scans. When an `==` has an index
  too, the list is read only if it names fewer documents.
- **Ranges** — a pushed `<`, `<=`, `>` or `>=` with a number or a string reads
  the documents within its bounds, by `_key` or by an index that has the
  compared field first or right after fields compared with `==`: a non-unique
  index on `customer, total` answers
  `o.customer == "c7" AND o.total >= 100 AND o.total < 200`. A unique index does
  when it is on that one field. A range is read this way while its documents
  come to no more than an eighth of the collection, or 16 when that is more;
  a wider one scans. When an `==` has an index too, the range is read if it
  names fewer documents; it is not looked at when the `==` names 16 or fewer,
  or when a list is looked up.
- **Sorted reads** — `SORT` with a `LIMIT` reads the first `offset + count` rows
  in the order of an index instead of reading and sorting the collection:
  the newest 20 orders of a customer are 20 documents read with a non-unique
  index on `customer, created`, and a page after a key
  (`FILTER d._key > @after SORT d._key LIMIT 100`) needs no index. It is done
  when
  - the scan is the only `FOR`, there is no `COLLECT`, and all filters are
    pushed;
  - every `SORT` key is a field of the document, all in one direction, without
    `COLLATE`;
  - the sort is on `_key` alone, or an index has exactly the fields of the
    `SORT`, in that order, after any it has that are compared with `==`.
    A unique index has to be on one field. A sparse one leaves out documents
    without the field, so it serves the sort only when a range on the field
    leaves them out too;
  - `offset + count` is at most an eighth of the collection, or 16 when that is
    more.

  Rows with equal values follow in the order of their keys in both
  directions, as they do after a scan. A filter that the index does not answer
  is applied to the rows as they are read. When it keeps so few that a scan
  costs less, or another index names few enough documents to sort, the
  documents are read that way, with the same result.
- **Counts and extremes** — a `COLLECT` without a key that asks only for `MIN`,
  `MAX`, `COUNT` and `WITH COUNT` is answered from what the indexes hold,
  without reading a document:
  `FOR o IN orders COLLECT WITH COUNT INTO n RETURN n` needs no index, and a
  non-unique index on `customer, total` answers
  `FOR o IN orders FILTER o.customer == "c7" COLLECT AGGREGATE low = MIN(o.total), high = MAX(o.total), n = COUNT(o) RETURN [low, high, n]`.
  It is done when
  - the scan is the only `FOR`, there is no `LET` before the `COLLECT` and no
    `INTO` in it, and all filters are pushed;
  - an index answers the whole filter, for every one of the results. For a count
    that is no filter at all, `==` on `_from` or `_to` of an edge collection,
    `==` or `IN` on every field of a non-unique index, or `==` on the first
    fields of an index, ranges on the next one, or both. `_key` answers
    ranges;
  - `MIN` and `MAX` are of `_key` or of the last field of an index whose other
    fields are compared with `==`; ranges on that field are fine.
    `COUNT` is of the document, a field or a constant: it counts rows,
    whatever the value.

  A unique index has to be on one field. A sparse one has the `MIN` and
  `MAX`, which are never `null`, but counts only what a range on its last field or
  `==` on all its fields leaves. Unlike the reads above this has no limit on how
  much of the collection the filter matches. The first use after a start
  puts the index in order, as a sorted read does. When one of the results is not
  known this way, the documents are read for all of them, with the same values.
- **Joins** — a condition that compares a field of a collection with a value
  from the rows before it, `o.customer == c._key` or
  `o.customer IN c.accounts`, limits what is read to the documents with
  their values, as if the query had listed them. Bounds from those rows,
  `o.total >= c.low AND o.total < c.high` or one of the two, limit it to the
  documents within the range of any row. An index on the field makes
  it a lookup under the rules above; without one the collection is walked once
  and the other documents are not copied out of it. The conditions on those
  rows apply first, functions and `LET` included, and so does a `LIMIT` that
  a subquery only decorates: a page of 10 rows with a subquery each reads the
  documents of those 10. It is done when
  - the condition is an `AND`-conjunct of a `FILTER` in the body of the
    scan, and its value is computed from variables bound before it, from
    sources, lists and `LET` expressions. A value from a `LET` subquery, a
    traversal that starts at a row or `DOCUMENT()` is known only when the
    query runs, and an array or object is compared element by element: these
    read the collection;
  - there are at most an eighth as many distinct values, or ranges that do not
    overlap, as documents in the
    collection, or 16 when that is more, and finding them is no more work than
    reading the collection. Long strings and lists that the conditions read
    count by their size.

  Every other join reads the collection. Whatever was read, a row is paired
  with the documents that have its value, or that lie within its bounds, and
  with all of them when there is neither; only these pairs are tested by the
  `FILTER` and count as intermediate rows. The rows and their order are the
  same either way.
- **Conditions on groups** — a `FILTER` after a `COLLECT` is applied to the
  groups. It never narrows what a source reads, even when a group has the name
  of a row variable.
- **LIMIT pushdown** — without `COLLECT` or a `SORT` (see sorted reads above), and with all filters
  either absent or fully pushed, only the first `offset + count` matching
  rows are fetched.
- **Search top-K** — on a `VECTOR_SEARCH` or `TEXT_SEARCH` source, `LIMIT`
  becomes the number of best hits read only under the conditions in
  [Vector Search Source](#vector-search-source); otherwise the search reads
  100, or `offset + count` when larger. The option `k` replaces both.
- **Vector threshold pushdown** — a `var._score >= x` (or `> x`) conjunct
  on a `VECTOR_SEARCH` source becomes the backend search threshold
  (top-K-above-threshold equals filtering top-K). No other `FILTER` is
  pushed into a search: "top-K, then filter" and "top-K of what passes" are
  different rows. The options [`model` and `filter`](#search-options) ask for
  the second.
- **Traversal confidence pushdown** — an `edge.confidence >= x` conjunct
  becomes `min_confidence` ONLY for exact depth `1..1` traversals: at
  deeper ranges, expansion-time pruning also removes paths THROUGH weak
  edges, which a post-`FILTER` does not. To ask for that, use the option
  [`minConfidence`](#traversal-options); with both, the higher one counts.

Execution budgets count **materialized** source rows, so a pushed filter
also shrinks budget pressure.

## Explicitly Unsupported

CGQL v2 (2026-07-04) added multiple `FOR` (joins, array iteration), LET subqueries,
and positional body semantics. The approved July 21 amendment added
[expression-position subqueries](#subqueries-in-expression-position) through
desugaring.
Still unsupported:

- JOIN/OUTER keywords (nested FOR + FILTER is the join syntax)
- a second `FOR` or `COLLECT` after `COLLECT` in the same query (iterate over
  the grouping as a [subquery](#after-collect))
- inline subqueries in a `COLLECT … INTO` projection or mutation selector/payload
  (precompute with a body `LET` instead)
- mutations inside subqueries; dynamic `DOCUMENT()` or row-dependent traversal
  reads anywhere in a mutation query
- mutations driven by more than one FOR
- cost-based join reordering (equality joins are hashed; see
  [Multiple FOR](#multiple-for-joins-and-array-iteration))
- graph named views
- user-defined functions
- string interpolation
- block comments
- quoted variable names (collections and fields can be [quoted](#names))
- computed object keys (`{ [expr]: 1 }`; use `ZIP([expr], [1])`), ranges in
  brackets (`xs[1..3]`; use `SLICE`) and `1..3` as a value (use `RANGE(1, 3)`)
- wildcard projections
- backend-specific storage hints
