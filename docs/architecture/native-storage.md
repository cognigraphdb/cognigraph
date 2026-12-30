# Native Backend Storage Model

Status: implemented with M3 (2026-07-02); identity metadata added with schema
2 (2026-09-08), unique-index tables with schema 3 (v2.7.26); the store is at
schema 4 since v2.19.0, which gave vectors a table of their own. Applies to
`cognigraph-native`.

## Design

In the default resident mode, the native backend is **memory-primary,
redb-durable**:

- The full working set lives in memory (`NativeState`: collection → ordered
  key → JSON document), exactly as in the pure in-memory backend. A
  document's stored vector (its top-level `embedding`) is not part of that
  tree: embedded vector mode holds it packed beside it, one 64-bit float per
  component, and sidecar mode leaves it to the store and the sidecar. Resident
  document lookups, listings and traversals use the in-memory tree.
  Embedded search uses resident vectors. Persistent sidecar search scans
  quantized candidates from the mapped index and in-memory changes. It
  reads each candidate's vector from redb for exact reranking, even in
  resident mode, and then the documents of the best. One snapshot of the
  store gives both, so they belong together. CGQL uses the same search path.
- When a storage path is configured, every write operation is **written
  through** to a [redb](https://github.com/cberner/redb) database and
  committed *before* the in-memory state is mutated. If the commit fails, the
  operation fails and memory is untouched.
- On startup the entire database is loaded into memory.

In opt-in paged mode (`COGNIGRAPH_STORAGE_MODE=paged`), redb is primary for
document bodies: collection types and key sets remain resident, documents are
loaded through a bytes-bounded LRU, vectors use the mmap sidecar, and BM25 uses
generation-stamped Tantivy directories. Both modes implement the same
`GraphBackend` contract.

Writers are serialized by a writer mutex held from validation to
publication. A write validates against memory under the exclusive state lock,
releases that lock for the durable commit, then takes it back to publish: the
memory change, the collection stamps, the published store identity (generation
and revisions) and cache/sidecar updates all change together. Readers keep the
previously published state during the commit instead of waiting for it, and
never see a write before it is committed (and durable, except inside a
many-row CGQL statement: see Durability below). In paged and sidecar
mode rows are read from the store, which a commit changes before its change is
published, so the writer leaves readers a store snapshot from before the commit.
Every read of a row, scan and search goes there until the publication, so all
reads see a write at the same moment. Paged point reads validate the
resident key/catalog state and hold the read lock through any redb fetch and
cache fill, so a fill that read the store before a publication finishes before
that publication replaces it. Collection drop clears its cached documents and
loaded sidecar at publication, preventing stale fills and reads across
drop/recreate. A row that exists and cannot be read (an I/O error, an
unreadable value) fails the search, traversal or edge upsert that needs it;
the vertex at the end of a dangling edge, which no longer exists, is no failure: a
traversal returns it as `{"_id": …}`. Cold vector-sidecar builds hold the read lock from their
revision check to their publication. A sidecar vector search takes the vectors written
since the file was built, and a snapshot of the store, under one hold of the lock; it
scans, filters, scores and returns from these, so its answer is of one moment
whatever is written while it runs. Derived structures (text indexes,
vector sidecars) compare against the published identity, never the store's
own, because the store moves at commit and memory only at publication.

Why this shape first:

- The `GraphBackend` contract and shared conformance/corpus tests keep passing
  unchanged; persistence is an additive property, not a rewrite.
- Correctness is easy to reason about: one write transaction per backend
  operation, writers serialized from validation to publication, and memory
  published only after its commit, so disk and memory never reorder relative
  to each other.
- redb is a pure-Rust embedded library (MIT/Apache, pinned) — a dependency in
  a different risk class from a third-party database server.

Accepted limitation (resident mode, the default): **the dataset must fit in RAM**, where small documents take several times their size as JSON ([capacity notes](../operations/running.md#capacity-notes)). Paged mode lifts this to a keys-resident ceiling. That is consistent with
the product's current scale target and is revisited in "Migration path" below.

## redb schema (version 4)

Five data tables plus metadata and identity:

| Table | Key | Value |
|-------|-----|-------|
| `meta` | `&str` (`"schema_version"`, `"data_generation"`) | `u32` — schema `4`, numeric mutation generation |
| `identity` | `&str` (`"database_id"`, `"data_revision"`, `"collection_revision\0{collection}"`, `"collection_revisions_through"`) | UUID strings — the database identity (kept by every open and write; replaced once by an upgrade from schema 1 or 2), unique token for the latest commit, the latest commit that changed each collection, and the latest commit that maintained the per-collection revisions |
| `collections` | `&str` collection name | `u8` — `0` = Document, `1` = Edge |
| `documents` | `&str` composite `"{collection}\u{0}{key}"` | `&str` — the document as compact JSON, as a read returns it: without its `embedding`, with the `_vector` marker |
| `vectors` | the same key as in `documents`; a row only where the document has an `embedding` | `&[u8]` — the `embedding`; its first byte names the form |
| `indexes` | `&str` composite `"{collection}\u{0}{index}"` | `&str` — the `IndexDef` as JSON, name resolved |
| `index_entries` | `&str` composite `"{collection}\u{0}{index}\u{0}{value key}"` | `&str` — the document key holding that value under a unique index |

Notes:

- One `documents` table with a composite key (NUL separator) instead of one
  redb table per collection. Prefix ranges (`"{name}\u{0}"` ..
  `"{name}\u{1}"`) give per-collection iteration in key order, which matches
  the in-memory `BTreeMap` ordering exactly.
- A vector stands apart from its document because redb reads a value whole: a
  read that needs no vector then takes none from the disk, and neither does a
  write that leaves the vector alone. Both rows of a document change in one
  transaction, and a read transaction sees both as of one moment.
- The first byte of a `vectors` row is `1` for an array of numbers, stored as
  64-bit little-endian floats; `2` for the same with one bit per number in
  front, set for those written as JSON integers; `3` for the JSON text of
  every other `embedding` (a string, an object, a list with something else than
  numbers in it, an integer beyond 2^53). A document whose marker tells of a vector that is not
  there, or that has another length, is reported by name by every read that
  puts the two together: an export, a start with embedded vectors, a build of a
  `.vectors` file and `cognigraph store check`. An `embedding` that is no
  vector, such as a string or `null`, has no marker, so the loss of its row alone
  would not be noticed.
- Consequently, collection names and document keys **must not contain
  `\u{0}`**. Writes reject offending names with a validation error in
  every storage mode, the in-memory one included, so an export of any store
  imports into a persistent one.
- A new collection, created explicitly or by the first write into it
  (document, batch, edge, embedding, snapshot import), also needs a name a
  document id can address: not empty and without `/`, which separates an
  id's collection from its key. Every write path refuses such a name with a
  validation error before anything is written.
- Edges are stored identically to documents (they are JSON documents with
  `_from`/`_to`); the collection's type lives in `collections`.
- Every stored document is a JSON object; a `_key` it gives is a non-empty
  string, and an edge has string `_from` and `_to`. One check enforces this
  on every write path (create, update, replace, edge upsert, atomic batch,
  bulk insert and snapshot import): update and replace check the document
  they would store, so a rewrite cannot take an edge's endpoints away, an
  update's merge must itself be an object (in an atomic batch too, where
  any other value refuses the whole batch), and edge upsert data must be an
  object. A refused write changes nothing.
- A read returns a document without its `embedding` in every mode (point
  reads, listings, update and replace results, batch results, search hits,
  traversal vertices), and filters and projections see that same document,
  so a predicate or projection on `embedding` answers the same in every
  mode. The store keeps it: a snapshot export returns it as written, and a
  partial update that does not name it leaves it as it was. The packed vector,
  in the store and in memory in embedded mode, is exact:
  components written as JSON integers come back as integers, and an
  `embedding` that is not an array of numbers each exactly representable as
  a 64-bit float (a string, an object, an integer beyond 2^53) is held as
  written. The quantized index and the exact re-rank read the packed values,
  so scores are those of the stored JSON numbers.
- In place of the vector, a read carries a read-only `_vector:
  {"dimension": n}` when the stored `embedding` is a non-empty array of
  numbers. The marker is derived where a write splits the vector off the
  document, and stored with it, so a read pays nothing for it. Every write path
  drops a written `_vector` (stamping, bulk insert, snapshot import), and an
  export leaves it out. A replace whose
  body carries `_vector` and no `embedding` takes the stored vector over,
  so a read-modify-write keeps it.
- Unique constraints are persisted, not derived: the definition and
  every entry are written in the same transaction as the document they
  describe, so the constraint is exact after reopen in every mode from its
  stored entries, and paged mode enforces it from the resident entry mirror.
  One kind is verified instead: a unique constraint with a field on
  `embedding` (the field itself or a path under it). On every open, each
  such constraint costs one pass over its collection's stored rows (paged
  mode reads each row from redb), which rebuilds its entries and records
  rows that share a value. A resident store written before v2.9.45 could
  persist such a constraint without the entries of the vectors it was
  declared over (see the index entries section below). A store without such
  a constraint reads no bodies for its constraints when it opens; with
  several, each one adds its own pass, even when they cover the same
  collection.
  The value key is the canonical JSON array of the indexed values. Dropping a
  collection removes its definitions and entries in the same transaction.
- Durability: redb's default commit durability (fsync per commit). One
  backend write operation = one transaction. The exception is a CGQL
  statement that writes more than one row: each row is still its own
  transaction, applied and published when it returns, but committed without
  waiting for the disk, and the statement ends with one empty durable commit
  that makes all of them durable, whether it succeeded or failed. A stop
  before that commit loses the statement's rows together, back to the last
  durable commit. The scope is the statement's task; a write from any other
  request is durable when it returns, and makes the deferred rows durable
  with it. A create in an existing
  collection does not rewrite its catalog row.
- A CGQL mutation that computes a row from its document watches the
  collection from before it reads. The store notes the keys that others write
  to a watched collection, under the writer lock and before readers can see
  the commit, and refuses to commit the row if its key is among them. The
  statement then [computes the row again](../reference/cgql.md#documents-that-others-change).
  Writes that no statement watches are not noted.
- Every successful mutation updates `data_revision` in that same transaction.
  Failed mutations leave it unchanged. Unlike a numeric generation, this UUID
  does not repeat when a backup is restored and different writes follow.
- The same transaction sets `collection_revision` of every collection it
  names to that UUID (dropping a collection removes its entry) and records it
  as `collection_revisions_through`. A database last written by a binary that
  does not keep collection revisions has a `data_revision` past that marker;
  the next open then sets every collection's revision to the current
  `data_revision`, so no saved derivative survives such a write.
- Persistent derivative filenames include the database identity in their
  hashed input. Warm text and vector loads also validate the indexed
  collection's committed revision. A write to another collection leaves
  that revision intact. On stores without current collection revisions
  the compatibility step above establishes them before warm loading.

### Collection ensure idempotency

`ensure_collection` checks the catalog in the same write session as
creation. An existing collection is a true no-op: its original type, documents,
process write version, durable generation, and revision are preserved. As
before, requesting a different type does not convert an existing collection.
Concurrent ensures of a missing name commit only one creation; a real creation
still advances the version and revision before publishing its catalog entry.

This allows authenticated startup to ensure its existing control collections
without invalidating current vector files and Tantivy indexes. Ordinary writes
and real collection creation invalidate only the derivatives of the
collections they name. Dropping a collection that does not exist commits
nothing.

## Document limits

A stored document may nest arrays and objects at most **100** levels deep,
the document object itself counting as level 1 (`MAX_DOCUMENT_DEPTH`). Every
write path refuses a deeper document with a validation error before anything
is committed: create, update (the merged result counts), replace, atomic
batch, bulk insert, snapshot import, edges, CGQL mutations and Lua. The HTTP
routes return 400.

The limit exists because stored rows are read back with a JSON parser that
stops at 128 nested containers. It leaves room for the envelopes around a
document in a snapshot or an API response. A row that cannot be parsed makes
the store fail closed, and the error names the row. Such a row, written by an
earlier version, is removed offline with the CLI's `store` commands; see
[Recovery](../operations/recovery.md#unreadable-document-row).

Numbers keep their exact value. Every JSON entry point (HTTP bodies, stored
rows, snapshot import, `references repair`, the ArangoDB dump importer) parses
a number with correct rounding, so a double written in its shortest form reads
back with the same digits.

## Configuration

- `COGNIGRAPH_NATIVE_PATH=/path/to/data.redb` — the server opens the native
  backend persistently at this path (file is created if absent).
- Unset → pure in-memory backend, exactly as before.

## Import / export

`NativeBackend` exposes JSON import/export independent of the storage engine:

```json
{
  "collections": {
    "documents": { "type": "document", "documents": { "a": { "...": "..." } } },
    "relationships": { "type": "edge", "documents": { "e1": { "...": "..." } } }
  }
}
```

- `export_chunks()` produces the snapshot above as pieces of JSON text
  (`GraphBackend::export_snapshot_chunks`, which `GET /api/admin/export`
  streams). With a redb file (resident, sidecar or paged) it reads one redb
  read transaction: a consistent view of the moment the export starts, taken
  without the state lock, so writers do not wait. Each document gets its vector
  back on the way, so memory is one chunk (about 64 KiB) plus one document.
  Each collection's `type` and `indexes` come before its `documents`. The read
  transaction keeps the pages it sees until the export ends, so a long export
  during heavy writing lets the file grow until then. Without a file
  (in-memory), the snapshot is built under the state lock and written out one
  document at a time.
- `export_json()` produces the same snapshot as one value (from the read
  transaction when there is a file).
- `import_json(value)` creates the collections and inserts the documents
  (write-through when persistent), overwriting existing keys.
- New index names must be nonempty, free of `/` and NUL, and different
  from `.` and `..`. The same rules apply to names generated from fields.
  The following migration steps apply only to active legacy indexes with
  invalid names. Startup warns about each such index.
  To migrate a snapshot, rename the definition in the exported JSON before
  import. To migrate a live store, first declare a replacement with an
  explicit valid name and the same type, ordered fields, uniqueness and
  sparsity. List and verify both definitions before dropping the legacy
  index by its exact name. Use the [CLI](../operations/cli.md) for dot
  names. If both definitions cannot coexist, pause writes before dropping
  the old index and keep them paused through replacement and verification.
- An index definition over the `_vector` read marker, which only a store
  written before v2.9.45 can hold, is not exported, and an import skips it
  with a warning. This inactive definition can be dropped without replacement,
  even if its name also breaks the naming rules. Other definitions are exported
  as declared.

JSON remains the portable migration path. Export omits physical database and
revision identity; import writes into the destination's own identity and
advances its revision.

### Schema upgrade and rollback

A schema-4 binary (v2.19.0 and later) that opens a store of schema 1, 2 or 3
moves it: it copies the store into a new file beside it, `<store>.upgrade`,
splits each document and its vector on the way, sets the schema marker to 4, makes the new file durable
and renames it over the old one.

- **Whole or not at all.** Until the rename the old file is not changed, and a
  binary that wrote it still opens it. A move that stops (an error, a kill, a
  power failure) begins again on the next open, and what is left of the last is
  removed. The old file stays locked meanwhile, so that no other
  process can write to it.
- **What is kept.** Documents, vectors, indexes, the numeric generation and the
  permissions of the file. From schema 3 also `database_id` and every revision,
  so existing derivatives (`.vectors` sidecars and `.tantivy` indexes) are used
  as before. A store of schema 1 or 2 gets a new identity, and its derivatives
  are built once more. A row that cannot be parsed is named in the log and copied as
  it is, for a [repair](../operations/recovery.md#unreadable-document-row).
- **What it takes.** Room for the new file beside the old one, and
  the time to read and write every document once. The
  [upgrade guide](../operations/recovery.md#upgrading-to-2190-the-store-is-rewritten) says how to
  choose the moment, and what the server answers meanwhile.

**Older binaries reject the upgraded file** as a schema newer than they support,
and the old file is not kept. Downgrade uses a pre-upgrade backup or imports a
JSON export into a separate
database using the older binary. A schema-4 store with missing or malformed
identity records refuses to open instead of silently generating another identity.

## Migration path beyond v1

Planned evolution, in order, each behind the same `GraphBackend` contract:

0. **Upsert triple index (2026-07-03):** (from, to, relation_type) → edge
   key per edge collection; per-collection invalidation, self-maintained by
   upsert_edge so ingest loops keep it warm (see the
   [native backend benchmarks](../research/benchmarks/native-backend.md)). O(1)
   upsert lookup, ~345x on 10k edges.
1. ~~Persistent adjacency index~~ **Delivered as a cached in-memory
   adjacency index** (built once for each edge collection, then kept current by its
   writes; traversal,
   `get_edges` and `_from`/`_to` equality filters are O(degree)). redb `edges_from/to` tables were
   never built: redb-primary (paged) reads build the same adjacency index
   from a redb scan of the edge collection.
2. **redb-primary reads — delivered** (`COGNIGRAPH_STORAGE_MODE=paged`):
   RAM holds key sets + a bytes-bounded LRU cache (constant-time hits,
   overwrites and removals; a document larger than the budget is not
   cached); documents page in from
   redb via the ordered composite-key range scans. Requires sidecar
   vectors. The migration path is complete.
3. **Vector storage** as fixed-width int8 arrays in a dedicated sidecar
   (the in-memory quantized index from the Phase 10 work is exactly this
   shape), memory-mapped for zero-copy scanning — this is also where the
   4× memory saving and mmap land together. Each slot stores its scale
   (largest component / 127) and Euclidean norm as 32-bit floats, so an
   embedding whose scale or norm overflows or underflows a 32-bit float,
   or that has a non-finite component, is left out of the sidecar and of
   the embedded quantized index alike; the document itself stays in redb.
   Query vectors outside the same range are refused. A collection may hold
   embeddings of several lengths (a model change, for instance): the file
   holds the most common length, and the rows of other lengths are
   quantized the same way and held in memory until the next rebuild.
   Queries search only vectors of the requested length. A nonempty index
   refuses an unknown length and lists the dimensions it holds. An empty
   index accepts any valid query vector and returns no hits.

   In both resident and paged sidecar modes, the base file still contributes
   its dimensions after its rows are replaced or deleted, until the next
   rebuild. For example, after replacing the only 2D vector with a 3D
   vector, a 2D query can succeed with no hits. Even after deleting the 3D
   vector, the empty collection can still report dimension 2. Once rebuilt
   with no vectors, the sidecar behaves like an empty index. Empty
   embeddings are never searchable.

   The file is stamped with its collection's revision and carries each
   slot's key and model name and the rows of other lengths, so a store
   reopened on the same data maps the file without reading the collection,
   and writes to other collections leave it current. Every commit,
   documents and edges alike, feeds the rows it wrote to the delta of the
   cached sidecar of their collection. A build reads the collection one row
   at a time and keeps only quantized vectors, never the parsed collection.
4. **Full-text (tantivy)** — delivered: indexes built in memory, with a
   copy saved in the background beside the redb file, stamped with its
   collection's revision and opened on reopen (warm start).

Derivative filenames use SHA-256 identities under the database directory;
collection names are opaque data and never become path components. Text-index
identity encodes the collection and ordered field list as a JSON tuple. A warm
open requires matching identity, exact Tantivy schema, and the collection's
committed revision. The schema names the rule by which words were read, so an
index saved by a version with another rule is rebuilt by the first search.
Vector sidecars use the same safe filename helper. Previously named derivatives
are left untouched and rebuilt under the new names on demand; this can temporarily
increase disk usage and make the first search slower. The redb truth is unchanged.
Native text search rejects duplicate field names and the reserved `_key` and
`_key_rank` fields with a validation error; the HTTP text and hybrid endpoints
return 400. `_key_rank` holds each document's position in key order at build;
the index ranks equal scores by it, so a tie that falls on the limit is cut
the same way whichever segments the writer put the documents in.

Derivatives exist only for collections that exist. A vector or text search of
an unknown collection is refused with "collection not found" in every storage
mode and builds nothing. Dropping a collection removes its vector file, its
text index directories and its in-memory indexes. Opening a store removes the
derivatives beside it that belong to no collection of that database (left by
an earlier version, a crash, or a build that raced a drop). Each distinct
field list searched makes one text index; a store keeps at most 32, in memory
and on disk, and evicts the least recently used one with its directory.

A text index is built by the first search that finds it stale. Searches that
find it stale together wait for one of them: opening the saved index and
building it both happen inside a gate keyed by the index identity, and each
search checks the cache again once it is inside. The build is in memory in
every storage mode; the search answers from it without writing to disk. In paged mode that second
check uses the collection's revision read again inside the gate, so a search
that started before a write uses the index another search built after it, and
a build is stamped with the revision of the store snapshot it scanned: a saved
index never names an older revision than the data it holds. One write therefore costs one
build per index of a collection it changed that is searched afterwards; the
indexes of other collections stay current. Indexes of different collections or
field sets build side by side.

A paged search reads the documents of its hits from one store snapshot, and
only from a snapshot at the revision its index is stamped with, so every hit
is the version its score was computed from. When a write has committed since
the index was built, the search starts again from the index of the newer
revision; after three such attempts it builds the index from one snapshot and
reads the hits from that same snapshot, inside the gate. A hit therefore
never carries text written after it was scored, and the next search sees the
write.

In a persistent store a background thread then saves a copy of the new index
for warm starts: it writes the whole index into `<directory>.tantivy.tmp`
beside the store, stamps it last, and, inside the index's gate, renames it
over the index directory only if the cache still holds that same index. A
copy overtaken by a later build of the same index, by an eviction or by a
dropped collection is discarded, as is one that fails to save; a failed save
is logged and never fails a search. A later save for the same index replaces
one still waiting. Dropping the backend waits for the saves in progress;
`NativeBackend::flush_text_index_saves` waits for them without dropping it.
Opening a store removes any `.tantivy.tmp` copy a crash left behind. An index
is never written again once built and its reader does not follow the
directory, so a search that holds an index opened from the previous copy keeps
reading it while the next copy replaces the directory.
`NativeBackend::text_index_build_count` counts builds; a warm open is not one.

### Derived index stamps and builds

Every write stamps the collections it names, when it publishes (after its
commit, under the exclusive state lock), with a fresh value of a process-wide
counter. The
quantized vector index of embedded mode and in-memory
text indexes are current while their stamp equals their collection's stamp;
persistent text indexes use the collection's published revision instead. A
write to one collection therefore leaves every other collection's indexes in
place.

A stale index is rebuilt by the first read that needs it. Reads of the same
collection that miss together wait for that build and use its result. The build
holds the shared state lock only while it copies what the index needs (the
embeddings, the indexed text fields); the index itself is
assembled without it, so writes commit during the build. The read then takes
the lock again and uses the index only if its collection's stamp has not moved;
after three builds overtaken by writes to the same collection it builds and
searches under one hold of the lock, so it always finishes. Lock order is
build gate, then state lock.

The adjacency index of an edge collection is built by the first read that needs
it and then follows the writes. Each commit leaves the edges it wrote beside the
index when it publishes, and the next read puts them in, so a read after a write
costs what was written and not the size of the collection. When more edges are
waiting than 1,000 and an eighth of the collection, the index is given up and the
next read builds it again, which costs less then. A resident collection is read
for a build under the shared state lock; a paged one is read from a snapshot of
the store without the lock, and the commits that overtake the build are put in
when it is done. The index is in parts that its copies share, so a paged
traversal keeps the index it started with at no cost while writes change a few
parts of the current one.

`get_edges` reads the adjacency index of its edge collection: it takes the
edge keys listed for the vertex on the asked side (both sides for `any`, a
self-loop once) and reads those edges in key order. Its cost follows the vertex's
degree, not the collection's size. In paged mode the edges are read like any other
document, through the document cache, so an `embedding` field on an edge is
left out as it is from `get_document`. `get_edges_page` walks the same keys
from its cursor in key order and reads only the page's edges plus one, to learn
whether more remain.

A read that an index answers shows one state of the store: the index and the
rows are of one moment, so a batch that moves a row is seen whole or not at all.
This holds for `get_edges` and its page, for a filter on `_key`, `_from`, `_to`
or an indexed field, and for the filter of a vector search. A resident read
keeps the state lock from the lookup to its last row. A paged one takes a
snapshot of the store under the lock that covers the lookup, and reads the rows
from it without the lock.

A traversal expands each vertex from the same index: it takes the keys
listed for the vertex on the asked side (both sides for `any`) and follows
each once, a self-loop listed on both sides too. One-way walks skip the
opposite list entirely. Endpoints and confidence come from the index, so an
edge that is rejected, or that only leads to a dead end below the minimum depth,
is never read. A traversal of several edge collections takes the index of each
and walks them together, telling an edge by its collection and key.
When each vertex is to be returned once, a vertex is expanded at most once and
the walk keeps one path to it: the first one found, replaced by another of the
same length whose confidences multiply to more. That is settled from the index,
so only the edges of kept paths are read as evidence.

A traversal with a target is a search on the same index, in two parts. The first
reads edges around both ends, each list of edges once, until the paths asked for are
among them for certain. For the fewest edges it reads whole levels, always at the end
with fewer edges to look at. For the best score it first makes sure that there is a
path at all. Then it reads on where the least of a score is lost, until what it has
not read cannot hold a better path than those it has found. The second part chooses
the best paths from the edges that were read, in the order of an ordinary walk where
paths are equal. Every path after the first leaves the ones before it at some vertex, so
for each vertex of a path the best way on over another edge is looked for, and the
best of all those is the next path. Edges and vertices are read as documents for the
paths that were found and for nothing else.

A search counts the edges it is about to look at and the lists of edges it looks up,
one for each vertex, collection and direction. An edge that it follows again, while it
chooses, counts as a sixteenth of one. It stops at 250,000: in resident mode a write
waits until it is done.

A traversal shows one state of the store: its indexes, its edges and its
vertices are of one moment, so a batch is seen whole or not at all, also when it
changes several collections. The two storage modes get there differently:

- A resident traversal walks under one hold of the state lock, once all its
  indexes are current under it. After three builds given up because of writes it
  builds the missing ones under the lock.
- A paged traversal holds no lock during the walk. It opens a snapshot of the
  store as published together with the indexes, under one hold of the lock, and reads every edge and vertex from it. The document cache holds published
  rows, so it serves and keeps a row of the walk only while nothing newer of that
  row's collection has been published; after that the rest of the collection's
  rows come from the snapshot and leave the cache as it is.

A filtered listing with an equality on `_key`, or on the one field of a
unique constraint, reads only the documents named by the key or by the
constraint's entries (`unique` in `NativeState`, mirrored from
`index_entries`), then applies every predicate to them, so the result is
the scan's. A number has several stored spellings that CGQL calls equal
(`7`, `7.0`; `0`, `0.0`, `-0.0`), so the lookup tries each of them; above
2^53 an integer has only its own. `null`, arrays and objects are scanned,
since their equal values cannot be listed. `equality_index` answers which index
a lookup uses, for EXPLAIN, and `index_answers_equality` whether an index
serves reads, for the index listing. Compound unique constraints are
enforced only, never read.

The filter of a vector search (`VectorSearchOpts::filter`) takes the same
predicates and holds before the candidates are cut to the best few. With
documents in memory, each scanned vector looks its document up. In paged mode
judging a document reads its row, so the nearest are judged first, up to a
quarter of the documents there are to judge. How far a search looks follows
from how many passed in the last search with the filter, and then from how many
passed so far. If the nearest do not yield enough, or show early that they will
not, the documents that pass are collected, from an index as above or from one
walk of the collection, and only their vectors are scanned. Both ways give the
same candidates.

What a walk found is kept in memory with the collection's vector file, as the
numbers of the file's rows, and the next search with the same filter scans
those, whatever its query vector, limit and model. A write does not undo this:
a search has only the rows to judge that were written since the last search with
the filter. When these are more than it takes to judge the nearest, it does that
instead, until together that would have cost as much.

A walk is made in three cases. The first search whose filter few documents
pass makes one, and searches that need the same walk at the same time wait for
it. A filter that more documents pass is answered from the nearest ones; once
the documents judged for it, and the scans of all vectors that found them, have
taken about as long as a walk, the next search makes it. A judged document
counts as two of a walk, and a scan by the number of vectors and their
length: with 100,000 vectors of 768 numbers as about 1,000 judged documents.
The third is a filter that was walked
for and is no longer known: after the process starts, after the vector file is
built again (when more rows were written since than a tenth of its vectors,
and more than 64), or when it gave way to others. The filters of a file share
16 bytes for each of its rows, and at least 1 MiB; the one unused for longest
goes first. A filter longer than 4 KiB of JSON is not kept.

An index spares the walk for every value, which matters for a filter whose
value changes from search to search. `GET /metrics` counts the walks and the
searches that needed none (`cognigraph_vector_filter_walks_total` and
`cognigraph_vector_filter_reuses_total`): walks that keep growing call for an
index.

A declaration whose collection does not exist, which a store written before
v2.9.82 can hold, answers no read and reports that it serves none; opening
the store leaves it as it is, and declaring the same index again creates the
collection, as a first declaration does.

A non-unique index answers a filtered listing when every one of its fields
has such an equality; the candidates are the union over every combination
of equal values, in key order, and every predicate is applied to them. Its
entries (value key to the set of document keys, `lookups` in
`NativeState`) are not stored: only the definition persists. They are
built from the documents under the write lock the first time a filter can
use the index, and from then on every write path that keeps unique entries
keeps them too, edge creation and edge upserts included. Dropping the index
or the collection forgets them; a reopened store builds them again on first
use. Among the indexes that can answer, a non-unique one with more fields
is preferred; `_key` and a single-field unique constraint come first. The
combinations multiply with every numeric field (eight zero-valued fields
have 6,561), so they are counted before any is listed, and an index whose
lookup would read more than 256 value keys (`MAX_LOOKUP_KEYS` in
`lookup_keys.rs`) does not answer and is not built for that filter: a
narrower index answers, or the listing scans.

Value keys say which values are equal, not which is greater, so ranges and
sorts read other entries of the same index: its values in the order of `SORT`,
then the document key (`ordered.rs`, `ordered` in `NativeState`). Unique
indexes on one field have them as well. They are kept in the same way: in
memory only, so the store format and older stores are not affected, built
under the write lock by the first read that can use them, and changed with
the other entries in every write. A collection's keys are in order already
and serve `_key` without any of this. Documents without the field stand under
`null`, except in a sparse index. The bounds of a range are places between two
entries, and only values of the constant's own kind lie between them, as a
filter compares them. A sorted read (`list_documents_sorted`) follows the
entries and reads documents one at a time until it has as many as it was asked
for; from the end for `DESC`, though documents with equal values are taken in
key order there too. Such a read costs more per document than a scan does, so
it is not begun, or is given up part of the way, when it is plain that a scan
costs less (`give_up` in `ordered_read.rs`).

A join on bounds asks for the documents within any of several ranges of a
field (`PredicateOp::Within`, `ValueRanges` in `cognigraph-core`). The ranges
are sorted and those that overlap or touch are joined, so the spans of an
index never share an entry and are read one after the other. Each range counts
as one document read when a scan is weighed against the index.

`MIN`, `MAX` and `COUNT` over all the documents of a filter (`summarize`,
`summary.rs`) need no document when an index has exactly those: the count is
the size of the collection, of the entries for `==`, of a span of the ordered
ones or of a vertex's edge list, and the least and greatest value are the first
and last ordered entries that are not `null`. All results of one query are taken
under one read lock, so they belong together. Nothing tests a document
afterwards, so an index that answers only a part of the filter is not used, and
the caller reads the documents as before.

Construction ingest declares one, `space_evidence_chunk` on `space_id` and
`evidence_chunk_id`, on `mentions`, `facts` and `fact_semantics`, and selects
the rows of the chunks it replaces through it.

Index entries, unique or not, are derived from each row in its stored form:
with its `embedding` and without the read-only `_vector` marker, which is
the document every write path holds. A resident tree keeps the vector beside
the row, so building entries over existing rows (a new declaration, a
snapshot that declares one, the first lookup) for an index with a field on
`embedding` reads each row through the same stored-document path the writes
use, in every mode. For any other index the row without its vector gives the
same entries. `_vector` is
a read marker and no field of a document, so a declaration over it is refused. A
definition over `_vector` that an earlier version recorded holds no entries,
answers no lookup and enforces nothing: filters on the marker scan, and
opening the store logs a warning naming it so it can be dropped. An export
leaves it out and an import skips it with a warning (an export taken before
v2.9.96 still carries it), so a backup of such a store restores without it.
Opening a store rebuilds, from the stored rows, the entries of any unique
constraint over `embedding`: one pass over the collection per such
constraint on every open (the startup cost noted under the storage model
above). Rows that already share a value under such a constraint (possible
in a resident store written before v2.9.45) are logged as a warning naming
the collection, the index and the keys. Their value stays
reserved until the last of them leaves: the resident state records every
holder of such a value (`shared` in `NativeState`), a holder that changes
or leaves, directly or inside a batch, hands the entry to one that remains,
a holder may rewrite its own value, and no other row can take it. Because
these entries are rebuilt at every open, the stored entry of a shared value
may name any of its holders, or none once the recorded one has left.

## Offline scale measurements

Build with `cargo build --locked --release -p cognigraph-native --example native_scale`.
On macOS or Linux with GNU time, run
`sh crates/cognigraph-native/examples/native_scale.sh target/release/examples/native_scale /tmp 100000`.
Replace `target` if you set `CARGO_TARGET_DIR`. The second argument is a
writable scratch directory. The third accepts 100000 or 1000000. A fourth
argument caps the resident dimension at 0, 384, 768 or 1536 (default).
Choose a cap that fits available memory. For one million rows the packed
1,536-dimensional resident vectors alone require over 12 GB. Use a
dedicated machine with substantial additional memory for that case.

The harness seeds a disposable store per case. A separate process reports
open time and the first operation, then warm latency percentiles and
throughput. The OS page cache is left intact. The first traversal builds
the index for all five depths. System time output includes peak RSS and
page faults. Search checks recall at ten for five deterministic queries
against exhaustive cosine order on equal-norm sign vectors. The graph
has four outgoing edges per vertex, two above the confidence cutoff.
Point reads cycle through 64 keys on a paged store. The first read of key
zero is reported separately. The harness primes every other sampled key
before timing the warm reads. A warm document cache says nothing about
the OS page cache or the cost of the first disk access.
