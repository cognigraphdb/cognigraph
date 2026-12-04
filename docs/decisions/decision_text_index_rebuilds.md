# Decision: one build per text index, and a failed text leg fails a hybrid search

Status: accepted and implemented 2026-12-04 for [CG-99](../issues/CG-99.md).
Extends [Rebuildable derivatives](decision_rebuildable_derivatives.md) and
[Native derivative identity](decision_native_derivative_identity.md).

## Context

The Native text index is a derivative built by the first search that finds
it stale. A persistent store keeps one directory per index identity
(database, collection, ordered field list). Every search that missed the
cache rebuilt that directory: it deleted it, recreated it and opened a
writer in it. Searches that missed together deleted each other's files and
collided on the index library's writer lock, and failed with `LockBusy` or
a missing segment file. In-memory stores did not fail but built the same
index once per waiting search.

Hybrid search turned any error from its text leg into a 200 response with a
`bm25: "skipped: …"` note and vector-only results, and stored that answer in
the result cache.

## Decision

1. **One build at a time per index identity.** A search that misses the
   cache enters a gate keyed by the index identity, checks the cache again,
   and only then opens the saved index or builds it. Searches that waited
   find the published index and build nothing. One write therefore costs
   one build per index that is searched afterwards, in every storage mode.
2. **The gate covers the warm open as well as the build.** Opening a saved
   index while another thread rebuilds its directory was half of the
   failure.
3. **Gates are per identity, not one lock.** A write invalidates every text
   index ([CG-221](../issues/CG-221.md)); indexes of different collections
   and field sets then rebuild side by side. The registry holds a gate only
   while a thread holds or waits for it, so it does not grow with the number
   of field sets ever searched.
4. **A panic or an error inside the gate releases it.** The gate guards no
   data, so the next search tries the build again.
5. **A built index is frozen.** Its reader no longer follows changes in the
   directory. The index library's default reader polls the directory and
   loads whatever appears there, so a search that still held the previous
   revision's index could be answered from the next revision's files, or
   from none while they were being written. On Linux and macOS a reader
   keeps the files it opened until it is dropped, including after they are
   deleted.
6. **Rejected: build into a fresh directory and rename it into place.** A
   rename cannot replace a non-empty directory atomically, every waiting
   search would still build its own copy, and in-memory stores would keep
   building redundantly.
7. **`NativeBackend::text_index_build_count`** reports the number of builds,
   as `sidecar_rebuild_count` does for vector sidecars. A warm open is not a
   build.
8. **A failed text leg fails the hybrid search**, with the status of the
   error: 404 for a documents collection that does not exist, 403 for a
   system collection, 500 for a storage or index failure. The vector leg
   already behaved this way. The `bm25` response field is removed. Reasons:
   - The note dates from when a backend could lack full-text search. Native
     is the only backend ([Native only](decision_native_only.md)) and always
     has it, so an error here is a real error.
   - A vector-only answer looks complete, and it was cached and later served
     as `cached: true` without the note.
   - A refused read of a system collection was reported inside a 200.
9. **The side-view leg stays best-effort.** It is opt-in and additive, and a
   store with no side views yet is its ordinary state. Its
   `side_views: "skipped: …"` note is unchanged.
10. **An empty documents collection is not a failure.** The text leg finds
    nothing and the other legs answer.

## Consequences

- Searches after a write wait for one build instead of failing. In resident
  mode the build still runs under the state read lock, so writers wait for
  it as before ([CG-221](../issues/CG-221.md)).
- Breaking: a hybrid request that used to answer 200 with a `bm25` note now
  answers with the text leg's error. Callers that want vectors alone use
  `/api/search/vector` or `/api/search/semantic`.
- Not changed here: which writes invalidate an index
  ([CG-221](../issues/CG-221.md)), removal of index directories on drop
  ([CG-120](../issues/CG-120.md)), and the revision a paged search stamps on
  an index it builds late ([CG-279](../issues/CG-279.md)).
