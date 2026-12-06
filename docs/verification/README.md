# Verification harnesses

The acceptance harnesses run against real local binaries and disposable Native
stores. They need nothing outside this repository.

- [Native runtime harness](harnesses/native-runtime-http.ts) is called by
  [Native readiness](../../scripts/check-native-readiness.ts) and the CI runner
  (`task native`). It runs with Bun:
  `bun docs/verification/harnesses/native-runtime-http.ts --binary PATH --edition community --output NEW.json`.
- [Subquery contract harness](harnesses/subquery-contract-http.ts) executes the
  public CGQL corpus through the HTTP and Lua surfaces in resident and paged
  stores: `bun docs/verification/harnesses/subquery-contract-http.ts --output NEW.json`.
- [ArangoDB dump import harness](harnesses/arangodump-import-http.ts) reads
  imported stores back through a real server in every persistent storage mode.
- [Embedding recall benchmark](harnesses/embedding-recall-benchmark.py) and
  [side-view gap measurement](harnesses/sideview-gap-measurement.ts) reproduce
  the published measurements; they call embedding or completion providers and
  are run by hand. The side-view harness has a provider-free check:
  `bun docs/verification/harnesses/sideview-gap-measurement.ts --bin DIR --preflight --out OUT`.
- [Runtime build comparison harness](harnesses/runtime-build-comparison.py)
  drives the same work at two or more container images and reports the server's
  own CPU and memory; it is run by hand, not by CI
  ([2026-12-04 result](../research/benchmarks/runtime-build-comparison-2026-12-04.md)).

Write captures from a run to an ignored scratch path, not into the repository.
