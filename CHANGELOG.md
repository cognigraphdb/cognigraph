# Changelog

Changes per released version, newest first. Security and data-integrity
fixes are named as such.

## v2.19.0 - 2026-12-30

Vectors are stored apart from their documents. **The first start rewrites an existing store:
make a backup before you upgrade.** Queries, routes and snapshots answer as before.

- **Store format 4.** Earlier versions refuse a store of this version, and the old file is not
  kept, so the way back is the backup. The first start needs free space for a second copy.
  Until it is done, `/health` answers with the status `upgrading` and everything else with
  503. A start that is stopped or fails on the way leaves the old store as it was. The
  [upgrade guide](docs/operations/recovery.md#upgrading-to-2190-the-store-is-rewritten) has
  the steps.
- New: `cognigraph store upgrade STORE` rewrites a store while the server is stopped.
- Reads that need no vector no longer take it off the disk, and neither do writes that leave it
  alone. With documents larger than memory this makes listings, filters and the first search
  with a new filter several times faster. Writing a vector takes a little longer, and so can the
  start of a store larger than memory.
- A store with vectors as embedding models give them takes about half the space. One whose
  vectors have whole numbers or few digits grows, and can take several times the space.
- Paged storage: searches with a filter that no index answers are slower at first, until the
  database knows which documents pass. That now takes fewer searches, above all for filters
  that many documents pass.
- A document whose vector is damaged can still be read without it. Reads that need the vector
  fail and name the document, and `cognigraph store check` lists it.
- Enterprise: a tenant store of an earlier version that is put back while the server runs is
  refused with 503 until the next start or `cognigraph store upgrade`.

## v2.18.0 - 2026-12-29

Several paths between two documents, and paths by score in large graphs. Nothing is breaking
and stores need no migration.

- New: `FOR v, e, p IN 1..100 ANY @a TO @b knows OPTIONS { k: 3 }` returns the best three
  paths, each as a row, the best first: by the number of edges, or with `prefer: "score"` by
  score. No path repeats a document. `k` goes up to 100, and `POST /api/graph/traverse` and
  `graph.traverse` in Lua take it too.
- `prefer: "score"` now searches from both ends. In graphs with hundreds of thousands of edges
  it answers where it stopped with an error before, and reads far fewer edges.
- Where the best scores are all 0, or differ by less than one part in ten billion,
  `prefer: "score"` may return another of these paths than before.
- A search that stops at the limit of 250,000 edges takes a little longer than before. With
  resident storage, so does a write that waits behind it.
- Dependencies: `reqwest` 0.13.6, and `hyper-util` and `bitflags`, which other packages use.
  The images are built with Rust 1.101.0.

## v2.17.0 - 2026-12-28

More functions in CGQL. One change is breaking: check queries that take the parts of a date
from times stored with another offset than UTC. Stores need no migration.

- **Breaking:** `DATE_YEAR`, `DATE_MONTH`, `DATE_DAY`, `DATE_HOUR`, `DATE_MINUTE` and
  `DATE_SECOND` give the parts of the moment in UTC. They used to read the time as it was
  written, so the same moment could fall into two different months.
  `DATE_HOUR("2026-07-02T10:30:45+02:00")` is now 8 and was 10. For a local calendar shift the
  moment first: `DATE_HOUR(DATE_ADD(d.at, 2, "hours"))`.
- New: the remainder operator `%`, and the functions `SQRT`, `POW`, `EXP`, `LOG`, `LOG10`,
  `RANGE`, `REVERSE`, `POSITION`, `ATTRIBUTES`, `VALUES`, `ZIP`, `CONCAT_SEPARATOR` and
  `DATE_DAYOFWEEK`.
- `DATE_TRUNC` gives the start of a year, quarter, month, week, day or a smaller unit, for
  example to group by month.
- New statistics, for a list and in `AGGREGATE`: `MEDIAN`, `PERCENTILE`, `VARIANCE`,
  `VARIANCE_SAMPLE`, `STDDEV` and `STDDEV_SAMPLE`.
- Fixed: `SPLIT` of a long text into very many parts could take many times the memory limit of
  the query before it was refused. With the limit switched off, a result of `SPLIT` or
  `REGEX_REPLACE` may now take at most 1 GiB.
- Dependencies: `lru` 0.19.3 and `thiserror` 2.0.27, and two packages that only the build uses.

## v2.16.1 - 2026-12-27

The first published release since 2.15.0. It contains 2.16.0, which has no images.

- Dependencies: `tokio` 1.55.1 and `flate2` 1.2.0, and two packages that only the build uses.
- A test read the names of a tenant's files while the text index was still being saved, and
  failed on a busy machine. It now waits for the save.

## v2.16.0 - 2026-12-26

Shortest paths, and queries that read less. Nothing is breaking and stores need no
migration.

- **Shortest path.** A traversal can name its target:
  `FOR v, e, p IN 1..100 OUTBOUND @a TO @b knows` returns the one path with the fewest
  edges, or with `OPTIONS { prefer: "score" }` the one with the highest score. It looks up
  to 100 steps far and reads only the documents on the path. No row means that there is no
  path; a search that gives up is an error. Over HTTP and in Lua the options are
  `target_vertex` and `prefer`.
- `MIN`, `MAX` and `COUNT` over a whole collection, a range or an equality are answered from
  the indexes without reading documents. Counting a collection needs no index. `EXPLAIN`
  shows it as `aggregates`.
- A join on a range, such as `o.total >= c.low AND o.total < c.high`, reads only the documents
  within the ranges and uses an index on the field. `EXPLAIN ANALYZE` shows it as
  `join_ranges`.
- Fixed: a join on `==` no longer fails for a row that an earlier condition of the same
  `FILTER` leaves out.
- Dependencies: `curve25519-dalek` 5.1.1, `async-trait` 0.1.95 and `proc-macro2` 1.0.112.

## v2.15.0 - 2026-12-26

Vector search with a filter on paged storage. Nothing is breaking and stores need no
migration.

- A vector search on paged storage whose filter no index answers no longer reads the whole
  collection each time. The first search with a filter that few documents pass still does.
  The next ones with the same filter use what it found, also after documents were written.
  A filter that more documents pass gets the same once that costs less. The rows are kept
  in memory: up to 16 bytes for each document with a vector, and up to 1 MiB for a small
  collection. An index remains the better choice for a filter whose value changes from
  search to search.
- `GET /metrics` has `cognigraph_vector_filter_walks_total` and
  `cognigraph_vector_filter_reuses_total`: how often a filter made a search read a whole
  collection, and how often an earlier search spared it that. Walks that keep growing call
  for an index on the filtered field.
- Dependencies: `fast-deep-equal` 3.1.5 in the console, and `proc-macro2` 1.0.109, which
  only the build uses.

## v2.14.2 - 2026-12-25

The first published release since 2.13.0. It contains 2.14.0 and 2.14.1, which have no
images.

- Dependencies: `prettyplease` 0.3.1, which only the build uses.

## v2.14.1 - 2026-12-25

- Lua: a position beyond every integer, as in `utf8.sub(text, 1, math.huge)`, stands
  for the nearest end on every processor. On Intel and AMD servers it stood for the
  lowest number, so that the text was empty there, and `table.insert` at `math.huge`
  ran until the time budget.

## v2.14.0 - 2026-12-25

Lua scripts, CGQL writes and answers under load. Several changes are breaking,
most of them for Lua scripts. Stores need no migration. Update soon if others
may run scripts on your server, or if you use `IN` in joins or write one document
from several clients.

- Security: a short Lua script could end the server process by nesting calls
  through `string.gsub` or `pcall`, and another could take all of its memory.
  Scripts now stop at their limits with 422 `lua_limit_exceeded` and cannot catch
  that stop.
- Data integrity: a query with two joins or subqueries that compare a field with
  `(value IN list)` could use the list of one in the other, and return or store
  wrong values. This held since v2.7.91.
- Data integrity: CGQL mutations that ran at the same time could overwrite each
  other, so parallel increments of one counter were lost although each was answered
  with 200. A row whose document has changed is computed again and then written. A statement answers 409 where it
  cannot tell the change from its own writes. An `UPDATE` or `REPLACE` in a `FOR`
  leaves out a document that was deleted meanwhile, where it answered 404.
- A query or script that starts late because the server is busy ends before its
  request does, so a write is not stored and then answered with 408. It gets
  429 `capacity_exceeded` with `Retry-After` if nothing was written.
- CGQL reads one attribute of every element: `d.items[*].name`, `path.vertices[*]._id`.
- The text of a CGQL query is parsed once in place of twice, which small queries
  notice ([figures](docs/research/benchmarks/native-backend.md)).
- **Breaking** for Lua values: an empty table is a list; `graph.object()` makes an
  empty object. What JSON cannot hold (names beside list items, gaps, NaN, a second
  return value) is refused with its place in place of being dropped. A stored `null` is
  `graph.null`.
- **Breaking** for Lua calls: options come in one last table, so `text_search`,
  `neighbors` and `upsert_edge` take other arguments. A missing or extra argument or
  an unknown option is refused. A caught error is a table with `code`, `message` and
  `line`.
- **Breaking** for Lua limits: scripts share the slots of
  `COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES` with queries.
  `COGNIGRAPH_LUA_INSTRUCTION_LIMIT` is 1,000,000,000 by default and 0 means no limit.
  `graph.batch` takes at most 10,000 operations.
- New for Lua: `graph.transaction` makes the reads and writes of a function one
  step, `params` in the request passes values, `graph.embed` gives the vector of a
  text, `utf8.len` and `utf8.sub` count characters. `cognigraph lua` runs a script
  from the command line, and the TypeScript client has `lua()`.
- **Breaking:** `POST /api/batch` refuses an operation with a field it does not know, and
  so does `POST /api/lua/execute` for its request. A key beside `doc` used to be ignored.
  In a batch, `update`, `replace` and a merging `upsert` no longer add a `relation_type`
  and a `confidence` to an edge without them.
- `POST /api/graph/traverse` takes several `edge_collections` and `unique_vertices`.
  **Breaking:** a `min_depth` above `max_depth` is refused.
- Every error answer of a route has a `code`.
- Large answers take less memory. A client that takes nothing of its answer for the
  request timeout is disconnected, and new queries wait while unsent answers hold as
  much as all running queries may.
- With documents on disk, walks over a collection with vectors are several times
  faster.
- **Breaking** for the Helm chart (0.6.0): it allows 4 queries and scripts at once with
  128 MiB each, which fits its pod. Raise `server.cgql.maxConcurrentQueries`,
  `server.cgql.maxMemoryBytes` and the memory limit together if you need more.
- The console's Lua screen takes parameters and marks the failing line; its Graph
  screen follows several edge collections.
- The image holds the licence notices of all its libraries in
  `/usr/share/licenses/cognigraph`.
- For callers of the Rust crates: `parse_and_execute_backend_cancellable` is now
  `parse_and_execute_backend_controlled` and takes a `Control`, and a backend needs
  `GraphBackend::watch_writes` for mutations that read their collection.
- Dependencies: `serde-saphyr` 3.2.0 and `antd` 6.7.5.

## v2.13.0 - 2026-12-24

CGQL and the reads behind it. Two changes are breaking: check clients that
create collections, and tools that read `EXPLAIN` of a traversal. Stores need no
migration.

- Data integrity: a read that ran while a batch was being written could mix the
  state before the batch with the one after it, and miss a row that the batch
  moved. This held for the edges of a vertex, filters answered by an index,
  vector search and, with documents on disk, traversals. Each now reads one
  state.
- **Breaking:** `POST /api/collections` refuses a field it does not know with 422
  and names the two it does. `"type": "edge"` used to make a document collection
  without a word; the field is `collection_type`.
- **Breaking:** `EXPLAIN` lists the collections of a traversal in `edges`, each
  with its `direction`, in place of `edge_collection` and `direction`.
- An index answers ranges (`<`, `<=`, `>`, `>=`) and gives the first rows of a
  `SORT` with a `LIMIT` in either direction, so the latest rows of a large
  collection are read without sorting it. Paging by `_key` needs no index. The
  ordered entries are kept in memory, built by the first query that uses them. A
  sort whose filter keeps almost no rows takes somewhat longer than before.
- Joins to a few rows, `IN` lists and an `OR` of equalities on one field read
  only the documents they name. `EXPLAIN` shows the index and the order used.
- The first read after an edge is written no longer indexes the whole edge
  collection again. The index of the edges takes more memory in return.
- Traversals take `OPTIONS { minConfidence, uniqueVertices: "global" }`: a
  minimum for every edge of a path, and one row for each vertex reached. One
  traversal can follow several edge collections, each in its own direction.
- `VECTOR_SEARCH` takes `OPTIONS { k, model, filter }`, where the filter holds
  before the nearest are taken, and `TEXT_SEARCH` takes `k`.
- `LET`, `FILTER` and subqueries may follow a `COLLECT`. `AGGREGATE` also takes
  `COUNT`, `COUNT_DISTINCT` and `UNIQUE`.
- New functions: `MERGE`, `UNSET` and `KEEP` for objects, `BYTE_SPAN` and
  `BYTE_LENGTH` for the evidence text of a fact.
- Numbers may have an exponent, such as `1e-7`.
- For callers of the Rust crates: `TraversalOpts` has `edges` in place of
  `edge_collection` and `direction`, and `Query` and `LogicalPlan` keep
  `COLLECT` as a step of `body`.
- Dependencies: `thiserror` 2.0.24 and `@codemirror/view` 6.44.5.

## v2.12.0 - 2026-12-23

CGQL and text search. One change is breaking: check queries that count or
aggregate without a key and rely on getting no row.

- CGQL searches text: `FOR d IN TEXT_SEARCH(documents, @query, ["title",
  "content"])` gives the hits of `POST /api/search/text`, best first, with the
  BM25 score in `d._score`. They can be filtered, joined, traversed from,
  grouped or used to drive a change in the same query. Like `VECTOR_SEARCH` it
  is the first `FOR` of the query and reads at least the 100 best hits when
  anything stands between it and `LIMIT`.
- **Breaking:** `COLLECT` without a key gives one row when there is nothing to
  group: the count is 0, `INTO` is an empty array, `SUM` is 0 and `AVG`, `MIN`
  and `MAX` are null. It used to give no row. `COLLECT` with a key still gives
  none.
- Text search finds a word in any case, in every script. A search for `ΣΟΦΟΣ`,
  `İstanbul` or `KIRMIZI` could miss documents with that very word. Letters
  that share a capital now count as one, which includes the Turkish `ı` and
  `i`. It applies to hybrid search too. Text indexes saved by an earlier version
  are rebuilt by the first search that uses them.
- A misplaced `VECTOR_SEARCH`, or one used as a function, is refused with a
  message that shows how to write it.

## v2.11.1 - 2026-12-23

- `cognigraph import --from-arangodump` imports a collection whatever its name
  is spelled with, such as `order-lines` or `filter`; CGQL reads it between
  backticks. One such name used to reject the whole dump. Names of collections
  the server owns are still refused, and so are the few CGQL cannot read, which
  the import reference lists.

## v2.11.0 - 2026-12-23

CGQL. Three changes are breaking: check queries that use `NOT`, `MIN`, `MAX` or
arithmetic on fields that may be missing.

- Security: a short malformed query could keep the parser busy for hours. Any
  caller allowed to send a query could do it. Such a query is now refused at
  once.
- **Breaking:** `NOT` covers the whole comparison after it, so `NOT d.a == 1`
  means `NOT (d.a == 1)`. `NOT IN` is an operator.
- **Breaking:** `MIN` and `MAX` return the first and last value in the `SORT`
  order for every type and skip null.
- **Breaking:** arithmetic on null gives null instead of failing the query. On
  a string, boolean, array or object it still fails.
- Joins on number, boolean and null keys are looked up like joins on strings.
  They used to expand every inner row and could run out of the query's memory
  budget.
- Names between backticks reach any collection or field, such as
  `` `my-items` ``, and object keys may be strings. `value[index]` reads an
  array element, from the end when negative, or a field.
- Syntax errors name the text that does not fit, list what may stand there and
  suggest what was probably meant. An unknown function suggests the nearest one.
- For callers of the query crate: a reserved word used as a collection is a
  parse error, `ValidationError::ReservedCollectionName` is gone and
  `ValidationError::UnknownFunction` has a second field.
- Console: the first query sorts by a field that exists, and the editor
  highlights every function and quoted names.
- Documentation: the guides no longer describe traversal options and a subquery
  limit that CGQL does not have.
- Dependencies: `mimalloc` 3.7.3, the memory allocator of the server in the
  Docker image, now published by the allocator's own author. In a concurrent
  load comparison on arm64 it was as fast as 0.1.52 and held less memory.
  `thiserror` 2.0.23, `uuid` 1.30.0 and `zstd` 0.14.6.

## v2.10.7 - 2026-12-22

- Dependencies: `rustix` 1.1.7 and `@codemirror/view` 6.44.4, the current
  compatible releases. No behaviour change intended.

## v2.10.6 - 2026-12-21

- Maintenance: CI on GitHub no longer repeats the Console's browser suites.
  They run in the push gate on the machine that pushes, for both editions,
  before a commit reaches the repository. `develop` is pushed directly
  through that gate; `main` still takes changes only through a pull request
  with passing CI. The product is unchanged.
- Maintenance: development and test builds compile the hashing, signature
  and JSON dependencies with optimization, which roughly halves the server
  test suites on a four-core machine. Release builds are unchanged.

## v2.10.5 - 2026-12-20

- Data integrity: `POST /api/documents/embed` with `update: true` accepts
  `expected`, the documents as the client read them. A document that changed
  since answers 409 before the provider is called; a write during embedding is
  refused at commit. A large integer and a float that round to each other do
  not count as the same value. The Console sends it and leaves `created_at`
  and `updated_at` out of the embedding text.
- Console: overlapping page and search reads, reconnects, late saves,
  refused embeddings and deletions no longer embed outdated text, bring back
  or keep a deleted row, drop a replacement or its draft, report a live
  document as deleted or leave a stale count. One slow reread no longer holds
  back a whole page or search. After a failed reload, Generate reloads the
  document first. This also protects a newly created document still open
  after it drops out of search results. If a repeat search cannot confirm an edited row or
  reconcile a count mismatch, the Console offers a retry and keeps the
  draft until it can confirm deletion. Switching drafts while a lookup is
  pending now checks the selected document before using its text. A failed
  recount preserves an earlier warning about extra rows even when reads
  finish together. A canceled lookup cannot discard a replacement's draft,
  and a failed repeat keeps unverified documents gated before Generate, also
  when a read that began under an earlier search lands afterwards.
- Data integrity (Enterprise): snapshot import, repair and reconciliation of
  evaluation jobs check the stored copies of a job before changing storage and
  answer 409 or 503 naming the job. The job admission routes document their
  temporary 429 with `Retry-After`.
- Data integrity (Enterprise): snapshot import refuses a restored job body of
  another kind or another input than its header, and a job header whose input
  digest contradicts its body, so a restored request still replays. A store
  that already holds such a job reports it at recovery. Import also
  rejects a job ID that disagrees with its submission key hash,
  ineligible side-view sources, duplicate keys and inconsistent counters.
  Ingest, draft and side-view jobs refuse checkpoints between batch
  boundaries and progress counters for writes the job cannot perform.
  Draft resume checks the stored draft even at the last checkpoint.
  Restart can discard a bad cursor on otherwise valid work.
  The evidence API distinguishes receipt refusals from contradictions
  that block promotion writes and explains when checking tenant status
  can reveal damage to existing evidence.
- Enterprise: `POST /api/admin/jobs/recover` lists a job whose stored work
  cannot be scheduled with a `refused` reason and leaves it as it is, in the
  preview and on apply alike, and still recovers the other jobs. A pending
  cancellation with a readable body finishes at startup and in recovery whatever its checkpoint
  says. A job that an earlier import stored under another submission key's ID
  is not replayed for that key: the submission answers 409.
- Data integrity: `cognigraph import --from-arangodump` refuses, with the file
  and line and exit 3, duplicate declarations, keys containing NUL, documents
  nested deeper than 100 levels, integers beyond the 64-bit range whose digits
  do not name a double (ArangoDB writes large whole-number doubles as plain
  digits; those import as doubles) and fields or names it would change.
  Multi-member gzip files read the same in preview and import, and damaged
  compressed data gives the same error at any compression level. A
  truncated or damaged gzip stream reports the first error in the rows it
  completed wherever the stream ends, and split dump parts numbered beyond the
  64-bit range are read in numeric order.
- Build: publishing images from `main` no longer fails when a dependency is
  released after the version was integrated. Security advisories and the image
  vulnerability scan still block it.
- Dependencies: `quick-xml` 0.43, `tokio` 1.55.0, TypeScript 7.1.2,
  Playwright 1.66.1 and current compatible releases of the other Rust
  dependencies and of the Bun and Rust build images. No behaviour change
  intended.
- Build: the Console, the TypeScript client and the repository tooling are
  linted, formatted and type-checked with Bun 1.5's built-in `bun lint`,
  `bun fmt` and `bun check`. Biome and the `typescript` package are no
  longer installed; contributors need Bun 1.5 or later.
- Maintenance: the Console's browser suite may take 30 minutes instead of 10.
  It has grown to about 570 seconds on a development machine, so a loaded or
  slower one stopped it before its last checks. The product is unchanged.

## v2.10.4 - 2026-12-17

- Fix (Enterprise): `GET /health/jobs` no longer answers 503 after a job met
  the limit of open tenant stores (`COGNIGRAPH_MAX_OPEN_TENANT_STORES`). The
  refusal was kept as a storage error until the tenant was recovered.
- Tests only: more timing tests no longer fail on a machine that stalls.
  2.10.0 to 2.10.3 have no published image; this version replaces them.

## v2.10.3 - 2026-12-17

- Tests only: two query deadline tests no longer fail on a machine that stalls.
  No product change. 2.10.0 to 2.10.2 have no published image; this version
  replaces them.

## v2.10.2 - 2026-12-17

- Dependencies: `inventory` 0.3.27. No behaviour change intended. 2.10.0 and
  2.10.1 have no published image; this version replaces them.

## v2.10.1 - 2026-12-16

- Dependencies: `react-router` 8.5.5 in the Console. No behaviour change
  intended. 2.10.0 has no published image; this version replaces it.

## v2.10.0 - 2026-12-16

Enterprise and stored data:

- Data integrity: a snapshot import compares each job with the stored record
  and its separately stored input before it writes, and refuses with 409 what
  would replace a job's history. Archiving, retrying or migrating a job keeps
  its original input and execution fields.
- Data integrity: a backup now repairs a job whose stored input is missing or
  damaged, if the backup holds the input the job was submitted with. Such an
  import used to be refused.
- Data integrity: a delayed or repeated tenant deletion no longer removes a
  tenant created since under the same name. It answers 409.
- Data integrity: a promotion or rejection checks the jobs its evidence came
  from before it is stored. Over a damaged job record it is refused and blocks
  promotion writes until recovery. Such a promotion used to be accepted, and
  the next decision was refused.
- Fix: a job whose write the store refuses stays scheduled and is tried again.
  A retry right after a cancellation runs, one unreadable record no longer
  holds back the jobs recovered before it, and a panic while a failure is
  recorded affects only that job. The counts of stranded and cancelled jobs
  no longer stay too high.
- Fix: a full tenant-store pool or an import that the store refuses no longer
  blocks a healthy tenant's jobs and promotions. An import waits for running
  work before it pauses the queue, and one that succeeds ends an earlier
  failed recovery.
- Change: while a server that has just started waits for a tenant's store, a
  new or retried job can be answered with a temporary 429.
- Change: recovery answers 503 and names the record when the stored input of a
  job is missing or unreadable.
- Change: both recovery routes answer 409 for stored promotion records that
  contradict each other, and for a worker that is still busy. An import that
  was stored and then refused by the governance checks always answers 409; it
  could answer 400 or 403.
- Change: new Semantic Repair generations count a name or alias as a mention
  only at word boundaries, so "Art" no longer matches "heart". Stored
  generations keep their version, digests and rollback. The deployment guide
  has the upgrade, also for a candidate that was rolled back.
- Fix: rebuilding under the same promotion keeps the previous promotion's
  generation as the rollback target.

Queries, search and storage:

- Fix: a paged traversal that runs during a write no longer returns a path
  whose edges do not connect.
- Fix: `SUM` and `AVG` keep the remainder when large integers and doubles
  cancel each other. `NOW` has one value per execution, a traversal names a
  missing edge collection for every kind of start, and an update counts the
  stored identity fields against its memory budget.
- Fix: vector search applies its range check to cached answers and to rows
  written during the search.
- Performance: vector comparison, traversal and paged reads do less work per
  row. Traversal reads an edge document only when it needs its evidence.
- New: `update: true` on `POST /api/documents/embed` only updates stored
  documents and answers 404 when one is missing. The Console uses it, so
  embedding a document that was just deleted no longer stores it again.
- New: `DELETE /api/collections/{name}/indexes?name=.` (or `..`) and
  `cognigraph index drop` remove an index with one of these two names, which
  earlier releases accepted. New indexes cannot use them; rename one in an
  older snapshot before you import it.

Command line:

- Data integrity: export and import refuse a document key that occurs twice in
  a collection and a document whose `_key` or `_id` contradicts its place,
  before anything is published or sent. Import reads a private copy of its
  input, so it needs temporary space; the recovery guide says how much.
- Change: a failed import says whether the request was applied, as far as that
  is known, and how many were acknowledged before it. It stops at a reply that
  does not confirm the import.
- Change: import no longer follows a redirect. Use the server's final address.
- Change: a dump import refuses a collection type given as text and an empty or
  blank field name in a unique index.
- Change: exit status 7 means that a command completed but its result could
  not be written, for example to a closed pipe (it used to panic with 101).
  Exit status 6 means that a dump import or `store remove-row` published its
  store but could not confirm that it is durable.
- Change: an option in place of a required argument of `index` and
  `promotion reconcile` is refused. `--` takes the next word literally, and
  `--literal-args` enables the `--literal=WORD` form.
- Fix: a failed `store export-row` leaves no partial file, and a dump import
  refuses a dump that changes while it is read. `neuron pending --limit`
  returns the oldest proposals.

Console:

- Fix: an open draft survives a refresh, a reconnect, a failed read, a filter
  that no longer matches, and the creation or deletion of other documents.
  The text is read-only while it is saved.
- Fix: deleting a document asks with its collection and key, and closes the
  question if the selection changes. After a deletion the page stays where the
  reader is, and the keyboard focus goes to the table.

Documentation:

- The API description matches what the server accepts and sends, including
  null values, conflict answers and neuron proposals. The guides for recovery,
  jobs, deployment, search order and native storage are corrected.

Maintenance:

- Dependencies: current compatible releases of the Rust and Console
  dependencies and of the Rust build image. No behaviour change intended.

## v2.9.139 - 2026-12-15

- Fix: an Enterprise snapshot import that is refused because a job, promotion,
  governance or Semantic Repair document does not parse now answers 400 and
  names the document by collection and key. It answered 500 without a name, or
  409 for a job. A job body that does not parse is refused as well when it
  arrives without its job record. A stored record that does not parse answers
  503 here too.
- Security: neither that answer nor the server log quotes the values of the
  document any more.

## v2.9.138 - 2026-12-15

- Maintenance: a test of the CLI's request timeout no longer fails now and then
  because another test's process kept its output or connection open. The CLI
  itself is unchanged.

## v2.9.137 - 2026-12-15

- Maintenance: the Console's browser suite may take 600 seconds instead of
  180. It had grown to 145 seconds on a development machine, so a slower one
  could stop it before its last checks. The product is unchanged.

## v2.9.136 - 2026-12-15

- Fix: when a tenant's recovery fails on a stored job record that does not
  parse, the server log and `pause_reason` name the record by collection and
  key. When its jobs and its promotion records both fail, the log line has
  both errors. Job routes answer 503 for such a record, as the promotion
  routes do, instead of 500.
- Security: the error about a stored job or promotion record that does not
  parse no longer quotes the value found in the record, so record content
  does not reach the server log.

## v2.9.135 - 2026-12-15

- Fix: a mutation whose `RETURN` uses `OLD` or `NEW` now counts those
  documents against the memory budget before it writes the row. `UPDATE`,
  `REPLACE` and `REMOVE` used to hold a document larger than the budget and
  commit. With the default budget of 1 GiB nothing changes for ordinary
  documents.

## v2.9.134 - 2026-12-15

- Documentation: the jobs guide said that the public health routes name a
  tenant whose recovery failed. They name no tenant and give no cause, by
  design. The guide now shows where the tenant and the error are (the server
  log and the tenant's Admin status routes) and which requests stop when job
  or promotion records fail.

## v2.9.133 - 2026-12-15

- Maintenance: the TypeScript client's launcher tests no longer fail on a
  machine too busy to start the stand-in server before the timeout. The client
  itself is unchanged.

## v2.9.132 - 2026-12-15

- Maintenance: the TypeScript client's live-test launcher keeps to its ready
  timeout when a health request hangs or succeeds late, and removes the server
  and its store as after any other failed start. The client itself is
  unchanged.

## v2.9.131 - 2026-12-15

- TypeScript client fix: the `ProtocolError` for a successful reply without a
  `results` array or with an invalid `next_offset` reports the HTTP status
  that was received. `query`, `mutate`, `batch`, `documents.list` and
  `documents.iterate` always reported 200.

## v2.9.130 - 2026-12-15

- TypeScript client fix: `documents.list` and `documents.iterate` check that
  every row of a page is a document with a string `_id` and `_key`. A page
  with a null or incomplete row is refused whole with a `ProtocolError`
  instead of being returned or partly yielded.

## v2.9.129 - 2026-12-15

- Documentation: the CGQL reference no longer lists mutations among what the
  in-memory test executor runs. It refuses them; only a backend in
  `ReadWrite` mode writes. A table shows what each entry point does with a
  read, a write and an `EXPLAIN` of a write.

## v2.9.128 - 2026-12-15

- Console fix: typing `EXPLAIN ANALYZE ANALYZE …`, also with comments, line
  breaks or mixed case between the words, no longer makes the editor's
  automatic check run the query. The repeated word is marked in the editor
  and nothing is sent. Run still executes a valid `EXPLAIN ANALYZE`.

## v2.9.127 - 2026-12-15

- Console fix: when you leave a collection and come back while a create,
  save, embedding or delete is still unanswered, the late answer no longer
  counts a new document twice or puts an older version back over a newer
  save. The collection reads its rows and count again instead, and a draft
  open in the inspector stays open.

## v2.9.126 - 2026-12-15

- Console fix: a search started while a save or an embedding is under way now
  shows the stored document once the server acknowledges the write; it kept
  the version read before it. When two writes of one document are
  acknowledged out of order, the console reads the document back instead of
  showing the older answer.

## v2.9.125 - 2026-12-15

- Console fix: the collection screen no longer keeps every version of a
  document you save, embed or delete while the search text stays the same.
  A long editing session held a full copy per save; now only what a search
  still in progress needs is kept, and only its newest version.

## v2.9.124 - 2026-12-15

- Documentation (Enterprise, multi-tenant): the jobs guide explains the first
  request to a tenant after a start. It runs the recovery that startup
  deferred, which can repair the job catalog and promotion heads, also when
  the request is a read or a recovery preview. The preview itself writes no
  record.

## v2.9.123 - 2026-12-15

- Documentation: the jobs guide, the promotion guide and the API reference now
  say which recovery request has a preview. Only `POST /api/admin/jobs/recover`
  takes `dry_run`; `POST /api/admin/promotions/recover` always applies and
  ignores a request body. The OpenAPI document lists the 409 of a refused
  preview and marks the jobs route's body as required.

## v2.9.122 - 2026-12-15

- CLI fix: an option whose value is missing no longer takes the next option as
  its value. `cognigraph job archive --reason --dry-run`, which a shell makes
  of an empty unquoted variable, archived jobs instead of previewing; it is
  now a usage error (exit 2) and sends nothing. The same holds for every
  option of every command. Any other text is still a value, also one that
  starts with dashes.

## v2.9.121 - 2026-12-15

- Enterprise: a tenant created again under the name of a deleted one no
  longer inherits its recovery failure, which made
  `POST /api/admin/jobs/recover` with `dry_run` answer 409. Activating a
  suspended tenant, which recovers it, now ends that failure too.

## v2.9.120 - 2026-12-15

- Data-integrity fix (Enterprise, multi-tenant): a job submitted or retried
  while an Admin's recovery of a fenced tenant was finishing could be left out
  of the next startup's recovery and wait, queued, for the tenant's next
  request. Recovery now settles which tenants hold unfinished work under the
  same lock as job admission.

## v2.9.119 - 2026-12-15

- Changed results: `ABS`, `FLOOR`, `CEIL` and `ROUND` of an integer, and
  `TO_NUMBER` of a string of digits, now give an integer, exact over the
  whole 64-bit range. `ABS(-5)` is `5`, not `5.0`, and
  `TO_NUMBER("9007199254740993")` is that number, not `9007199254740992.0`.
  Doubles still give doubles.

## v2.9.118 - 2026-12-15

- Changed results: `SUM` and `AVG`, as functions and in `COLLECT … AGGREGATE`,
  add integers exactly and round the total once. Integers above 2^53 that
  cancel now leave the right rest: `SUM([9007199254740993,
  -9007199254740992])` is 1, not 0. A sum that passes 2^53 on the way, or that
  mixes integers and doubles, can differ in its last digits from before. The
  result is still a double, and sums of doubles alone are unchanged.

## v2.9.117 - 2026-12-15

- Documentation: the CGQL reference now says that an `UPSERT` search over the
  source-row cap or the memory budget is refused before its own row is
  written, and that rows the statement wrote before it stay written.

## v2.9.116 - 2026-12-15

- Fix: the paths a traversal fetches for each outer row
  (`FOR s IN … LET t = (FOR v, e IN 1..1 OUTBOUND s links …)`) now count
  against the query's memory budget for as long as they are kept, once per
  distinct start. An edge the query does not name is no longer kept, and rows
  share the vertices and edges instead of copying them.

## v2.9.115 - 2026-12-15

- Fix: an `UPSERT` that finds its document by `_key` now counts that document
  against the query's memory budget, as one found by a scan already did. Over
  the budget, the row is refused before it is written.

## v2.9.114 - 2026-12-14

- Fix: `SLICE` truncates a negative fractional start or length toward zero
  before counting from the end, as documented: `SLICE([1,2,3], -1.5)` is
  `[3]`, not `[2,3]`.

## v2.9.113 - 2026-12-14

- Fix: when the first `DOCUMENT()` lookup or correlated traversal of a batch
  uses up the query's time budget or the query is cancelled, the other reads
  of that batch are no longer sent.

## v2.9.112 - 2026-12-14

- Fix: on paged storage a traversal in any direction no longer returns one
  path twice when a self-loop is moved to another vertex while it runs.

## v2.9.111 - 2026-12-14

- Fix: a `VECTOR_SEARCH` query whose time budget is already spent when the
  search would start, or that has been cancelled, now stops without starting
  the search.

## v2.9.110 - 2026-12-14

- Fix: a `FOR` loop whose source is chosen by a field that `DOCUMENT()` reads
  (`FOR y IN (DOCUMENT(id).n == 7 ? [1] : 42)`) no longer fails as if the
  scalar branch had been taken before the document was fetched.

## v2.9.109 - 2026-12-14

- Documentation: the retrieval guide now says that a cache-assisted
  graph-augmented answer is sorted by `fused_score`, so a row with a lower
  `score` can come first, and that `score` keeps its fresh value.

## v2.9.108 - 2026-12-14

- Fix: a hybrid search whose weights make a fused score overflow is now refused
  with 400 instead of answering, and caching, a `null` score.

## v2.9.107 - 2026-12-14

- Fix: accepted rank hints no longer reorder graph facts traced over
  application edges, where the response already reports them as inert; they
  reweight only facts in the `facts` collection.

## v2.9.106 - 2026-12-14

- Fix: a vector search on resident storage with sidecar vectors no longer
  returns a document whose model or content belongs to one revision with the
  score of another revision's vector while a write to it is being applied.

## v2.9.105 - 2026-12-14

- Fix: a semantic or hybrid search no longer receives another query's cached
  answer as a perfect match when that cache entry is replaced while the
  search is looking it up.

## v2.9.104 - 2026-12-14

- Documentation: the HTTP reference now separates whether an index can
  answer equality filters (`used_for_reads`) from whether a given filter
  uses it, and names the cases that scan: a legacy index over `_vector`,
  `null`, arrays and objects, and lookups over 256 value combinations.

## v2.9.103 - 2026-12-14

- Documentation: the CLI and recovery guides now give the same three
  `store check` outcomes in the same order: 3 when any row cannot be read,
  4 when every row can be read but some share a unique value, 0 otherwise.

## v2.9.102 - 2026-12-14

- Fix: `import --from-arangodump` accepts a long `--report` name beside the
  store, up to the longest name the directory allows, where it refused one
  over about 195 bytes; a name that only differs from the store's by case or
  Unicode form is still refused where the filesystem folds names.

## v2.9.101 - 2026-12-14

- `cognigraph export` now checks collection types and the shape of the
  `indexes` array before publishing a backup. Import still validates each
  index definition. See v2.9.97 for recovery of legacy index names.

## v2.9.100 - 2026-12-14

- Fix: `store check` escapes the names it prints, so a collection, index or
  key that holds a tab, a line break or a backslash keeps its record on one
  line and can be read back exactly. Ordinary names print as before.

## v2.9.99 - 2026-12-14

- Documentation: the storage guide now says that each unique index over
  `embedding` costs one pass over its collection's rows every time a store
  opens. Other unique indexes still open from their stored entries.

## v2.9.98 - 2026-12-14

- Fix: declaring an index again on a collection that a store written before
  v2.9.82 lists only through that declaration now creates the collection, as
  a first declaration does. Until then the index listing reports that the
  declaration serves no reads.

## v2.9.97 - 2026-12-14

- Fix: an index declared without a name on a field containing `/` or NUL is
  refused (400, asking for a name) instead of being stored under a generated
  name that made its collection's export fail to import. A store that already
  has such an index logs a warning when it opens, and an import of its export
  names the index to rename.

## v2.9.96 - 2026-12-14

- Fix: a backup of a store written before v2.9.45 that still holds an index
  over the `_vector` read marker restores again. Exports leave that index
  out, and imports skip it with a warning, including exports taken by
  earlier releases.

## v2.9.95 - 2026-12-14

- Data-integrity fix: in a store whose rows already shared a value under a
  unique index over `embedding` (possible in resident stores written before
  v2.9.45), changing or removing one of those rows, directly or in a batch,
  no longer lets a new row take the value while another still holds it.

## v2.9.94 - 2026-12-13

- Maintenance: removed an empty editor leftover from the cache crate, and
  the public distribution check now refuses editor, patch and macOS
  leftover files (such as `.new`, `.orig`, `.rej`, `.bak`, swap files and
  `.DS_Store`). No change to the server, console or client.

## v2.9.93 - 2026-12-13

- Maintenance: the Enterprise tenant lifecycle tests close their stores
  before removing their temporary directory, so a store finishing its
  index save no longer leaves the directory behind. No change to the
  server, console or client.

## v2.9.92 - 2026-12-13

- Maintenance: the repository's changelog tooling tests remove every
  temporary checkout they create; before, a test that built two left one
  behind on each run. No change to the server, console or client.

## v2.9.91 - 2026-12-13

- Maintenance: the TypeScript client's live-test launcher stops the server
  and removes its temporary store when a start fails (a binary that cannot
  run, a server that exits, or one that never becomes ready). No change to
  the server or the client package.

## v2.9.90 - 2026-12-13

- Accessibility: the query console's bind variables field is named by its
  visible label, so screen readers announce it as "Bind variables" and a
  click on the label puts the cursor in it.

## v2.9.89 - 2026-12-13

- Performance: a graph traversal whose start is fixed no longer builds and
  keeps the path, or the edge, when the query does not name it, as a
  traversal that starts from each row already did; such queries run faster
  and use less of the query memory budget. Results are unchanged.

## v2.9.88 - 2026-12-13

- Fixes: `cognigraph store check` also lists rows that share a value under a
  unique index, which an earlier version could write under a unique index
  over `embedding`, with their collection, index and keys, and exits 4 when
  every row can be read; the recovery guide says how to resolve them.

## v2.9.87 - 2026-12-13

- Maintenance: each Enterprise materialized-repair test gets a temporary
  directory of its own, so tests that start in the same millisecond no longer
  share one and fail at random. No change to the server.

## v2.9.86 - 2026-12-13

- Fixes: the in-memory reference engine of the query crate refuses an empty
  `VECTOR_SEARCH` query vector, or one whose length no stored vector has,
  with Native's validation error; it used to return no rows.

## v2.9.85 - 2026-12-13

- Fixes: the in-memory reference engine of the query crate gives a
  traversal's path the same `score` as Native (edge confidences times 0.8
  per edge, 1.0 at depth zero); it used to leave it out. The CGQL reference
  now describes the path's fields.

## v2.9.84 - 2026-12-13

- Fixes: `IS_SAME_COLLECTION` returns null for an id with an empty
  collection or key (`c/`, `/a`), as `PARSE_IDENTIFIER` does; it used to
  answer true or false for them.

## v2.9.83 - 2026-12-13

- Fixes: in the in-memory reference engine of the query crate, `DOCUMENT()`
  now sees a collection that was replaced or added after an earlier lookup;
  it used to keep answering from the rows it first read.

## v2.9.82 - 2026-12-13

- Fixes: declaring a non-unique index on a collection that does not exist
  now creates it as an empty document collection, as a unique constraint
  does, so the catalog, reads and exports agree; such a declaration used to
  answer indexed reads for a collection nothing else could see.

## v2.9.81 - 2026-12-13

- Fixes: a Native filtered read with a limit of zero returns no rows on
  every lookup path; one answered from the primary key or an index returned
  one row. Queries and the HTTP API never ask for a zero limit.

## v2.9.80 - 2026-12-13

- TypeScript client: `login` is never retried, even when its options carry
  `idempotent: true`, so a shared options object cannot repeat a sign-in.

## v2.9.79 - 2026-12-13

- TypeScript client: `login`, the document and index helpers and `health`
  raise a `ProtocolError` for a success reply that is empty or lacks the
  fields they return, instead of returning `undefined` values; a document's
  own fields are passed through unchecked.

## v2.9.78 - 2026-12-13

- TypeScript client: `documents.iterate` and `documents.list` refuse a
  page whose next offset does not follow it with a `ProtocolError`, so a
  stale or malformed reply can no longer repeat a page or loop without end.

## v2.9.77 - 2026-12-13

- Query console: automatic validation never runs a query, even with a
  comment between EXPLAIN and ANALYZE or a query that starts with ANALYZE,
  which is now marked in the editor.

## v2.9.76 - 2026-12-13

- Bind variables in the query console keep the numbers as typed: an integer
  beyond 2^53 or at the 64-bit limits, or a float such as 1.0, is sent
  exactly instead of being rounded; a browser that cannot keep a number
  exactly now refuses it with a message.

## v2.9.75 - 2026-12-13

- A collection search in the console no longer undoes a save, embedding or
  deletion made while its text search was still running: the late text
  result is shown with those writes applied.

## v2.9.74 - 2026-12-13

- After a document is deleted in the console the collection page and count
  are read again from the server, so the row that moves up from the next
  page is shown, an emptied last page steps back, and the count stays right
  when the document was already gone.

## v2.9.73 - 2026-12-13

- The console no longer applies a document save, creation, embedding or
  deletion to another collection when its response arrives after you have
  moved to that collection; the write still completes in the collection it
  was made in, and its notice names that collection.

## v2.9.72 - 2026-12-12

- A persistent query cache opened with a lower
  `COGNIGRAPH_QUERY_CACHE_MAX_ENTRIES` than it was written with drops its
  oldest query vectors on open, instead of keeping every row until the next
  write.

## v2.9.71 - 2026-12-12

- In hybrid search a leg weighted 0 (`vector_weight` or `side_view_weight`,
  as `bm25_weight` already did) adds no rows: a document only that leg found
  is no longer returned at score 0, and when every leg weighs 0 the answer
  is empty.

## v2.9.70 - 2026-12-12

- A hybrid search answer whose side-view leg was skipped is no longer
  stored in the query cache, so a repeat runs the side-view leg again and
  still reports `side_views: "skipped: …"`, and an outage that has cleared
  is not replayed.

## v2.9.69 - 2026-12-12

- Cached query vectors are keyed on the model and on how input hints mark a
  query, so turning `COGNIGRAPH_EMBEDDING_INPUT_HINTS` on or off embeds each
  query again instead of replaying a vector made the other way. A persistent
  query-cache file written by an earlier release is emptied once when it is
  opened.

## v2.9.68 - 2026-12-12

- A cached search answer is reused for its own query text only when the new
  query vector is as similar to the cached one as the cache thresholds
  require: two queries that normalize alike but embed differently (such as
  "IT" and "it") each get the answer their own vector finds.

## v2.9.67 - 2026-12-12

- `MIN` and `MAX`, as functions and as `COLLECT` aggregates, return one of
  their input numbers as given, compared by exact value: an integer above
  2^53 is no longer rounded, and an integer result stays an integer.

## v2.9.66 - 2026-12-12

- The documents `DOCUMENT()` fetches count against the query memory budget
  for as long as the query keeps them, each distinct document once.

## v2.9.65 - 2026-12-12

- A mutation's `RETURN` values count against the query memory budget like a
  read's results. Rows written before the budget is exceeded stay written.

## v2.9.64 - 2026-12-12

- An `UPSERT` whose search has a `null` field reads no more candidates than
  the source-row budget allows and counts them against the memory budget;
  over either budget it fails before its row is written.

## v2.9.63 - 2026-12-12

- A query whose time budget runs out, or that is cancelled, while one source
  is being read no longer starts the next scan or traversal before it stops.

## v2.9.62 - 2026-12-12

- A subquery with a bare `COLLECT … INTO` captures the enclosing variables
  of each row whether or not it also names one of them, so adding a filter
  that reads an outer variable no longer changes the captured rows.

## v2.9.61 - 2026-12-12

- A bare `COLLECT … INTO` no longer captures names the query never wrote:
  the result of an inline subquery and the edge and path of a traversal
  that did not name them are left out of each captured row.

## v2.9.60 - 2026-12-12

- `RETURN DISTINCT` after an INSERT, UPDATE, REPLACE, UPSERT or REMOVE
  returns each distinct value once, as it does for a read; every row is
  still written.

## v2.9.59 - 2026-12-12

- Arithmetic and other typed expressions on a `DOCUMENT()` field no longer
  fail with "expected numeric value" before the document is fetched:
  `RETURN DOCUMENT("c/a").n + 1` answers from the stored value, in queries
  and under `EXPLAIN ANALYZE`.

## v2.9.58 - 2026-12-12

- CGQL integer arithmetic stays exact across the whole signed and unsigned
  64-bit range: `9223372036854775809 - 9223372036854775808` is `1`, and a
  result up to 2^64 - 1 stays an integer instead of becoming a double.

## v2.9.57 - 2026-12-12

- Declaring an index over HTTP reports the definition the request stored,
  under its own name, even when another index covers the same fields.
  Dropping an index by the reported name no longer removes an earlier one.

## v2.9.56 - 2026-12-12

- An equality filter on many numeric fields no longer lists every
  combination of equal number spellings before choosing an index. An index
  whose lookup would read more than 256 value keys is skipped for a
  narrower one or a scan, with the same rows, so such a filter stays fast
  and small in memory.

## v2.9.55 - 2026-12-12

- Data-integrity fix: a full-text search of a paged store reads the
  documents of its hits from the same store revision its index was built
  for, so a hit never carries text written after it was scored. This also
  applies to the text side of hybrid search.

## v2.9.54 - 2026-12-12

- Data-integrity fix: a traversal of a paged store that runs while an edge
  is moved to other vertices no longer returns a step over that edge from a
  vertex it no longer touches. Every returned step's edge connects its two
  vertices in the requested direction.

## v2.9.53 - 2026-12-12

- Data-integrity fix: an index over the read-only `_vector` field, which a
  store could record before v2.9.45, no longer hides documents from equality
  filters on that field. It answers no lookup and enforces nothing, the
  filter reads the rows themselves, and opening the store logs a warning
  naming the index so it can be dropped.

## v2.9.52 - 2026-12-12

- Maintenance: the Enterprise promotion tests read the executable they pin
  once per test process, so a build that relinks the test binary while they
  run no longer makes them fail. No change to the server.

## v2.9.51 - 2026-12-12

- Data-integrity fix: a server that keeps its data in memory now refuses a
  document key or collection name containing the NUL character, as the
  persistent storage modes always have, so its export imports into a
  persistent store.

## v2.9.50 - 2026-12-12

- Data-integrity fix: a snapshot import refuses, with nothing written, a
  collection entry that is not an object or that gives `type` other than
  "document" or "edge", `indexes` that is not an array or `documents` that is
  not a key-to-document map; such an entry used to import as an empty
  collection. `cognigraph import` checks this before it sends the first part.

## v2.9.49 - 2026-12-12

- Data-integrity fix: an atomic batch (`POST /api/batch`, Lua and every
  other batch caller) whose `update` merges anything but a JSON object is
  refused with 400 and writes nothing; the update used to be ignored while
  the rest of the batch committed.

## v2.9.48 - 2026-12-12

- Fix: a retried job in a multi-tenant server is recovered at the next start
  even when its tenant sends no request; a retry now records the tenant as
  holding work before queuing the job, and is refused, changing nothing, when
  that record cannot be written.

## v2.9.47 - 2026-12-12

- Data-integrity fix: a job-recovery dry run (`POST /api/admin/jobs/recover`
  with `dry_run`) of a tenant fenced by a failed recovery is refused with 409
  and changes nothing; it used to retry the recovery, which could lift the
  fence and run queued work. Only the apply call retries it.

## v2.9.46 - 2026-12-12

- Data-integrity fix: an integer beyond the exact range of a double that a
  Lua script assigns to a field which held a whole-valued float is written,
  returned and bound as the same integer; it used to be rounded to a float.

## v2.9.45 - 2026-12-12

- Data-integrity fix: a unique constraint declared over the `embedding`
  field of existing documents now holds in every storage mode; in-memory and
  resident stores used to build it without those vectors and admit a
  duplicate. Opening a store rebuilds such a constraint from the stored rows
  and logs any rows that already share a value. An index over the read-only
  `_vector` field is refused.

## v2.9.44 - 2026-12-12

- Data-integrity fix: `cognigraph import --from-arangodump` refuses a
  `--report` or `--output` inside the dump directory, and a `--report` that
  names the store under another spelling (a symlink, or another case on a
  filesystem that folds case), before anything is read or written. A dry run
  or an import can no longer replace a dump file or the new store with its
  report.

## v2.9.43 - 2026-12-12

- Data-integrity fix (Enterprise): a space type's `id` must equal its key.
  Draft acceptance refuses an edited draft that names another space, and
  ingestion, durable jobs and the other space-loading paths refuse a stored
  space type or a queued job whose space differs from the one requested, so
  ingestion can no longer replace another space's chunks or remove its facts.

## v2.9.42 - 2026-12-12

- Tooling: two generic agent skills, `fresh-code-review` (a full review of
  the repository by a reviewer that has not seen it) and `changes-review` (a
  review of what changed since the last recorded review or a named commit).
  Both record verified findings as issues and work for any language.
- Documentation: the agent instructions describe release-tag pushes, the
  registry of configuration names and Docker Hub as the only distribution
  channel.
- Dependencies: `tokio` 1.54.2, `aws-lc-rs` 1.20.0 (`aws-lc-sys` 0.48.0),
  `indexmap` 2.15.0 and `socket2` 0.6.7; the image builder moves to the
  current `rust:1-alpine` digest.

## v2.9.41 - 2026-12-11

- Dependencies: `rustls` 0.23.49.

## v2.9.40 - 2026-12-11

- Tooling: the push hook accepts a release tag on a commit already on
  `develop` or `main`, including `main`'s promotion merge, without a version
  bump, and its checks skip dependency freshness for it (advisories still
  run), so a dependency released after integration no longer blocks tagging
  that version.
- Dependencies: `@babel/runtime` 8.1.7 and 7.29.19 in the console (indirect); `tracing-core` 0.1.37, `tracing-attributes` 0.1.32, `mio` 1.2.6 and `socket2` 0.6.6.

## v2.9.39 - 2026-12-11

- CI: runs for a push to `develop` or `main` no longer check dependency
  freshness, so a release published after a pull request passed no longer
  turns the branch red; pull requests, dispatched runs, local pushes and the
  daily dependency drift run still check it.
- CI: the image builds start beside the Rust, UI and Native job instead of
  after it, so a pull request's checks finish sooner; publishing still needs
  both.

## v2.9.38 - 2026-12-11

- Tooling: a `ci-preflight` agent skill lists the checks to run before a
  push or merge that the local suites cannot cover (toolchain, dependency
  releases, runner tools, file order on Linux), and how to triage a red CI
  run by its signature.

## v2.9.37 - 2026-12-11

- Dependencies: `cc` 1.14.0 and `find-msvc-tools` 0.1.18 (build time only).

## v2.9.36 - 2026-12-11

- Console: the CGQL and Lua editors no longer strip a line break that ends
  text typed over a selection running to the end of the query. CodeMirror
  6.44.3 no longer adds a line break to the first edit, so the editor filter
  that removed it is gone.
- Dependencies: `@playwright/test` 1.66.0.

## v2.9.35 - 2026-12-10

- Performance: a text search no longer writes its index to disk before it
  answers. The index is built in memory and a copy is saved in the
  background for the next start, so search after a write in the resident
  and paged persistent modes is as fast as in an in-memory store, also
  under heavy disk load. A clean shutdown waits for the last save; a copy
  left half-written by a crash is removed when the store opens.
- Helm chart 0.5.2: the README lists the `.tantivy.tmp` copies kept on the
  volume.
- Dependencies: `@codemirror/view` 6.44.3.

## v2.9.34 - 2026-12-10

- Fixes: paged storage with any vector mode other than sidecar vectors, and
  a malformed `OPENAI_BASE_URL`, are refused at start (exit 78) instead of
  failing after the server is up.
- Helm chart 0.5.1: `storage.cacheBytes: 0` is passed to the server instead
  of being treated as unset; the chart README says to install from `main`,
  where the default image tag is published.
- Console: a link to a document opens it without waiting for the
  collection's first text search; the hybrid results line shows the BM25
  weight applied and the term coverage; tenant, neuron, search, embed and
  restore explanations match the server.
- TypeScript client 0.3.0: upsert batch operations, `UnprocessableError`
  and `QueryBudgetError` for 422 answers, and no retry of a 503 for an
  unconfigured provider.
- Docs: Enterprise-only pages and sections are marked; the CGQL and HTTP
  reference, operations, governance, jobs and authentication guides,
  examples and DataOps guides, and architecture, benchmark and verification
  pages now match the code.
- Dependencies: `@types/node` 26.6.12.

## v2.9.33 - 2026-12-10

- Tooling: the public-boundary check lists its findings in path order on
  every platform, so its report and tests read the same on Linux and macOS.

## v2.9.32 - 2026-12-10

- Docs: the DataOps guides and code comments no longer quote measurements
  that have no published benchmark page, and no public file points at
  internal records.
- Tooling: the public-distribution check also refuses Google Cloud project
  ids and paths into internal records, and a new check applies the same rules
  to the website and organisation-profile repositories.

## v2.9.31 - 2026-12-10

- Dependencies: `hyper-util` 0.1.22, with `system-configuration` 0.8 and the
  `windows-*` crates it now uses.

## v2.9.30 - 2026-12-09

- Docs: the embedding recall benchmark page adds results for the BM25
  evidence weight that hybrid search uses by default since 2.9.26 (it now
  matches vector-only search for queries in another language) and for
  Gemini query hints (no measurable effect), and no longer says Gemini
  cannot run on Vertex AI.
- Dependencies: `react-router` 8.5.4 in the console.

## v2.9.29 - 2026-12-09

- CI: the Apple Silicon build runs on pull requests and dispatched runs, and
  no longer again on the push that merging a pull request makes; the
  required check still fails when that build fails or is cancelled.

## v2.9.28 - 2026-12-09

- Tests: the read-cost check for text search no longer fails at random
  when the text index happens to be built as one segment instead of two; it
  still fails if a search copies a stored vector.

## v2.9.27 - 2026-12-09

- Console: each notice stays on screen for its full time; a second notice no
  longer cuts the first one short or replaces it, and the same notice raised
  several times at once is shown once.
- Docs: the README and the running guide name 2.9.24 as the first release
  published on Docker Hub for both `linux/amd64` and `linux/arm64`.

## v2.9.26 - 2026-12-09

- Hybrid search: the BM25 leg is now weighted by how much of the query the
  collection's vocabulary knows (`bm25_weight_mode: "evidence"`, the new
  default). A query whose words the documents mostly do not use, such as one
  in another language, no longer lets noisy text matches outrank the vector
  results; below half coverage the leg is left out. Responses report
  `bm25_weight_applied` and `bm25_term_coverage`. Send
  `"bm25_weight_mode": "fixed"` for the previous behaviour.

## v2.9.25 - 2026-12-09

- Gemini embeddings and the Gemini completion and side-view lanes can run on
  Vertex AI with Google Application Default Credentials instead of an API
  key: set `COGNIGRAPH_GEMINI_VERTEX_PROJECT` (and optionally
  `COGNIGRAPH_GEMINI_VERTEX_LOCATION`). Credentials come from
  `GOOGLE_APPLICATION_CREDENTIALS`, the gcloud ADC file or the metadata
  server; credentials that cannot give a token stop the start with exit
  status 78. See `docs/operations/gemini-vertex.md`.

## v2.9.24 - 2026-12-09

- Docker images: publication accepts the build attestation that Docker 29
  attaches to each image, and checks that every attestation describes an
  image of the same index. The 2.9.21 publication stopped on it: the
  `cognigraph/cognigraph` and `cognigraph/cognigraph-enterprise` 2.9.21
  tags on Docker Hub are incomplete, `latest` was not moved, and 2.9.24 is
  the release to pull.
- Dependencies: `serde` 1.0.230.

## v2.9.23 - 2026-12-08

- The embedding recall benchmark page has December 2026 results: DashScope,
  Granite R2, BGE-M3 and Qwen3 (with and without query hints) on a local
  sidecar, every model under the `parent_hits` modes, and
  `text-embedding-3-large` at 1536 to 256 dimensions. Under the default
  `best`, hybrid search ranks queries in another language than the
  documents well below vector search; the page says what to use instead.
- The recall harness can measure Gemini on Vertex AI through a loopback
  bridge, and checks the vector size it asked for against the stored one.

## v2.9.22 - 2026-12-08

- Enterprise: an invalid completion, side-view, judge or partner-judge
  setting (an unknown provider, or a provider without its key) now stops the
  start like every other refused setting: one line naming the variable and
  exit status 78. It used to panic and exit 101.

## v2.9.21 - 2026-12-08

- Dependencies: `schannel` 0.1.31, the Windows TLS crate, which is not
  compiled into the Linux or macOS builds.
- The pre-push gate no longer passes git's repository variables to the
  suites it runs. A push from a linked worktree could otherwise let the
  tooling tests write commits and settings into the real repository.
- `task client` runs its live tests against the server where cargo built it,
  including under `CARGO_TARGET_DIR`.

## v2.9.20 - 2026-12-08

- `COGNIGRAPH_EMBEDDING_DIMENSIONS` asks the embedding model for vectors of
  that size, for stored texts and search queries alike, with the `openai`
  provider (including OpenAI-compatible endpoints) and `gemini`. Smaller
  vectors use less memory; re-embed what the provider stored after changing
  it. A response of another size is refused, and the `ollama` provider
  with the setting stops the start.

## v2.9.19 - 2026-12-08

- The embedding recall harness has entries for Qwen3-Embedding 8B and BGE-M3
  served by a local OpenAI-compatible sidecar (Qwen3 with and without input
  hints) and for DashScope `text-embedding-v4` and `text-embedding-v3`
  through their OpenAI-compatible endpoint, read from `DASHSCOPE_API_URL`
  and `DASHSCOPE_API_KEY`.

## v2.9.18 - 2026-12-08

- A verification harness checks Enterprise side views against a local
  OpenAI-compatible embedding sidecar: side-view generation, hybrid search
  and directed construction, with the completion provider on its own
  endpoint and no credentials sent to the sidecar.

## v2.9.17 - 2026-12-08

- Signed promotion governance (Enterprise): a rejection is now final for its
  evidence. A later promote, reject or rollback to the same bundle answers
  409; register new evidence instead. Stored histories still load.
- Governance principal ids must be registered in canonical form (NFC, no
  surrounding whitespace, lower case; 400 otherwise), duty separation
  compares that form, and one user account can hold only one principal (409).
- A signed policy revision can pin `minimum_authority_generation` (`M18` to
  `M23`); evidence of an older generation is refused with 409. Revisions
  without the field are unchanged.

## v2.9.16 - 2026-12-08

- Semantic Neurons follow a fixed review lifecycle: accept or reject a
  proposed neuron, retire an accepted one. Any other move, including
  accepting twice, answers 409 and changes nothing. Every transition, the
  judge's automatic acceptance included, is appended to the neuron's
  `review_history`, so earlier reviewers and notes are no longer
  overwritten.

## v2.9.15 - 2026-12-08

- Hybrid search now counts only each document's best chunk hit per retrieval
  leg (`parent_hits: best`) by default, so a document with many matching
  chunks no longer outvotes the text leg. Pass `parent_hits: sum` for the
  previous ranking; it can rank better when queries and documents are in
  different languages. Cached results from the old default are not reused.

## v2.9.14 - 2026-12-08

- CI, the toolchain canary and the daily drift check run on the Ubuntu 26.04
  runner images (x64 and arm64), still pinned by name rather than following
  `ubuntu-latest`.

## v2.9.13 - 2026-12-08

- The Docker image builds compile both editions in one shared builder stage,
  so building the Community and Enterprise images together compiles the
  dependencies once. Every base image is pinned by digest, and
  `task dependencies` reports a pin that has fallen behind its tag.

## v2.9.12 - 2026-12-08

- The embedding recall harness can measure a model served by a local
  OpenAI-compatible sidecar (`--sidecar-url`), with entries for both IBM
  Granite Embedding Multilingual R2 sizes, and checks that the server really
  used the separate embedding endpoint.

## v2.9.11 - 2026-12-08

- Artifact custody restore can add a bundle to a tenant scope that already
  exists: it verifies the blobs already there, adds only the missing ones and
  never replaces a file, so one restored scope serves several evidence
  records. The restore receipt (now version 2) lists which blobs were added
  and which were already present.

## v2.9.10 - 2026-12-08

- Security: the server no longer allows every origin by default. Browser
  pages on other origins can call the API only when
  `COGNIGRAPH_CORS_ALLOWED_ORIGINS` lists them (or `*`); the embedded
  console is unaffected. Set it to the console's origin for the split-port
  development setup. Preflights now name `Authorization` instead of `*`,
  so a listed page can send its token.

## v2.9.9 - 2026-12-08

- A daily CI run checks `develop` and `main` for new security advisories
  and compatible dependency releases, so drift is reported within a day
  instead of at the next push.

## v2.9.8 - 2026-12-08

- Embeddings can use their own OpenAI-compatible endpoint, such as a local
  Text Embeddings Inference sidecar: `COGNIGRAPH_EMBEDDING_BASE_URL` and an
  optional `COGNIGRAPH_EMBEDDING_API_KEY`. The completion key is never sent
  there, and no `Authorization` header is sent without a key. The
  `openai` embedding provider without any key now stops the start.

## v2.9.7 - 2026-12-08

- `COGNIGRAPH_EMBEDDING_INPUT_HINTS=true` marks search queries and stored
  texts the way embedding models trained for asymmetric retrieval expect
  (Gemini and Qwen3 embeddings). Off by default; turning it on means
  re-embedding what the provider stored.

## v2.9.6 - 2026-12-08

- Hybrid search takes `parent_hits` (`sum`, `best` or `collapsed`): how a
  leg's several chunk or side-view hits for one document count in the fused
  score. The default, `sum`, keeps the current ranking.

## v2.9.5 - 2026-12-08

- Test suite only: the login layout browser test allows sub-pixel layout
  differences between platforms.

## v2.9.4 - 2026-12-08

- CI only: the Apple Silicon smoke job and the image publication job install
  Bun before running their checks.

## v2.9.3 - 2026-12-08

- Test suite only: the console browser tests check the read-only vector marker
  and expect a tenant admin's `/metrics` request to be refused.

## v2.9.2 - 2026-12-08

- Verification only: the Native release checks expect the typed 422 answer
  for a Lua query that exceeds its row budget.

## v2.9.1 - 2026-12-08

- Security: `serde_json` 1.0.157 fixes a stack overflow when parsing deeply
  nested untrusted JSON and a missed validation of raw values
  (RUSTSEC-2026-0650, RUSTSEC-2026-0649). Other dependencies refreshed to
  their current releases.

## v2.9.0 - 2026-12-08

- Reads now say when a document has a stored vector: a read-only
  `_vector: {"dimension": n}` field, in every storage mode. The console uses
  it to show embedding state again. Writing back a document as it was read
  (for example a `PUT` or a CGQL `REPLACE` of the read) keeps its vector.
  `_vector` is reserved and never stored.

## v2.8.2 - 2026-12-08

- Test suite only: the CLI request-timeout tests now fail after a fixed bound
  instead of hanging when a test connection stalls.

## v2.8.1 - 2026-12-08

- A CGQL traversal start that calls `DOCUMENT()` without reading a variable is
  refused with a message that says how to write it, and a start that is not a
  string names what it got instead of reporting an unknown identifier.

## v2.8.0 - 2026-12-08

- Reads no longer return a document's stored `embedding` in any storage
  mode: document reads, listings, search results, traversals and CGQL leave it
  out, while vector search still uses it and a snapshot export keeps it. The
  search routes refuse `include_embedding: true`. In the default embedded
  mode vectors are held packed, which cuts resident memory for embedded
  documents to about a third.

## v2.7.271 - 2026-12-08

- An Admin's snapshot export no longer includes host-admin accounts, their
  tokens or tenant records, and import refuses a snapshot that holds them.
  After a restore the host-admin comes from `COGNIGRAPH_HOST_ADMIN_PASSWORD`.

## v2.7.270 - 2026-12-08

- More tests for token and session lifetimes at their 100-year limit. No
  behaviour change.

## v2.7.269 - 2026-12-08

- New offline CLI commands `store check`, `store export-row` and
  `store remove-row` repair a store that holds a document row the parser
  cannot read, such as one nested deeper than the current depth limit,
  without a server and without replacing any file.

## v2.7.268 - 2026-12-08

- Source comments in the construction and core crates describe the design on
  its own terms, and the directed-construction tests use a synthetic party
  name.

## v2.7.267 - 2026-12-08

- `LICENSING.md` lists only capabilities the Community binaries ship: index
  lookups and scan pushdown, and the embedding providers named in the
  configuration reference (no Cloudflare or ONNX).

## v2.7.266 - 2026-12-08

- CGQL reference: the query shape, validation rules and logical plan now match
  the language as implemented (any order of `FOR`/`LET`/`FILTER`, hashed
  equality joins, `DOCUMENT()` in correlated traversal starts); the AQL
  migration example keeps `LIMIT @top`.

## v2.7.265 - 2026-12-08

- Documentation: the Lua examples and components guide describe Native as the
  only backend with its storage modes, the components tree matches the source,
  and the contributor instructions run the locked checks for both editions.

## v2.7.264 - 2026-12-08

- Operator documents now name the real derivative files next to a database
  (`.vectors`, `.vectors.tmp`, `.tantivy`) and describe the upgrade to
  storage schema 3: a new database identity, one derivative rebuild, and
  older binaries refusing the upgraded file.

## v2.7.263 - 2026-12-08

- The documentation check now covers every tracked Markdown page and the
  `docs/` paths cited in backticks and Rust comments; stale references to
  renamed pages now point at the CGQL reference, the native storage page and
  the native backend benchmarks.

## v2.7.262 - 2026-12-08

- The console's `.npmrc` no longer points npm at a machine-specific cache
  directory, and the public distribution check refuses home-directory paths
  in tracked configuration files.

## v2.7.261 - 2026-12-08

- TypeScript client: a timeout, connection reset or abort while a response
  body is still arriving now raises `TimeoutError`, `NetworkError` or the
  caller's abort reason, and idempotent reads are retried under the retry
  policy, as for failures before the headers.

## v2.7.260 - 2026-12-08

- The embeddings library ships only the providers the server can be
  configured with (OpenAI-compatible, Ollama, Gemini). Three unused providers
  and the optional ONNX feature were removed, which also drops 52 packages
  from the build's dependency tree.

## v2.7.259 - 2026-12-08

- `cognigraph --token-file FILE` (or `-` for standard input) supplies the
  bearer token without putting it on the command line; `--token` still works
  and prints a warning. A password typed at a terminal is no longer shown.
- `cognigraph --help` lists every command and flag in both editions,
  including `index` and the dump import limits, and the exit codes.

## v2.7.258 - 2026-12-08

- `cognigraph references repair` refuses the construction refusal ledger, like
  the other generated collections. The reference repair guide now says import
  is additive: it overwrites matching documents and never deletes absent ones.

## v2.7.257 - 2026-12-08

- The query embedding cache is keyed on the exact query text, so differently
  cased queries no longer share a vector. A cached vector of the wrong length
  is ignored, and the persistent cache file keeps at most
  `COGNIGRAPH_QUERY_CACHE_MAX_ENTRIES` embeddings. A persistent cache file
  from an earlier release is emptied when the server starts.

## v2.7.256 - 2026-12-08

- The ArangoDB dump importer resolves edges in one pass with key lookups
  (200,000 edges: 17 s to about 1 s in a debug build), lists at most 100
  unresolved edges per collection with a total, and no longer reports edges
  into a collection whose name it refused.

## v2.7.255 - 2026-12-08

- The OpenAPI agreement tests now compare the HTTP methods of every route in
  both editions and cover router fragments merged inside route modules.

## v2.7.254 - 2026-12-08

- Artifact custody `create` and `restore` remove the partial stage a killed
  run left for the same bundle path or tenant scope, report a stage they
  could not remove, and hash each blob twice instead of four times.

## v2.7.253 - 2026-12-08

- Reading Semantic Repair generations or deployments on a tenant that never
  built one no longer creates the repository, so it stays disabled and ingest
  skips its admission scan.

## v2.7.252 - 2026-12-08

- The job list pages by cursor only: `GET /api/jobs?offset=…` and
  `cognigraph job list --offset` are refused with a pointer to
  `next_cursor`, and cursors from before the current format are refused as
  stale. Semantic Repair requests for a tenant whose store cannot be opened
  now report that error instead of "unsupported backend".

## v2.7.251 - 2026-12-08

- A side-view regeneration whose model answers with no questions keeps the
  document's existing side views instead of deleting them.

## v2.7.250 - 2026-12-08

- Neuron proposals fail with an error when the evidence search fails, instead
  of recording refusals for missing evidence. A failed refusal-ledger write
  still returns every refusal, marked unstored, and a refusal already
  recorded by a concurrent request no longer loses the others.

## v2.7.249 - 2026-12-08

- Ingestion refuses a space type whose relation rule names an entity it does
  not declare, before writing anything, instead of writing fact edges to a
  missing entity.

## v2.7.248 - 2026-12-08

- The construction examples use descriptive names (`example-space`,
  `example-notes`); test fixtures were renamed the same way.

## v2.7.247 - 2026-12-08

- The Docker image's health check follows `COGNIGRAPH_PORT`: a container
  started on another port no longer reports unhealthy. Without `--url` or
  `COGNIGRAPH_URL`, the CLI now connects to `127.0.0.1` on
  `COGNIGRAPH_PORT` (3000 when unset).

## v2.7.246 - 2026-12-08

- The TypeScript client and the console refuse a key or collection name of
  `.`, `..` or the empty string before sending: no URL can carry such a
  path segment, so the request would have reached another resource. Use CGQL
  for such documents.

## v2.7.245 - 2026-12-08

- The relation-semantics detector (now `semantics-v2`) and the proposer's
  evidence ranking count an entity name only as a whole word: "mi" inside
  "administered" is no longer the condition MI.

## v2.7.244 - 2026-12-08

- Performance: CGQL `FILTER d._key IN [...]` reads the listed documents by key instead of scanning the collection, and EXPLAIN reports it as a primary-key lookup.
- Performance (Enterprise): building a Semantic Repair generation no longer reloads every stored generation, the deployed generation's entities are checked in one read, governance lists page by key, and promotion validation reads a job shared by several evidence bundles once.

## v2.7.243 - 2026-12-08

- Fix (Enterprise): a stored promotion, evidence, key or attestation record that does not parse now answers 503 naming its collection and key on the promotion status, recovery, import and mutation routes, instead of 500 with only the parser's message.

## v2.7.242 - 2026-12-08

- Fix: a Lua string pattern that backtracks over a long subject (`string.find`, `match`, `gmatch`, `gsub`) now stops at the script's time budget or when the request is cancelled, instead of holding a worker thread until the request timed out and delaying shutdown. Results and error messages are unchanged; a plain `find` now takes time linear in the subject.

## v2.7.241 - 2026-12-07

- Fix: `POST /api/collections` for a collection that already exists with the other type now answers 409 naming the stored type, instead of 200 with the requested type. Writing a document into an edge collection (or the reverse) is refused as "collection `x` is an edge collection, not a document collection".

## v2.7.240 - 2026-12-07

- Fix: a chunk in which a trigger could only match up to the middle of a character whose lower case is longer (such as `İ`) no longer makes the whole ingest batch fail with "invalid evidence span"; that occurrence is skipped and the rest of the batch is ingested. Evidence excerpts in `neuron show` and the review judge are also cut around the right place in such text.

## v2.7.239 - 2026-12-07

- Fix: the library degradation report no longer lists every rule with templated triggers (`{source}`, `{target}`) as a dead pathway, and now reports a rule whose trigger only appears where its sentence gate refuses it. Each rule and accepted hint is checked by grounding it as ingest does.

## v2.7.238 - 2026-12-07

- Fix: a neuron proposal is always stored with the kind its path proposes (`relation_hint` or `relation_blocker`), never pre-reviewed and without alias fields or a boost, whatever the model returned; evidence quotes that do not occur in the documents are dropped, and a proposal with none left is refused.
- Fix: a drafting or answer-evaluation response without its `entities`, `rules` or `facts` array now fails the request instead of producing an empty draft or an answer that counts as clean restraint.

## v2.7.237 - 2026-12-07

- Fix: CGQL refuses a subquery in a mutation's `RETURN` with its own error. It used to run before the write, so it could not see `NEW` or `OLD` and counted documents as they were before the change.
- Fix: a CGQL bind variable is one token; `@ name` with a space no longer parses.

## v2.7.236 - 2026-12-07

- Data integrity: every write path now enforces the same document shape. Creating, updating, replacing, upserting an edge, an atomic batch, a bulk insert and a snapshot import all refuse a document that is not a JSON object, a `_key` that is not a non-empty string, and an edge without string `_from` and `_to`; before, a single-document write could store a scalar, an empty key or an edge with no endpoints, which then dropped out of edge lookups and traversals.
- Fix: in paged storage a filter, projection or keyset listing on `embedding` now answers as in resident sidecar mode, where documents are read without their vector.

## v2.7.235 - 2026-12-07

- Data integrity: in paged storage, and for the vector sidecar's re-rank in resident storage, a stored row that cannot be read now fails the text search, vector search or traversal that needs it instead of being left out of a successful answer. A row deleted since its index was built is still skipped, and a traversal still ends at `{"_id": …}` for a vertex that does not exist.

## v2.7.234 - 2026-12-07

- Security: the server refuses to start when `COGNIGRAPH_ADMIN_PASSWORD`, `COGNIGRAPH_HOST_ADMIN_PASSWORD` or `COGNIGRAPH_JWT_SECRET` holds a placeholder value from `.env.example`, or when `COGNIGRAPH_JWT_SECRET` is shorter than 32 bytes. `.env.example` now ships those three lines commented out; set your own values (for the session key, `openssl rand -hex 32`).

## v2.7.233 - 2026-12-07

- Security: passwords set through the API (creating a user, resetting one, changing your own, provisioning a tenant's first Admin) need at least 8 characters, and usernames must not be blank or contain control characters. Passwords set by `COGNIGRAPH_ADMIN_PASSWORD` and `COGNIGRAPH_HOST_ADMIN_PASSWORD` are not checked.
- Change: deleting a tenant's last Admin is refused with 409.
- Fix: an API token lifetime (`expires_in_secs`) above 100 years is refused with 400 instead of producing an already-expired token or a 500, and `COGNIGRAPH_JWT_TTL_SECS` and `COGNIGRAPH_TOKEN_TTL_SECS` above 100 years stop the server at start. A lifetime of 0 still never expires.

## v2.7.232 - 2026-12-07

- Fix: writing a document, batch, edge, embedding or snapshot into a new collection whose name is empty or contains `/` now answers 400 instead of creating a collection that no document id or route can address. Existing collections are unaffected.

## v2.7.231 - 2026-12-07

- Security: with authentication on, `GET /metrics` needs an Admin API token (the host administrator's in multi-tenant mode); the Helm chart sends one from `metrics.serviceMonitor.bearerTokenSecret` and refuses to render a ServiceMonitor without it.
- Security: `/health/jobs` and `/health/database` no longer return error text, which could name tenants; the server logs it. In multi-tenant mode the readiness probe checks the control store instead of opening the default tenant's store.
- Fix: failed requests with no identifiable caller can no longer push a tenant's entries out of `/api/admin/logs`; they are kept apart from tenant-attributed entries.

## v2.7.230 - 2026-12-07

- Fix: requests that time out (408) or are refused by the rate limiter (429) are now counted in `/metrics` and logged like other errors, and an error body over 64 KiB reaches the client whole instead of empty.
- Change: the rate limiter keys IPv6 clients by their /64 and dual-stack IPv4 clients by their IPv4 address, tracks at most 100,000 clients a minute, and exempts only the exact health and metrics paths. The configuration reference now says it limits per connection peer, so behind a reverse proxy limit per client at the proxy.

## v2.7.229 - 2026-12-07

- Change: `GET /api/documents` returns one page of 100 documents when `limit` is omitted instead of the whole collection, refuses a `limit` of 0 or above 1000, and adds `next_offset`, which is `null` on the last page.
- Change: `POST /api/batch` accepts at most 10,000 operations.
- TypeScript client 0.2.0: `documents.list` returns `{ results, count, nextOffset }`, and the new `documents.iterate` walks a whole collection page by page.

## v2.7.228 - 2026-12-07

- Docs: the configuration reference now names every variable the server, the CLI and the container image read, and states which calls each provider base URL affects: `OPENAI_BASE_URL` also moves OpenAI embeddings, `GEMINI_BASE_URL` applies to completions only.
- Fix: an OpenAI or Ollama embedding base URL ending in a slash no longer produces a double slash in the request path.

## v2.7.227 - 2026-12-07

- Docs: the HTTP API reference now lists every route the server serves, including the session, tenant Admin, job and promotion health, and Semantic Repair generation routes, and states for each group whether it is in both editions or Enterprise only. A new check fails when the reference and the OpenAPI document differ.

## v2.7.226 - 2026-12-07

- Fix: the Helm chart's default image is now the published one for the chart's version and edition (`cognigraph/cognigraph:<version>` or `cognigraph/cognigraph-enterprise:<version>`), instead of a local image name that no registry serves. `image.digest` pins an image by digest with valid labels. `server.serveConsole: false`, the default, now actually turns the bundled console off, so chart deployments that relied on it must set `server.serveConsole: true`. The ServiceMonitor scrapes each pod once.

## v2.7.225 - 2026-12-07

- Security: `cognigraph import --from-arangodump` now stages in a directory only its owner can read, so other local users can no longer read the dump's documents during a run or after a killed one. A dry run stages beside `STORE`, as the import does, instead of in the shared temporary directory, so it needs the same space the import needs. A `--report` path that names the store through `..` or a symbolic link is refused instead of replacing the store.

## v2.7.224 - 2026-12-07

- Data integrity: embedding vectors are matched to their inputs by the index the provider returns, so a provider answer in another order no longer stores one document's vector on another. An answer with an empty vector, vectors of different lengths or a length other than the provider's dimension now fails with 502 and nothing is stored.

## v2.7.223 - 2026-12-07

- Data integrity: `cognigraph` commands now percent-encode every key, name and ID they put in a request path or query. A key containing `?`, `#`, `%`, `/` or a space, such as `report?v=2`, previously reached another document, index or user (`cognigraph doc delete notes 'report?v=2'` deleted `report`). Keys of `.`, `..` or nothing, which no URL can carry, are refused before anything is sent.

## v2.7.222 - 2026-12-07

- Fix: `cognigraph` commands no longer fail after 30 seconds while the server is still working. Connecting is limited to 10 seconds; a request has no total limit by default, and `--timeout SECS` or `COGNIGRAPH_CLI_TIMEOUT_SECS` sets one (0 for none).
- Fix (Enterprise): a snapshot import whose client disconnects, or whose request deadline passes, now runs to its end on the server and reopens the job queue it paused, instead of stopping part-way and leaving the queue closed.

## v2.7.221 - 2026-12-07

- Fix (Enterprise): deleting documents no longer reads the whole `side_views` collection once per deleted document. Side views now carry an index on their parent, declared when they are written or on first use in an existing store, and deletes, batch deletes, regeneration and the side-view gap selection for named documents look parents up through it. `sideviews.generate` submission reads only the source collection's keys, at most one past its 10,000 cap, and a whole-collection gap selection stops reading once it passes its 10,000 limit.

## v2.7.220 - 2026-12-07

- Fix (Enterprise): job archival can now be paged when the cutoff is left to the server. `POST /api/admin/jobs/archive` reports the cutoff it used as `before_ms`, and its `next_cursor` carries that cutoff, so following the cursor no longer fails as stale. `cognigraph job archive` accepts `--cursor`, and `--before-ms` is now optional. Archive cursors issued by earlier versions are refused; start again without a cursor.

## v2.7.219 - 2026-12-07

- Fix (Enterprise): durable jobs no longer rewrite their whole submitted input at every checkpoint, and startup no longer loads every job's input to recover. A job's input and frozen execution payload are now stored once, apart from its status record; checkpoints rewrite only the status record, and recovery, reconciliation and the idle check before a snapshot import read status records in pages, loading the input only for jobs still queued or running and for evaluations. Records written by earlier versions stay readable and are moved to the new form on their next write.

## v2.7.218 - 2026-12-07

- Fix (Enterprise): suspending or deleting a tenant no longer holds up every tenant's requests while that tenant's running job step finishes. The tenant is fenced at once and the wait happens outside request admission, for at most `COGNIGRAPH_TENANT_DRAIN_TIMEOUT_SECS` (30); a deletion whose step is still running then answers 409 and is finished by repeating it, and activating a tenant whose step is still finishing answers 409.
- `construct.draft` and `sideviews.generate` jobs now checkpoint every `COGNIGRAPH_JOB_MODEL_BATCH_SIZE` documents (default 1) instead of the ingest batch size, so cancellation, suspension and shutdown take effect within one document's model calls and an interruption loses at most that document's work.

## v2.7.217 - 2026-12-07

- Fix (Enterprise): a refused or failed snapshot import no longer leaves the tenant's job queue closed because another tenant's promotion authority is degraded. Only the importing tenant's own promotion health keeps the queue fenced; `GET /api/admin/jobs/status` then reports why in the new `pause_reason` field, and a successful `POST /api/admin/promotions/recover` reopens it.

## v2.7.216 - 2026-12-07

- Data integrity (Enterprise): a resumed `construct.draft` job no longer overwrites a newer draft with an incomplete one marked complete. A resumed pass continues only the draft its own job wrote and fails without writing when that draft was deleted, replaced by a synchronous draft or another job, or accepted; retry with mode `restart` to draft from the first document. Every pass re-checks that the space is still new, a pass writes nothing when the draft changed while it ran, and a synchronous draft is refused with 409 while a draft job for the same space is queued or running.

## v2.7.215 - 2026-12-07

- Data integrity: re-ingesting a chunk no longer deletes facts another construction built there. Rule ingestion replaces only rule-grounded facts, and a directed run replaces only its directed facts of the requested relations, so a directed run over a rule-ingested chunk or a second taxonomy over the same chunk adds facts instead of removing them. Mentions record the constructions that own them (`constructions`, absent on rule-only rows). When a chunk's text changes, every earlier occurrence of it is still removed.

## v2.7.214 - 2026-12-07

- Data integrity: two entity names that reduce to the same storage key (`C++` and `C#`, `5%` and `$5`, Greek-letter or accented variants) are no longer merged silently. Directed construction refuses such a nomination with the new refusal code `entity_key_collision` (policy `directed-policy-v4`). The drafter merges only names that differ in case or spacing, keeping the other spelling as an alias, and drops a different name for review together with its rules.

## v2.7.213 - 2026-12-07

- Data integrity: an entity name or alias now counts only as a whole word in a rule's sentence gate, at the start or end of a `{source}`/`{target}` template trigger, and for MENTIONS edges, the same rule directed construction already used. Before, a short alias such as `AC` matched inside "accountant", and `{source} acquired {target}` fired on "Megacme acquired Betamax". Plural and demonym forms ("Americans") now need their own alias. Governed derivations choose this with the new deriver version 4 plans; earlier deriver versions and materialized generations are unchanged and keep verifying.

## v2.7.212 - 2026-12-07

- Data integrity: a neuron whose aliases or triggers include a blank or whitespace-only entry is rejected, naming the neuron. Before, an empty alias made its entity "mentioned" in every chunk and satisfied every sentence gate, and a trigger of one space grounded its fact in any chunk. Grounding also ignores such entries in a space type. A relation-hint trigger may use the `{source}` and `{target}` placeholders of the rule it extends.

## v2.7.211 - 2026-12-07

- Data integrity: grounding now treats a contraction written with a typographic apostrophe (`didn’t`, as word processors, PDFs and web pages write it) like `didn't`, treats `neither` as negation, and lets `non` negate the word it prefixes (`non-exclusive`, `nonexclusive`) without negating the rest of the sentence. Before, these negated statements could ground a fact. This applies to rule ingestion and directed construction; directed facts now carry `directed-policy-v3`.
- Enterprise: governed derivations keep their pinned behaviour. A new deriver version 3 and its plans (`docs/examples/m22-negation-forms-derivation-plan.json`, `docs/examples/m23-negation-forms-preparation-plan.json`) select the new negation forms; earlier plans and receipts are unchanged.

## v2.7.210 - 2026-12-07

- Data integrity (Enterprise): a server clock that steps back (an NTP step, a restored virtual machine) can no longer stamp a governed record before the authority it depends on, which left the tenant's history unrecoverable. Acceptance times never move backwards and stay at or after the stored history the server has read; while the clock is behind authority it has not read yet, admission is refused with a conflict that names both times.
- Security (Enterprise): a revoked governance key is unusable from the revocation's effective time, also when the server clock is behind the time the revocation was recorded.
- Enterprise: a semantic repair review may be signed up to five minutes, the allowed clock skew, before its revision was accepted; beyond that the error names both timestamps instead of reporting an authority mismatch.

## v2.7.209 - 2026-12-07

- Enterprise: an expired or revoked policy or artifact-attestor key no longer freezes a promotion channel. Rollback judges its target evidence by the keys that were valid when that evidence was accepted, so a channel can return to its last good head after a key is revoked. The next promotion can run on rotated keys: the same artifacts attested again by a new key count as the same artifacts, and a new policy revision carries rotated policy keys. Promote, reject and new evidence still require active keys. The governance operations guide describes the rotation steps.

## v2.7.208 - 2026-12-07

- Enterprise: a promotion channel keeps taking promotions after a server upgrade. The baseline of new evidence must match the current head's candidate on its construction inputs (candidate, construction configuration, corpus and graph and how they are loaded, derived and prepared); the oracle, scorer, verifier and runtime environment may differ, so re-attesting the scorer and verifier for the new binary and re-evaluating the head's candidate on it is enough. The governance operations guide states the rule.

## v2.7.207 - 2026-12-07

- Enterprise: a promotion head selected by an unsigned (pre-signing) promotion is no longer reported as malformed. `GET /api/admin/promotions/status` reports such a tenant healthy and runs its per-target checks, and a snapshot import no longer deletes and rewrites that head.

## v2.7.206 - 2026-12-07

- Enterprise: promotion and Semantic Repair work is locked per tenant, so one tenant's reconciliation, ingest or deployment no longer holds up the others. The promotion head read, governed ingest and the deployment head read validate a target's history once and reuse that until the tenant's next governed write; mutations, status, recovery, snapshot import and Admin reconcile still validate in full. A promotion target now takes at most 1,000 rejected or blocked decisions and 10,000 evidence bundles (409 past either; start a new channel). The Idempotency-Key check of signed governance records reads only the tenant's own records.

## v2.7.205 - 2026-12-07

- Enterprise availability: one tenant whose durable jobs or promotion records cannot be recovered no longer stops the server, or fails that tenant's every request. That tenant is fenced instead. Its durable jobs are refused and reported in `/health/jobs`, and its promotion mutations are latched. Its reads and ordinary writes, and every other tenant, are served. This also covers a missing `COGNIGRAPH_GOVERNANCE_ROOT_PUBLIC_KEY` while a tenant holds signed keys. The start is aborted only when the tenant list cannot be read. `POST /api/admin/jobs/recover` and `POST /api/admin/promotions/recover` retry the failed recovery first; success lifts the fence, and a restart retries as well.

## v2.7.204 - 2026-12-07

- Data integrity: neuron graduation, construct review and the neuron list no longer answer from a failed or partial read. A store error is now 503 instead of an empty list. A stored chunk without text, or a neuron that cannot be read, is refused with 503 naming its key. Before, graduation could advise retiring every blocker, and review could judge the queue against no chunks, both with status 200. Review checks every proposal in its batch before judging any.
- Data integrity: semantic, hybrid and graph-augmented search fail with 503 when the document a hit points to cannot be read, or when the accepted rank hints cannot be read. They no longer return the hit itself or `document: null`. A pointer to a missing or system-reserved collection is still returned as the hit itself.
- `GET /api/neurons` returns pages: 100 neurons by default and at most 1,000 (`limit` 0 or above 1,000 is 400). The response adds `has_more`. `cognigraph neuron audit`, and `neuron pending` without `--limit`, read every page.
- Neuron graduation grounds the corpus twice, however many neurons are accepted, and runs off the request workers.

## v2.7.203 - 2026-12-07

- Security: a Lua script can no longer exhaust the server's memory. Its allocations are capped at the CGQL memory budget (`COGNIGRAPH_CGQL_MAX_MEMORY_BYTES`, 1 GiB by default), and reaching the cap stops it with 422 `lua_limit_exceeded`. `print`, which wrote to the server's standard output, is removed.
- Lua: `graph.find_documents`, `graph.similarity`, `graph.text_search` and `graph.neighbors` return at most 1,000 rows and stay within `COGNIGRAPH_CGQL_MAX_SOURCE_ROWS`. A larger `limit`, or one that is not a whole number of at least 1, is refused with 400 instead of being passed through or replaced by the default. `graph.neighbors` takes an optional `limit`; without one it refuses a vertex with more than 1,000 edges rather than return only some of them.

## v2.7.202 - 2026-12-07

- CGQL: `SUBSTRING` and `SLICE` clamp a very large start or length at the end instead of failing with a 500 (`SUBSTRING`) or returning an empty array (`SLICE`), whether the value is a literal or a bind variable. `DATE_ADD` returns null for a result before year 0000 instead of a negative year.

## v2.7.201 - 2026-12-07

- CGQL: `VECTOR_SEARCH` no longer uses `LIMIT` as the number of nearest documents it reads when a `FILTER`, `SORT`, `COLLECT` or another `FOR` comes before the `LIMIT`; it reads the 100 nearest (or more when the `LIMIT` asks for more), so such queries no longer filter, sort or group only the first `LIMIT` hits. The in-memory engine reads the same documents, and EXPLAIN shows the number as `top_k`.

## v2.7.200 - 2026-12-07

- CGQL, data integrity: numbers compare by exact value. Integers above 2^53 that share a double (for example 64-bit ids one apart) are no longer equal in `==`, `IN`, `SORT`, `COLLECT`, `DISTINCT` or the match of `UPSERT`, which could update the wrong document; an integer equals a double only when the double is that integer.
- CGQL: integer literals stay integers. `RETURN 1` and `INSERT {n: 1}` give `1`, not `1.0`; integer arithmetic stays integer while exact (`7 / 2` is still `3.5`); `CONCAT` prints numbers as `TO_STRING` does (`CONCAT("row-", 1)` is `"row-1"`). Results that were floats only because of a literal now come back as integers.
- CGQL: an equality filter on an indexed field answers numbers above 2^53 from the index instead of scanning.

## v2.7.199 - 2026-12-07

- CGQL: `SORT` orders arrays element by element and objects by their keys and values, the same order `SORTED` uses, instead of keeping rows with array or object keys in input order. The Sort section of the CGQL reference documents the full order.

## v2.7.198 - 2026-12-07

- CGQL: a join whose `FILTER` compares a variable with one bound by a later `FOR` (for example `FOR a IN docs FOR e IN rels FILTER a._id == e._from`) returns its rows instead of an "identifier not found" error, whatever the number of outer rows.

## v2.7.197 - 2026-12-07

- Data integrity: JSON numbers are parsed with correct rounding at every entry point (HTTP bodies, stored rows, snapshot import, `references repair`, the ArangoDB dump importer). Before, some doubles with 16 or 17 significant digits came back changed in the last digit.

## v2.7.196 - 2026-12-07

- Data integrity: a snapshot import request is checked whole and stored in one commit. A taken unique value, an existing collection of the other type, an edge without `_from` or `_to`, a document that is not an object or a conflicting index definition refuses the request with nothing written; before, rows earlier in the request stayed stored, and the type and edge cases were accepted. Large imports no longer commit (and flush) once per document while holding the write lock, and an edge upsert during an import no longer risks a duplicate edge.

## v2.7.195 - 2026-12-07

- Vector search (sidecar mode): a write to one collection no longer forces every other collection's vector file to be rebuilt on its next search; an edge written with an embedding is found by vector search after later writes to its collection; a restarted server reuses current vector files without reading their collections, and index builds read a collection one row at a time instead of loading it whole; dropping a collection that does not exist changes nothing. Existing vector files are rebuilt once, on the first search after the upgrade.

## v2.7.194 - 2026-12-07

- Storage: dropping a collection removes its vector file, text index directories and in-memory search indexes, and opening a store removes those left by earlier drops; a vector search of a collection that does not exist answers 404 in every storage mode and creates nothing; a store keeps at most 32 text indexes (one per field list searched), evicting the least recently used.

## v2.7.193 - 2026-12-07

- Vector search: in sidecar mode a collection may hold embeddings of several lengths, or empty ones, as in embedded mode: a query finds the rows of its own length instead of every search of the collection failing after a restart; empty embeddings are never searchable.

## v2.7.192 - 2026-12-07

- Data integrity: in paged mode, a collection created by an atomic batch is a document collection at once, as in the other modes: an edge write into it is refused instead of turning it into an edge collection.

## v2.7.191 - 2026-12-07

- Security: failed sign-ins are throttled per name and source address and per source address over 15 minutes (`COGNIGRAPH_LOGIN_FAILURE_LIMIT`, default 5, 0 to switch off), answered with 429 and `Retry-After`; a sign-in for a name with no account takes as long as a wrong password; password hashing runs off the request threads with bounded concurrency; API token checks and sign-ins read through indexes, and an unknown API token is refused without waiting for tenant lifecycle work.

## v2.7.190 - 2026-12-07

- Tenants: creating a tenant with a name outside the rule, or deleting the default tenant, answers 400 instead of 401, and tenant management on a server without authentication answers 403; the console no longer signs the host admin out for these, and its create form checks the name rule before submitting.

## v2.7.189 - 2026-12-07

- Embeddings: `COGNIGRAPH_EMBEDDING_TIMEOUT_SECS` (default 120, from 1 to 3600) sets how long one request to the OpenAI, Ollama or Gemini embedding provider may take; a request that runs out of time is logged as a timeout instead of as a failure to connect.

## v2.7.188 - 2026-12-07

- Snapshots: an imported document without `_key` or `_id` gets them from its collection and key, so search finds it; a document that states a different identity, or is not an object, refuses the import with 400 before anything is written.

## v2.7.187 - 2026-12-07

- Search: text search returns documents with equal scores in document-key order in every server process, including where a tie falls on the limit; `_key_rank` is now a reserved text-search field name.

## v2.7.186 - 2026-12-07

- CGQL: a join shares the inner `FOR`'s documents with the rows it builds instead of copying them into each, so a join over large inner documents runs faster and fits a much smaller memory budget.

## v2.7.185 - 2026-12-07

- Tests: a rejection assertion on a request that never answers now fails
  its test at the timeout instead of stopping the console, client and
  tooling test runs.

## v2.7.184 - 2026-12-07

- Sign-in: when one name and password open accounts in more than one tenant,
  the console, `cognigraph login --tenant` and the TypeScript client's
  `login(…, { tenant })` can name the tenant; the server's answer asking for
  it carries the code `tenant_required`.

## v2.7.183 - 2026-12-07

- Enterprise: a panic while a job, promotion or governance lock is held no
  longer makes later requests that take that lock fail until a restart.

## v2.7.182 - 2026-12-07

- Tests: the ticket tool's dated-record test no longer fails in the hours
  when the local date and the UTC date differ.

## v2.7.181 - 2026-12-07

- Lua: script errors locate the script as `script:LINE` instead of naming a
  source file of the engine.

## v2.7.180 - 2026-12-06

- Server: on a server without an embedding provider, semantic, hybrid and
  graph-augmented search and document embedding answer 503 with the code
  `provider_not_configured` instead of 500.

## v2.7.179 - 2026-12-06

- Tooling: the agent edit hook refuses environment files, secrets and Git
  metadata whatever the case of their names, as a case-insensitive file
  system treats them.

## v2.7.178 - 2026-12-06

- Tooling: the ticket tool reports a file whose name matches a ticket file
  name only when case is ignored, and refuses to allocate a new ticket until
  it is renamed or removed.

## v2.7.177 - 2026-12-06

- Tooling: the documentation check with `--include-product` lets the
  separate, private product documentation link the private engineering
  records; documentation in this repository still may not.

## v2.7.176 - 2026-12-06

- Tests: verified evaluation is tested with attested candidate and graph
  bytes that are valid JSON of the right value but not its canonical form;
  both are refused and store no receipt.

## v2.7.175 - 2026-12-06

- Enterprise: a verified evaluation needs less memory and finishes sooner.
  Canonical JSON checks and digests hold one copy of a record instead of
  two plus its bytes. Digests and answers are unchanged.
- Storage: replacing a document copies it once instead of twice, so a
  large document is cheaper to update.

## v2.7.174 - 2026-12-06

- Search: hybrid search no longer copies the candidate documents it fuses;
  only the returned rows are copied, once, into the result cache, and the
  stored vector is dropped before that. Answers are unchanged.

## v2.7.173 - 2026-12-06

- Console: the account menu in the top bar changes your own password and
  signs out everywhere; an Admin can reset a user's password and end their
  sessions from the user's page, keeping the user's key and API tokens. A
  wrong current password no longer signs you out, and a password set by a
  configuration variable is refused with the server's message naming it.

## v2.7.172 - 2026-12-06

- CLI: `cognigraph import` now sends managed and generated records such as
  `chunks`, `mentions` and `facts` in parts like application data, so an
  Enterprise snapshot whose governed data passes the 1 GiB request limit can
  be restored. Only the control collections still travel together, last. A
  refused request is reported once, with the right count of applied ones.

## v2.7.171 - 2026-12-06

- CGQL: a mutation that writes many rows on a persistent store no longer
  waits for the disk once per row. Each row is still written on its own, and
  the statement makes them durable together when it ends, so a many-row
  `INSERT`, `UPSERT` or `UPDATE` is many times faster. If the server stops
  before the statement answers, its rows are lost together.

## v2.7.170 - 2026-12-06

- CGQL: `SUM` with nothing to add, and any `SUM` or `AVG` that comes to
  zero, now returns `0` instead of `-0.0`, as an array function and as a
  `COLLECT` aggregate.

## v2.7.169 - 2026-12-06

- CGQL: a join no longer copies the outer row's documents into every row it
  produces. A join over large outer documents is faster and needs a fraction
  of the memory budget it needed before.

## v2.7.168 - 2026-12-06

- Console: a tenant whose deletion did not finish is listed as Deleting
  instead of Suspended, and its row offers Finish deletion instead of
  Resume and Set up admin, which the server refuses. Creating a tenant over
  store files already in the data directory now explains that adoption is
  done with `cognigraph tenant create NAME --adopt`.

## v2.7.167 - 2026-12-06

- Build: fresh test builds of the workspace no longer warn about unused
  dependencies. The server drops a test-only YAML dependency and the auth
  crate drops its unused logging dependency.

## v2.7.166 - 2026-12-06

- Paged storage: a text search that started before a write no longer builds
  the collection's text index again after another search has built it, and a
  saved text index is stamped with the revision of the data it holds, so a
  restart opens it instead of rebuilding it.

## v2.7.165 - 2026-12-06

- TypeScript client: with retries enabled, reads now retry through a 502 or
  504 from a proxy in front of the server (new `BadGatewayError` and
  `GatewayTimeoutError`, both `ServerError`s); writes are still never
  retried. `databaseHealth()` reports a proxy's own 503 page as
  `ok: false` instead of throwing.

## v2.7.164 - 2026-12-06

- Console: the login page and most screens no longer load the graph library
  and the code editor. The graph, query and Lua screens fetch them when first
  opened, which halves the script loaded before login. If such a screen
  cannot be fetched after a server upgrade, it offers a reload instead of
  staying blank.

## v2.7.163 - 2026-12-06

- Console: where the browser cannot copy (a console opened over plain HTTP
  on a network name, or a refused clipboard write), the token and document
  key Copy buttons no longer fail silently. They select the value and say
  how to copy it by hand, and never show "Copied".

## v2.7.162 - 2026-12-06

- Console: after creating a document while a search is active, the
  inspector shows that document instead of the first search hit, so Edit,
  Embed and Delete can no longer act on another one; a create on a later
  page no longer adds an extra row to it.

## v2.7.161 - 2026-12-06

- Console: a server whose database ping fails is shown as reachable with
  "Database unavailable" instead of offline, health checks give up after
  10 seconds and never pile up, and the Collections screen says when the
  server is unreachable (with a Check connection button) instead of showing
  an empty list with filter advice.

## v2.7.160 - 2026-12-06

- Console: a running query can be cancelled, and leaving the query, search
  or graph screen ends the read it started, so the server stops it instead
  of holding a query slot. Writes are never cut short. Every request now
  gives up after a bound and says that no answer came.

## v2.7.159 - 2026-12-06

- CLI (Enterprise): `neuron show` matches triggers on the server and shows
  three example chunks and a count per trigger, so its output no longer
  grows with the number of chunks in the space.

## v2.7.158 - 2026-12-06

- Enterprise: every string in a signed governance statement must already be
  NFC. A decomposed spelling of a location, reason or other signed text is
  refused with 400 instead of being stored in a form other than the one
  signed.

## v2.7.157 - 2026-12-06

- Enterprise: rebuilding an identical semantic repair generation under a new
  Idempotency-Key, after a lost response or by a second Promoter, returns the
  stored generation instead of a conflict.

## v2.7.156 - 2026-12-06

- Neuron proposal finds evidence in its own space even when another space's
  chunks rank higher, and proposal, judging, drafting and side-view gap
  detection no longer repeat corpus-wide work per gap, phrase or candidate.

## v2.7.155 - 2026-12-06

- The gate advisor reports each rule's own grounding counts when two rules
  share a triple, and names each rule's triggers in its advice.

## v2.7.154 - 2026-12-06

- Directed construction: an evidence quote that occurs more than once is judged at every occurrence, and the first one that passes the gates becomes the evidence span. Quotes shorter than three words (`evidence_too_short`) or longer than two sentences (`evidence_too_long`) and proposals whose source and target are the same entity (`self_loop`) are refused.

## v2.7.153 - 2026-12-06

- Semantic Neurons: the graduation report no longer calls two accepted blockers that cover the same fact inert. A blocker is reported `inert_blocker` only when its fact does not ground with every veto on that triple removed, and `covered_by_others` when other blockers alone keep the fact from grounding, so retiring every inert blocker never lets a forbidden fact ground.

## v2.7.152 - 2026-12-06

- Semantic Neurons: an accepted relation hint that repeats a trigger the ontology author wrote no longer takes credit for it, so facts licensed by authored triggers are stored without a neuron or reviewer. When two accepted hints add the same trigger, the one with the lower id is credited, independent of list order.

## v2.7.151 - 2026-12-06

- Jobs: a cancellation that arrives during the final batch of an ingest, draft or side-view job, while the tenant is being suspended or the server is shutting down, is no longer lost. The job finishes at that checkpoint as a success noting that the cancellation arrived after the final operation committed, instead of being parked and later reported as a plain success.

## v2.7.150 - 2026-12-06

- Security: a tenant or user record that this version cannot read is no longer treated as missing. Requests that depend on it answer 503 naming the record, so an unreadable record of a suspended default tenant no longer lets its requests through, and the user list no longer leaves such a user out. The start stops at tenant recovery instead of skipping the tenant.

## v2.7.149 - 2026-12-06

- Security: on Unix the server loads a `.env` file only when it belongs to the user running the server (or to root) and neither its group nor others can write it; otherwise the start stops with a message naming the file. The log now names the `.env` file that was loaded.

## v2.7.148 - 2026-12-06

- Security: usernames are now unique per tenant, so creating a user no longer reveals whether the name exists in another tenant. `POST /api/auth/login` accepts an optional `tenant`; without it, the account the password opens is used. The bootstrap names are reserved (`host-admin` everywhere, `admin` for an Admin in the default tenant). A bootstrap name held by another role now stops the start with a configuration error naming the user instead of a panic or a silent skip.

## v2.7.147 - 2026-12-06

- The console shell is served `no-cache` and its content-hashed files `immutable`, so an upgrade no longer leaves a blank console until a hard reload: a request for a missing file (such as the previous build's script) now answers 404 instead of the shell. Console responses carry a same-origin content security policy, `X-Frame-Options: DENY`, `X-Content-Type-Options: nosniff` and `Referrer-Policy: no-referrer`, so another site can no longer frame the console.

## v2.7.146 - 2026-12-06

- The server closes a connection that does not send a complete request head within `COGNIGRAPH_HEADER_READ_TIMEOUT_SECS` (default 30), including one that sends nothing; an idle kept-alive connection is closed after the same time. It holds at most `COGNIGRAPH_MAX_CONNECTIONS` (default 4096) connections at once. On SIGTERM it drains requests and checkpoints jobs at the same time and exits within `COGNIGRAPH_SHUTDOWN_TIMEOUT_SECS` (default 25); before, shutdown waited for both in turn without a limit.

## v2.7.145 - 2026-12-06

- A request whose handler panics now gets a 500 instead of a dropped connection, without affecting other requests on the same connection. It is counted in `/metrics` (with the 5xx responses and in the new `cognigraph_handler_panics_total`) and listed in the recent errors. A panic no longer leaves the tenant store registry, the rate limiter or the recent-errors log failing every later request until a restart.

## v2.7.144 - 2026-12-06

- A CGQL subquery that reads an enclosing variable before a `COLLECT` reusing that variable's name now runs once per row with the enclosing value; it failed with an unknown identifier. The reference states which names are in scope after `COLLECT` inside a subquery.

## v2.7.143 - 2026-12-06

- CGQL queries that chain dependent reads (`DOCUMENT()` of a fetched id, or a traversal starting where a previous traversal ended) now resolve at any depth; they were refused past four levels. The lookups each round discovers go to the backend concurrently, at most eight at a time, and the retry rounds no longer copy the rows read from collections. Such a query now counts the documents its rows copy from a scanned collection against the memory budget, which it previously left out, so it can reach that budget sooner.

## v2.7.142 - 2026-12-06

- Vector search no longer scores a stored embedding whose components are too large or too small for a 32-bit float (or whose norm overflows); such a document stays stored but is not a vector hit, so it can no longer push correct results out or come back with a score that is not a number. A query vector outside that range is refused with 400. Result sorts use a total order, with any non-number score last.

## v2.7.141 - 2026-12-06

- Atomic batches (`POST /api/batch`, Lua `graph.batch`) plan in time proportional to the number of operations instead of its square, so a large batch holds the write lock for much less time. What each operation sees of the earlier ones in the same batch is unchanged.

## v2.7.140 - 2026-12-06

- `POST /api/lua/execute` answers a failure the script caused with 4xx instead of 500: a syntax error is 400 `lua_syntax_error`, an error the script raised is 422 `lua_script_error`, and the instruction limit or time budget is 422 `lua_limit_exceeded`. A binding's refusal and a `graph.query()` error answer with the same status and `code` as the matching HTTP or CGQL route. Faults of the engine or the store still answer 500. With authentication disabled, a refused write now says that Lua is read-only in that mode.

## v2.7.139 - 2026-12-06

- Vector search refuses an empty query vector, and one whose dimension matches no vector stored in the collection, with 400 naming the stored dimension, instead of answering with no results; this applies to the search routes, CGQL and Lua. Search routes refuse a `threshold` outside [-1, 1], and hybrid search refuses `rrf_k` of 0 or less and negative weights, so a fused score can no longer be `null` or negative.

## v2.7.138 - 2026-12-06

- `GET /api/graph/relationships` returns one page of a vertex's edges instead of all of them: 100 by default, up to 1,000 with `limit`, in key order. Follow `next_after_key` (passed as `after_key`) while `has_more` is true. A larger `limit` is refused with 400. A caller that relied on getting every edge in one response must now follow the pages.

## v2.7.137 - 2026-12-06

- Data integrity: a document read into a Lua script and written back keeps every number. Integers beyond ±2^53 reach Lua as exact values that write back unchanged and refuse arithmetic with a clear error. Whole-valued floats such as `1.0` or an embedding's zeros stay floats instead of turning into integers. Lua scripts now see CGQL query results with the number types the query produced.

## v2.7.136 - 2026-12-06

- Security: an embedding or completion provider's error text no longer reaches API clients. A failing provider now answers 502 with a fixed message and `code: "provider_unavailable"` on the search, embed and construct routes, in failed job records and in proposal skip reasons. The provider's status and an excerpt of its body go to the server log. The server reads at most 8 KiB of a provider's error body.

## v2.7.135 - 2026-12-06

- `task ci` now refuses Python in the repository: a Python file or cache, a Python interpreter line, or a workflow, hook, chart, skill, document or configuration file that runs Python (`bun scripts/check-no-python.ts`).

## v2.7.134 - 2026-12-06

- The push gate (`.githooks/pre-push`) and `task incoming` now run on Bun: the hook, the incoming-PR check, and the manifest-bound history-removal and initial-publication modes refuse and allow the same pushes with the same messages and exit status. The repository tooling no longer contains any Python.

## v2.7.133 - 2026-12-06

- The agent edit hook (`.claude/hooks/protect-files.sh`) now runs on Bun: it refuses edits of environment files, secrets and Git metadata for the same paths, payloads and environments as before, with the same messages and exit status.

## v2.7.132 - 2026-12-06

- The ticket tool is now a Bun script: `bun scripts/issue.ts new "Title" --priority P2 --area "…"`, `next` and `check` allocate and check identifiers across branches with the same results, messages and exit status, under the same lock file.

## v2.7.131 - 2026-12-06

- The documentation checks are now Bun scripts: `bun scripts/check-docs.ts` (with `--include-product` and `--write-changelog-index`) and `bun scripts/check-decision-index.ts` report the same findings in the same form and exit status.

## v2.7.130 - 2026-12-06

- The public distribution gate is now a Bun script: `bun scripts/check-public-distribution.ts` checks the same publication rules with the same report, and `--private-root` still verifies the archived originals.

## v2.7.129 - 2026-12-06

- The runtime build comparison harness is now a Bun script: `bun docs/verification/harnesses/runtime-build-comparison.ts --rounds 5 --output OUT IMAGE [IMAGE ...]` sends each image the same requests as before, byte for byte, and writes the report in the same form.

## v2.7.128 - 2026-12-06

- The embedding recall benchmark is now a Bun script: `bun docs/verification/harnesses/embedding-recall-benchmark.ts` runs the same `select`, `brief`, `sideviews`, `run`, `report` and `preflight` steps, and `report` writes the published report byte for byte from the same results.

## v2.7.127 - 2026-12-06

- The side-view gap measurement harness is now a Bun script: `bun docs/verification/harnesses/sideview-gap-measurement.ts --bin DIR --preflight --out OUT` checks the measurement path without calling a model, and without `--preflight` it runs the same ablated measurement with the same records and summary.

## v2.7.126 - 2026-12-06

- The subquery contract harness is now a Bun script: `bun docs/verification/harnesses/subquery-contract-http.ts --output NEW.json` runs the same CGQL corpus checks through the HTTP and Lua surfaces in resident and paged stores and writes the same evidence.

## v2.7.125 - 2026-12-06

- The ArangoDB dump reference reader, fixture check and fixture generator are now Bun scripts: `bun scripts/check-arangodump-fixtures.ts` replaces the Python check in CI with the same reports, and `bun scripts/arangodump_fixtures.ts` regenerates the fixtures, with `--output`, `--image` and `--only` for trial runs. The reader now refuses `NaN` and `Infinity` in a data file and reports malformed `dump.json` or structure metadata as an error instead of stopping.

## v2.7.124 - 2026-12-06

- The Docker suite's image checks are now Bun scripts: `bun scripts/check-image-vulnerabilities.ts`, `bun scripts/docker_images.ts check|export|load|preflight|publish` and `bun scripts/check-container-startup.ts [--browser]` replace the Python versions, with the same checks, receipts and reports. `task docker` and the `images:*` tasks call them.

## v2.7.123 - 2026-12-06

- The platform smoke (`task platform-smoke`), the dependency upgrade check and the ArangoDB dump import harness are now Bun scripts (`bun scripts/check-platform-smoke.ts`, `bun scripts/check-dependency-upgrade.ts`, `bun docs/verification/harnesses/arangodump-import-http.ts`), with the same checks and reports.

## v2.7.122 - 2026-12-06

- The Native runtime harness and the Native readiness check are now Bun scripts: run `bun scripts/check-native-readiness.ts --binary PATH --edition community --output NEW.json` (or the harness in `docs/verification/harnesses/native-runtime-http.ts`) instead of the Python versions. They make the same checks and write the same report. The live edition check moved to `bun scripts/check-editions-live.ts`.

## v2.7.121 - 2026-12-06

- Contributor tooling: the dependency freshness gate (`task dependencies`) is now a Bun script. Its report and its rules for reviewed pins are unchanged.

## v2.7.120 - 2026-12-06

- Contributor tooling: the server modularity check, the edition boundary check, the Native release qualification, the hook installer and the browser-suite runner are now Bun scripts (`bun scripts/<name>.ts`). The `task` commands that run them are unchanged.

## v2.7.119 - 2026-12-06

- The server refuses to start on a `COGNIGRAPH_*` variable that no CogniGraph program reads, and names the setting that was probably meant: `COGNIGRAPH_AUTH_ENABLE=true` used to start a server with authentication off. Names read by the CLI, the container image and the console's development server are still accepted.
- It also refuses a setting that cannot take effect in the configured mode, such as a storage or vector mode for an in-memory store, a document cache without paged storage, a query cache file with the memory backend, a session lifetime without a session secret, or an Enterprise-only setting in a Community build. The configuration guide lists each case, and the few accepted on purpose.
- Upgrade note: with the Enterprise image and `COGNIGRAPH_DATA_DIR`, clear the image's single-store path with `COGNIGRAPH_NATIVE_PATH=` (empty); the Helm chart does this in multi-tenant mode. The chart also refuses `storage.cacheBytes` without paged storage, and a persistent query cache with multi-tenancy.

## v2.7.118 - 2026-12-06

- Data-integrity fix in the console: document views, the document inspector and Query results now show numbers as stored. An integer beyond 2^53, such as `9007199254740993`, was shown rounded, and `1.0` was shown as `1`. Saving an inspector edit could write the rounded value back to the server when it sat in the same top-level object as the edited value. Edits now send such numbers back unchanged. Other screens still show numbers as JavaScript prints them.

## v2.7.117 - 2026-12-06

- With the result cache on, a weakly similar cached answer no longer adds documents to hybrid or graph-augmented search results. Before, a query similar to an earlier one could return documents only the earlier query had found, and stored them as its own answer, so they could pass to the next similar query. Now the cached answer only reorders the documents the fresh search found within `limit`, as semantic search already did. Graph-augmented `score` keeps its cosine or path score on an assisted answer instead of becoming a rank value; on both routes the value results are sorted by is in `fused_score`.

## v2.7.116 - 2026-12-06

- Hybrid search and cache-assisted graph-augmented search order results with equal scores by document id. Before, the order of such results changed from one identical request to the next, and when the tie fell on the `limit` boundary, identical requests returned different documents. Equal fused scores are common in hybrid search: with equal weights, a document found only by text and one found only by vector at the same rank score exactly the same. Semantic search and fresh graph-augmented search already ordered ties this way.

## v2.7.115 - 2026-12-06

- The console's Graph screen shows at most 300 nodes. A traversal or expansion that reaches more keeps the nodes already shown, adds the nearest ones up to the limit and says how many nodes and edges it left out; the JSON view still holds the full response. Nodes are now placed on rings around the start vertex without an iterative layout, and expanding a node places only the new nodes, so the nodes already shown stay where they are. Before, a traversal of about a thousand nodes froze the tab while it was laid out, and every expansion laid out the whole graph again.

## v2.7.114 - 2026-12-06

- The console renders at most the first 1,000 lines of a JSON result. A longer result says how many lines are not shown and offers **Download full JSON** for the whole response, so a large query no longer freezes the tab while it mounts. A result on screen is no longer formatted and rendered again on every 15 s health or session check, which made the page stutter while a large result stayed open. The document inspector's JSON tab shows a stored embedding as its length instead of one number per line; editing still opens the full document.

## v2.7.113 - 2026-12-06

- `cognigraph embed` now reads a JSONL file one line at a time and sends it in requests of at most 1 MiB and 1,000 items (`--request-bytes`, `--request-items`). Files larger than the embed route's 2 MiB body limit are therefore stored instead of being refused with 413. Each line is checked before anything is sent. Each request is stored on its own, so a run that fails partway reports which lines are already stored and the `--start-line` to resume from. An empty file now succeeds without contacting the server. Giving `--text-field` or `--batch-size` twice is now an error.

## v2.7.112 - 2026-12-05

- Verified artifact evaluation (Enterprise) parses, canonicalises and hashes its artifacts in stages on worker threads set aside for blocking work, instead of on the threads that serve requests. A cancel or pause of a large evaluation job now takes effect within about a second. Before, it waited for the parsing or hashing then under way to finish, which could take several seconds. The authority lock is now held only while the final attestation check runs, not while the receipt is built. Each artifact's bytes are kept once instead of being copied for every check, and an evaluation hashes each verified artifact once, so it finishes slightly faster. Receipts and repair generation records are unchanged.

## v2.7.111 - 2026-12-05

- Faster signed-governance reads (Enterprise). A stored promotion evidence record, artifact attestation, repair revision, policy, approval or key is checked in full the first time a server process reads it and is then remembered, so reading it again, listing attestations and the governance checks behind promotions and repairs no longer re-verify every signature and digest. A record changed in the store since it was checked is checked again and still refused. Creating an attestation or a repair revision serializes its manifest or candidate once for its size limit and digest, and no longer re-measures every stored manifest or candidate for the tenant's storage limit.

## v2.7.110 - 2026-12-05

- Faster construction grounding: each chunk is lowercased and negation-scanned once however many rules, triggers and gate variants are checked against it, and a space type's triggers, vetoes and entity surfaces are prepared once per run instead of once per chunk. The draft job's final cross-document trigger check and gate advice (`POST /api/construct/advise`) are several times faster on large corpora. Grounded facts, trigger spans and attribution are unchanged.

## v2.7.109 - 2026-12-05

- Construction ingest replaces a chunk's mentions, facts and fact verdicts by selecting only that chunk's rows, instead of reading those three collections whole for every call. A long ingest job no longer slows down batch by batch, and a small ingest into a store that already holds many spaces stays fast.
- Ingests into different spaces no longer wait for each other: each space is serialized on its own, and only the short final commit is shared.
- Non-unique indexes now answer equality filters: `POST /api/collections/{name}/indexes` with `unique: false` declares an index that reads the matching documents instead of scanning when a CGQL `FILTER` has `==` on all of its fields. The index listing's `used_for_reads` reports it. Ingest declares one, `space_evidence_chunk`, on `mentions`, `facts` and `fact_semantics`.

## v2.7.108 - 2026-12-05

- Graph traversal keeps one copy of each vertex and edge document however many paths pass through it, so traversals over large documents, such as vertices with embeddings, use far less memory. Paths and scores are unchanged.
- A traversal whose paths carry more than 64 MiB of vertex and edge documents is refused with 400, beside the existing 10,000-path limit, on `/api/graph/traverse`, in CGQL and in Lua `graph.traverse`.
- `POST /api/search/graph-augmented` spends one traversal budget for all of its seeds, and lists every seed it did not expand, with the reason, in a `warnings` entry with code `unexpanded_seeds`. Before, a seed whose traversal failed was silently left without graph context.

## v2.7.107 - 2026-12-05

- Faster vector, semantic, hybrid and graph-augmented search on large collections: the first, approximate pass keeps only the candidates it needs instead of building and sorting a list as long as the collection, so the memory a search uses no longer grows with the number of stored vectors. Results and their order are unchanged. Paged stores read each candidate once instead of twice.

## v2.7.106 - 2026-12-05

- Vector, text, semantic, hybrid and graph-augmented search, `POST /api/graph/traverse`, `GET /api/graph/relationships`, `GET /api/documents` and the snapshot export now run their store work off the server's request workers, as CGQL already did. A few slow searches no longer hold up health probes and every other request, and a request past `COGNIGRAPH_REQUEST_TIMEOUT_SECS` answers 408 on time instead of when the scan ends.
- The draft job's final grounding pass and artifact blob verification also run off the request workers; blob verification reads in 1 MiB pieces in one background task.

## v2.7.105 - 2026-12-05

- Enterprise: `POST /api/construct/directed` no longer holds the server-wide promotion boundary while it waits for the model, so a slow completion stops delaying every tenant's ingestion, deployments, promotion reads, job transitions and tenant suspension. Admission is checked again before anything is written: a deployment of the space, a tenant suspension or a re-created tenant that lands during the call wins and the request writes nothing (409 or 403). A missing space is now created only after the model has answered.

## v2.7.104 - 2026-12-05

- Enterprise: graph-augmented search reads only accepted `relation_rank_hint` neurons to reweight its graph facts, and none when the trace is empty and no warning applies; before, it loaded the whole named collection on every uncached request. `neurons_collection` accepts only `"neurons"`, the one collection neurons live in; any other name is refused with 400.

## v2.7.103 - 2026-12-05

- Security, Enterprise: `POST /api/construct/answer-eval` now needs write scope (`GraphWrite`), like the other routes that call the completion provider; a Viewer or ScriptRunner token gets 403. `/api/construct/evaluate` and `/api/construct/advise` stay at read scope.
- `POST /api/construct/answer-eval` asks at most 100 questions per request; a larger eval spec is refused with 400 before any model call.

## v2.7.102 - 2026-12-05

- Embedding and completion provider calls are retried twice after a 408, 429 or transient 5xx answer, a timeout or a refused connection, waiting for the provider's `Retry-After` of up to 30 seconds or a short jittered backoff. Before, one throttled answer failed the request.
- `POST /api/documents/embed`: when a batch fails for good, or the client goes away, no further provider call starts for that request; before, the queued batches were still sent and their results discarded.
- `POST /api/documents/embed`: with `upsert: true` the choice between insert and merge is made inside the store transaction, and a key repeated in one request merges instead of failing with 409. An `embedding_field` equal to `text_field`, empty, starting with `_` or naming `created_at` or `updated_at` is refused with 400 before any provider call.
- `POST /api/batch` accepts an `upsert` operation: merge into the document with the same `_key` if one exists, otherwise insert.

## v2.7.101 - 2026-12-05

- The vector, semantic, hybrid and graph-augmented search routes no longer return each document's stored `embedding` field; send `include_embedding: true` to keep it. Cached results leave it out too.
- The query result cache is bounded in bytes as well as entries: `COGNIGRAPH_QUERY_CACHE_MAX_BYTES` (default 128 MiB) evicts the least recently used results, and `COGNIGRAPH_QUERY_CACHE_MAX_ENTRIES` now accepts at most 100000 and reserves nothing up front.
- Query cache performance: a lookup that finds nothing similar enough no longer copies keys or results or changes which entries are evicted next, and a hit shares the cached results instead of copying them. Lookup allocations no longer grow with the number of cached entries.
- Enterprise, multi-tenant: when the tenant store cap is reached, the store closed is now always the least recently used one; stores used within the same millisecond could be closed in the wrong order.

## v2.7.100 - 2026-12-05

- Enterprise, multi-tenant: tenant stores are now opened on demand and closed again. `COGNIGRAPH_MAX_OPEN_TENANT_STORES` (default 64) caps how many are open, closing the least recently used one that no request is using; when all are in use a request answers 429 with `Retry-After`. `COGNIGRAPH_TENANT_STORE_IDLE_SECS` (default 300) closes stores left unused. Before, every tenant store was opened at startup and stayed open.
- Enterprise, multi-tenant: startup recovers durable work only for tenants that have some, recorded in the control store; other tenants are checked at their first request. The first start after the upgrade recovers every tenant once.
- `COGNIGRAPH_CACHE_BYTES`, the new `COGNIGRAPH_PAGE_CACHE_BYTES` (redb page cache, default 1 GiB) and `COGNIGRAPH_QUERY_CACHE_MAX_ENTRIES` are process-wide budgets in multi-tenant mode, divided among the open tenant stores; before, each tenant store had the full amount.

## v2.7.99 - 2026-12-05

- Security: passwords can now be changed. `POST /api/auth/password` changes your own (the current password is required); `POST /api/users/{key}/password` and `cognigraph user password KEY` let a tenant Admin reset one. API tokens keep working after a change.
- Security: JWT sessions can be revoked. A password change, `DELETE /api/auth/sessions` (sign out everywhere) or `DELETE /api/users/{key}/sessions` (Admin, also `cognigraph user revoke-sessions KEY`) ends every session issued before it; sessions from earlier versions count as issued at the start.
- Security: a changed `COGNIGRAPH_ADMIN_PASSWORD` or `COGNIGRAPH_HOST_ADMIN_PASSWORD` is applied at the next start and revokes that account's sessions, with a log line naming the variable; before, the old password silently kept working. While set, the variable owns the password and the API refuses to change it. Changing `COGNIGRAPH_HOST_ADMIN_PASSWORD` is the host-level reset for `host-admin`.

## v2.7.98 - 2026-12-05

- Export performance: `GET /api/admin/export` streams the snapshot instead of building it whole. With a redb store it reads one read transaction, so writers no longer wait for an export, and the server holds about one 64 KiB chunk at a time instead of several copies of the database. A failure part-way ends the response early; `cognigraph export` refuses an incomplete snapshot as before.
- `cognigraph export` writes the server's bytes as they arrive (compact JSON, no longer re-indented), checking in the same pass that they form a complete snapshot, instead of parsing and re-encoding the whole snapshot in memory.
- Enterprise: snapshot import no longer copies the whole snapshot to remove the collections it rebuilds.

## v2.7.97 - 2026-12-05

- `cognigraph import` restores a snapshot of any size: it sends the file in requests of at most 64 MiB (`--part-bytes N` to choose), reading it from disk twice instead of holding it in memory. A file that is not a complete snapshot, or that cannot be sent, is refused before anything is imported. Control, governed and generated records travel together in the last request.
- Documented: one `POST /api/admin/import` request carries at most 1 GiB; a larger body is refused with 413 and nothing is written.

## v2.7.96 - 2026-12-05

- CGQL performance: an `UPSERT` without `_key` reads only the documents its search fields match, and uses a unique index on a search field as a lookup, instead of listing the whole collection for every row. Each search counts as one source row (`COGNIGRAPH_CGQL_MAX_SOURCE_ROWS`). Mutations read `OLD` and `NEW` back only when `RETURN` uses them.
- CGQL fix: `UPSERT {}` matched an arbitrary document. An empty search object is now refused before any read or write.
- Documented: two concurrent `UPSERT`s with the same search can both insert unless a unique index covers a search field, and a many-row mutation commits once per row.

## v2.7.95 - 2026-12-05

- CGQL fix: a join filter such as `FILTER b.k == (b.j == 1 ? "x" : "y")` or `FILTER b.k == FIRST([b]).k`, where the inner `FOR` variable appears on the right only inside a conditional or a field access, failed with "identifier not found" when the outer `FOR` had more than one row. It now answers.

## v2.7.94 - 2026-12-05

- CGQL performance: `UNIQUE`, `INTERSECTION` and `MINUS` hash their values, so their time grows linearly with the input instead of with its square; a call on tens of thousands of values no longer holds a query past its time budget.
- CGQL fix: `UNIQUE`, `SORTED_UNIQUE`, `INTERSECTION` and `MINUS` now treat values exactly as `==` does inside arrays and objects, as documented: a stored `[1]` and `[1.0]`, or `{"a": 1}` and `{"a": 1.0}`, are one value. Before, these were kept apart, and `SORTED_UNIQUE` could return such a value twice.

## v2.7.93 - 2026-12-05

- CGQL resource bounds: with a source-row cap (`COGNIGRAPH_CGQL_MAX_SOURCE_ROWS`) a collection scan now fetches at most one row more than the cap has left, so a query over the cap fails without reading the whole collection. The documents a scan fetches now count against the memory budget (`COGNIGRAPH_CGQL_MAX_MEMORY_BYTES`) when they arrive, so the budget bounds what a query holds; a query that reads a large collection in full may need a larger budget than before.
- CGQL performance: `SORT … LIMIT` selects the rows the limit keeps and sorts only those, and `COLLECT … AGGREGATE` keeps one running value per group instead of every input. Results are unchanged.

## v2.7.92 - 2026-12-05

- CGQL fix: `SORT` on a key whose values are of different kinds, such as a field that is missing or null in some documents and a number in others, had no defined order and could fail the query. Values of different kinds now sort null < bool < number < string < array < object, the order `SORTED()` uses; `DESC` reverses it, and equal keys keep their input order.

## v2.7.91 - 2026-12-05

- CGQL memory: a `LET` bound to a subquery that does not read the row (a semi-join such as `LET allowed = (FOR …) FOR u IN users FILTER u.role IN allowed`) is held once for the query instead of being copied into every row, so it is charged once against the memory budget; such queries no longer fail with "query exceeded its memory budget" when their result fits.
- CGQL performance: `x IN list` against a bind variable, an array of literals or such a `LET` builds a hash set once per query, both in the executor and in filters pushed to the scan, so its cost no longer grows with the list's length; the list is no longer copied per row. `REGEX_TEST` and `REGEX_REPLACE` reuse one compiled pattern across rows. Results are unchanged.

## v2.7.90 - 2026-12-05

- Native read performance: an equality filter on `_key`, or on the field of a single-field unique constraint, now reads the matching document instead of scanning the collection, in every storage mode; results are unchanged, including numbers stored as integers or floats. `EXPLAIN` and `EXPLAIN ANALYZE` report the index used as `lookup` on the collection scan.
- The index listing (`GET /api/collections/{name}/indexes`) marks each declaration with `used_for_reads`. Compound unique constraints and non-unique declarations are not used for reads.

## v2.7.89 - 2026-12-05

- Native write concurrency: each single-document write held the database's state lock while it synced to disk, so every read, including reads of other collections that never touch the disk, waited for the sync. A write now commits to storage without holding that lock and takes it only to make the already durable change visible; writers still run one at a time and a write is never visible before it is durable. A create in an existing collection no longer rewrites the collection's catalog entry.

## v2.7.88 - 2026-12-05

- Native paged-mode performance: every read served from the document cache searched the cache's whole recency list while holding its lock, so a full cache made cached reads slower than reading the store, and traversals and edge lookups slowed down as the cache filled. Cache hits, overwrites and removals now take constant time, and a cached document is copied after the lock is released.
- A document larger than the whole cache budget (`COGNIGRAPH_CACHE_BYTES`) is no longer cached; previously caching it evicted every other cached document.

## v2.7.87 - 2026-12-05

- Native graph performance: looking up the edges of one vertex read the whole edge collection on every call; it now uses the adjacency index that traversal already keeps, so its cost follows the vertex's number of edges. Evaluation, side views, the relationships endpoint and the Lua binding all use this lookup. Results and their order are unchanged; in paged mode an `embedding` field on an edge is now left out, as it already is when the edge is read as a document.
- Graph-augmented search ranks its candidate edges with each edge's ranking key computed once instead of on every comparison; the selected edges are unchanged.

## v2.7.86 - 2026-12-05

- Native search performance: a write to any collection used to invalidate the quantized vector, adjacency and text indexes of every collection, and the next search rebuilt them while writes waited. Indexes are now stamped per collection, so writes to one collection leave the others' indexes in place, and a saved text index stays valid across a restart while only other collections were written.
- A stale index is built once however many searches need it together, and writes commit while it is built. After an older binary has written to a database, the next open treats its saved text indexes as stale, so they are rebuilt on first use.

## v2.7.85 - 2026-12-05

- Data-integrity fix, console: creating a document from a collection page also wrote fields the user never entered: a fixed `owner` of `admin@cognigraph.local` whoever was signed in, `tags`, `createdAt`, `updatedAt`, `embedding_status: "missing"` and `content: {"status": "draft"}`. The console now sends only the title, category and summary from the dialog; the server adds its own key and timestamps as before. Documents created earlier keep those fields.

## v2.7.84 - 2026-12-05

- Data-integrity fix, console: the Operations snapshot export saved the snapshot after a JavaScript parse and re-serialisation, so integers beyond 2^53 were rounded (`9007199254740993` became `9007199254740992`) and `1.0` became `1`, and importing that file restored different values. The console now saves the server's response bytes unchanged; the result panel reports the file size instead of a collection count.

## v2.7.83 - 2026-12-05

- Enterprise promotions: a single failed store read while a head was reconciled (including on `GET /api/promotions/current/...`) or while promotion status was computed blocked every promotion, governance and ingest mutation for the tenant until `POST /api/admin/promotions/recover`. A failed store read or write is now returned to the caller without blocking; only a stored record that fails validation does.
- When a committed promotion or rollback cannot write its head, replaying the same request or an applied `POST /api/admin/promotions/reconcile` for that target now also lifts the mutation block it set, as the error text says. The text also names recovery for a block with another cause.

## v2.7.82 - 2026-12-05

- Enterprise jobs: when a worker error or panic could not be recorded because the store refused the write, the job stayed `Running` with its concurrency slot held until a restart. The failure write is now retried, a write that still fails is logged as an error, and `/api/admin/jobs/status` counts such jobs as `stranded_jobs`.
- New Admin route `POST /api/admin/jobs/recover` (CLI `cognigraph job recover [--dry-run]`) finishes jobs left `Running` or `CancelRequested` with no worker: a recorded failure becomes `Failed`, a pending cancellation `Canceled`, and any other running record is requeued, as a restart would. Jobs a worker still holds are never touched.

## v2.7.81 - 2026-12-05

- Data-integrity fix, multi-tenant mode: a tenant deletion that failed part way (for example on a data directory the server cannot write) could remove the tenant record but leave its store file, and creating the same name again attached the old data. Deletion now quarantines the files before it removes the record; a failed deletion stays suspended and is finished by a repeated DELETE or at the next start.
- Creating a tenant whose store files are already in the data directory is refused unless the request sets `adopt_existing_store` (`cognigraph tenant create NAME --adopt`). Recovering a deleted tenant and migrating a single-store deployment now use that flag.

## v2.7.80 - 2026-12-05

- Construction grounding: a blank line now ends a negation clause, so a negated heading such as "Not for external use" no longer suppresses the paragraph after it. A single line break does not end the clause, so a negation wrapped onto the next line still applies.
- Governed raw-document evaluation: a line-aware preparation plan keeps one line break between lines and a blank line between paragraphs, so a heading, bullet or table line stays its own sentence for `require_in_sentence` gates. It pairs with a deriver version that applies the blank-line rule; a matching plan exists for caller-prepared corpora. The existing plans, their outputs and their receipts are unchanged.

## v2.7.79 - 2026-12-05

- Construction evaluation: `/api/construct/evaluate`, `/api/construct/answer-eval` and `/api/construct/propose` answer 400, naming the question and the line, when an expected or forbidden fact is not `source --RELATION--> target` with non-empty parts. Before, such a line was skipped, so a mistyped forbidden fact could report restraint as passing over a smaller total. A name containing `--` is refused as ambiguous.

## v2.7.78 - 2026-12-05

- Semantic, hybrid and graph-augmented search: a document that carries its own embedding is returned under its own `_id` with its body even when it has a `document_id` field; that field is followed only when it names an existing document in another collection. Hybrid search now fuses both legs of such a document into one row, and a chunk whose source was deleted is returned as itself.
- Graph-augmented search: a seed that another seed links to keeps `source: "semantic"` and its own score, and a document reached by several paths gets the best score and the fewest hops, whatever order the seeds are expanded in.

## v2.7.77 - 2026-12-04

- Semantic search with the query cache on: a cache-assisted response holds only documents that meet the request threshold for this query, `score` is cosine similarity on every path, and the fused rank moves to a new `fused_score` field. Before, a similar earlier query could add rows below the threshold and replace their scores.

## v2.7.76 - 2026-12-04

- Helm chart README: with Enterprise multi-tenancy, `cognigraph export` covers the token user's tenant; a volume snapshot holds every tenant and the control store.

## v2.7.75 - 2026-12-04

- Tooling: the Taskfile tests read Task's plan on CI runners too, where Task colours its output.

## v2.7.74 - 2026-12-04

- Tooling: `task` (Taskfile) is the single entry point for local checks, the push hook and CI; `task --list` shows them. The Helm chart check is now a Bun script.
- Helm chart 0.3.0: the backup CronJob and its `python:slim` image are removed. Back up with the `cognigraph export` CLI bundled in the image or a volume snapshot; values that still enable the old job are refused.

## v2.7.73 - 2026-12-04

- Housekeeping: comments and documentation state behaviour without internal tracking references. Reports written by the verification scripts name their check in a `check` field instead of `issue`.

## v2.7.72 - 2026-12-04

- Documentation: the repository keeps developer documentation only, and this file is the public change summary.

## v2.7.71 - 2026-12-04

- Static binaries on the distroless static base.

## v2.7.70 - 2026-12-04

- Planning record only; no product change.

## v2.7.69 - 2026-12-04

- Fix: The runtime image no longer ships OpenSSL.

## v2.7.68 - 2026-12-04

- Fix: Text searches after a write share one index build.

## v2.7.67 - 2026-12-04

- Fix: Subquery clauses are counted one by one.

## v2.7.66 - 2026-12-04

- Security fix: CGQL depth is enforced on the tree and on values.

## v2.7.65 - 2026-12-04

- Security fix: Lua limits hold in finalizers and coroutines.

## v2.7.64 - 2026-12-04

- Code review findings recorded; no product change.

## v2.7.63 - 2026-12-04

- Drop unused dependencies.

## v2.7.62 - 2026-11-12

- Security: A setting the server cannot read stops the start.

## v2.7.61 - 2026-11-11

- Engineering workflow only; no product change.

## v2.7.60 - 2026-12-03

- Replace chrono with time.

## v2.7.59 - 2026-12-03

- Dependency refresh with redb 5, and preparation on Unicode 18 tables.

## v2.7.58 - 2026-11-11

- Dependency refresh: Biome 2.6.7 and @babel/runtime.

## v2.7.57 - 2026-11-11

- HTTP CGQL runs off the async workers and can be cancelled.

## v2.7.56 - 2026-11-11

- CGQL errors answer the status of whoever caused them.

## v2.7.55 - 2026-11-11

- Compatible dependency refresh.

## v2.7.54 - 2026-11-11

- Security fix (Enterprise governance): Snapshot import refuses unsigned promotion records.

## v2.7.53 - 2026-11-11

- Resource-exhaustion fix: CGQL intermediate-row, memory and time budgets.

## v2.7.52 - 2026-11-11

- Data-integrity fix (Enterprise governance): One Idempotency-Key namespace for signed authority.

## v2.7.51 - 2026-11-11

- Security fix (Enterprise multi-tenancy): Error log attribution.

## v2.7.50 - 2026-11-11

- Data-integrity fix: CLI export safety.

## v2.7.49 - 2026-11-11

- Security fix: Traversal depth cap and path budget.

## v2.7.48 - 2026-11-11

- Security fix: Search limits and field-name validation.

## v2.7.47 - 2026-11-11

- Data-integrity fix: Document depth limit.

## v2.7.46 - 2026-11-11

- Data-integrity fix: Mutation keys name the target collection.

## v2.7.45 - 2026-11-11

- Security fix: CGQL text limits.

## v2.7.44 - 2026-11-11

- Security fix: Lua sandbox allow-list.

## v2.7.43 - 2026-11-11

- Dependency refresh, Tantivy 0.27 and advisory closure.

## v2.7.42 - 2026-11-11

- Repository housekeeping; no product change.

## v2.7.41 - 2026-11-11

- Enterprise Clippy gate and toolchain canary.

## v2.7.40 - 2026-11-11

- Code and documentation review findings recorded; no product change.

## v2.7.39 - 2026-09-23

- Embedding recall benchmark re-run on five models and five languages; no product change.

## v2.7.38 - 2026-09-23

- Side-view gap source measured under trigger ablation; no product change.

## v2.7.37 - 2026-09-23

- Side views as a proposal source.

## v2.7.36 - 2026-09-23

- Split draft.rs and grounding.rs; pin grounding output.

## v2.7.35 - 2026-09-23

- Split the construct proposal and directed modules.

## v2.7.34 - 2026-09-23

- Distroless runtime and in-server root start-up.

## v2.7.33 - 2026-09-23

- TypeScript client for Bun and Node.

## v2.7.32 - 2026-09-23

- Commit the dump fixtures' dotfile case.

## v2.7.31 - 2026-09-23

- Offline ArangoDB dump importer.

## v2.7.30 - 2026-09-23

- ArangoDB dump import contract and fixtures.

## v2.7.29 - 2026-09-23

- Lifecycle tests on an explicit stack.

## v2.7.28 - 2026-09-23

- Compatible dependency refresh.

## v2.7.27 - 2026-09-22

- Native arm64 builds and multi-architecture publication.

## v2.7.26 - 2026-09-22

- Unique constraints on document collections.

## v2.7.25 - 2026-09-22

- Bind variables in LIMIT.

## v2.7.24 - 2026-09-22

- Every cognigraph-construct module keeps its tests in a sibling file.

## v2.7.23 - 2026-09-22

- Move the draft and grounding tests out of their modules.

## v2.7.22 - 2026-09-22

- Construction gate refusals are recorded in a ledger.

## v2.7.21 - 2026-09-22

- Graph-augmented search warns when accepted rank hints are inert.

## v2.7.20 - 2026-09-22

- Pin CI jobs to the ubuntu-24.04 runner image.

## v2.7.19 - 2026-09-22

- CodeMirror patch releases.

## v2.7.18 - 2026-09-22

- Dependency refresh.

## v2.7.17 - 2026-09-22

- Patch rustls for RUSTSEC-2026-0285.

## v2.7.16 - 2026-09-22

- Construct lifecycle documentation.

## v2.7.15 - 2026-09-14

- Dependency refresh and container vulnerability remediation.

## v2.7.14 - 2026-09-13

- Stable Docker image aliases.

## v2.7.13 - 2026-09-13

- Source snapshot maintenance.

## v2.7.12 - 2026-09-13

- Raw test captures moved out of the public repository; hosted QA runs on demand.
- Archived documentation navigation is validated.

## v2.7.11 - 2026-09-13

- Docker Hub repositories set up.
- Browser regression: select the login form before measuring logout layout.

## v2.7.10 - 2026-09-13

- Browser regression: wait for login rendering before geometry checks.

## v2.7.9 - 2026-09-13

- GitHub branch protection and Renovate activation.

## v2.7.8 - 2026-09-13

- Develop integration branch and Renovate dependency maintenance.

## v2.7.7 - 2026-09-12

- Explicit storage mounts for Railway builds.

## v2.7.6 - 2026-09-12

- Community deployment packaging.
- Resolve an lru unsoundness advisory in Native storage.

## v2.7.5 - 2026-09-12

- Verify Helm backups with Linux ownership semantics.

## v2.7.4 - 2026-09-12

- Bound asynchronous lifecycle test waits by elapsed time.

## v2.7.3 - 2026-09-12

- Align local verification with current stable Rust.

## v2.7.2 - 2026-09-12

- Native-only runtime; CI verification on pull requests and main.

## v2.7.1 - 2026-09-11

- Console remediation: API-origin handling, import fidelity, tenant and role boundaries, keyboard navigation and accessibility.

## v2.7.0 - 2026-09-11

- Community builds and a fresh repository.

## v2.6.2 - 2026-09-11

- Repository data removal.

## v2.6.1 - 2026-09-10

- Workflow gates, dependency maintenance and Collections fixes.

## v2.5.0 - 2026-07-07

- Measured authority in the construction loop: model-bound review judges, two-judge agreement for direction-critical facts, and resumable review drains.

## v2.4.0 - 2026-07-07

- Measured instruments for Semantic Neurons authoring: purpose-specific review judges and a gate advisor.

## v2.3.0 - 2026-07-06

- Agentic review: a schema-constrained LLM judge under an authored, per-space, risk-tiered review policy.

## v2.2.0 - 2026-07-06

- Governance: an attributed review trail, the measure-repair-prove lifecycle over HTTP, and author-scoped grounding gates.

## v2.1.0 - 2026-07-06

- Batch embedding, grounding over HTTP, a persistent embedding cache and the DataOps guide.

## v2.0.0 - 2026-07-05

- First tagged release: CGQL v2 with joins and subqueries, redb persistence, Semantic Neurons governed construction, authentication and roles, a semantic query cache, Docker packaging, backup and restore, and the CLI.
