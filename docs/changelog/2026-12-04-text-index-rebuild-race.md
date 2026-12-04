# v2.7.68 — Text searches after a write share one index build

- Date: 2026-12-04
- Status: v2.7.68
- Kind: Fix

## Changes

[CG-99](../issues/CG-99.md) is resolved under the
[text index rebuilds decision](../decisions/decision_text_index_rebuilds.md).

The Native text index is rebuilt by the first search after a write. On a
persistent store every search that arrived before the rebuild finished ran
its own rebuild in the same directory, and they deleted each other's files.
Such searches failed with `text index: Failed to acquire Lockfile: LockBusy`
or a missing file, and a hybrid search reported the failure as
`"bm25": "skipped: …"` in a 200 response ranked on vectors alone.

- Searches that miss a text index together now wait for one build and share
  its result, in in-memory, resident and paged mode. Indexes of different
  collections or field sets still build side by side.
- A built index no longer reloads from its directory, so a search that holds
  the previous revision's index is not answered from the next revision's
  files while they replace it.
- `NativeBackend::text_index_build_count` reports the number of builds.

**Behaviour change:** `POST /api/search/hybrid` fails when its text leg
fails, as it already did for the vector leg: 404 when the documents
collection does not exist, 403 for a system collection, 500 for a storage
or index failure. The `bm25` response field is removed. These requests used
to answer 200 with vector-only results, which were also stored in the result
cache. An empty documents collection is not an error, and the opt-in
side-view leg still reports `side_views: "skipped: …"`.

Two tickets were opened: [CG-279](../issues/CG-279.md) and
[CG-280](../issues/CG-280.md).

## Verification

`cargo fmt --all -- --check`, both Clippy gates with `-D warnings`,
`cargo test --workspace` (964 passed, 2 ignored) and
`cargo test --workspace --features enterprise` (1,196 passed, 2 ignored)
pass. Before the change the new concurrency tests failed in their first
round with `LockBusy` or a missing file on persistent stores and with more
than one build per write in memory; the test that holds an index across a
rebuild of its directory failed because the held index had lost its
documents; three of the five hybrid tests failed with a 200 response. Two
hybrid tests (an empty collection, the side-view note), the warm-start tests
and the reopened-store test passed before and after and pin what must not
move.

Live, on a 2.7.68 Community release build over HTTP with a loopback
embedding stub, in in-memory, resident (embedded and sidecar vectors) and
paged mode: a cold burst and a burst after each of ten writes on
`/api/search/text`, then a burst after each of ten writes on
`/api/search/hybrid` with the result cache off, 40 requests from 8 workers
per burst. All 3,360 requests answered 200, each burst returned one result
set (hybrid results compared with equal scores ordered by id, see CG-280),
and no response carried a text-leg note. Hybrid answered 404 for a missing
documents collection and 403 for `_users`.

Not run: the embedding recall benchmark harness, whose warm-up search for
this race was removed; it needs an embedding provider.
