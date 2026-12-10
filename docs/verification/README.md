# Verification harnesses

The harnesses run against real local binaries and disposable Native stores.
The native runtime, subquery contract and ArangoDB dump import harnesses need
nothing outside this repository. The measurement harnesses below call
embedding or completion providers, and the embedding recall benchmark reads
its frozen inputs from the private evidence package by default (`--inputs`
overrides), so the published run cannot be replayed from this checkout alone.

- [Native runtime harness](harnesses/native-runtime-http.ts) is called by
  [Native readiness](../../scripts/check-native-readiness.ts) and the CI runner
  (`task native`). It runs with Bun:
  `bun docs/verification/harnesses/native-runtime-http.ts --binary PATH --edition community --output NEW.json`.
- [Subquery contract harness](harnesses/subquery-contract-http.ts) executes the
  public CGQL corpus through the HTTP and Lua surfaces in resident and paged
  stores: `bun docs/verification/harnesses/subquery-contract-http.ts --output NEW.json`.
- [ArangoDB dump import harness](harnesses/arangodump-import-http.ts) reads
  imported stores back through a real server in every persistent storage mode.
- [Embedding recall benchmark](harnesses/embedding-recall-benchmark.ts) and
  [side-view gap measurement](harnesses/sideview-gap-measurement.ts) reproduce
  the published measurements; they call embedding or completion providers and
  are run by hand. Both have a provider-free check:
  `bun docs/verification/harnesses/embedding-recall-benchmark.ts preflight --bin DIR`
  runs the benchmark path against a local fake embedder, and
  `bun docs/verification/harnesses/sideview-gap-measurement.ts --bin DIR --preflight --out OUT`
  checks the side-view measurement path without a model.
- [Sidecar embedding validation](harnesses/sidecar-embedding-validation.ts)
  runs side views and Semantic Neurons end to end with embeddings from a local
  OpenAI-compatible sidecar (see [embedding sidecar](../operations/embedding-sidecar.md))
  and completions from a separately configured provider. A recording proxy in
  front of the sidecar fails the run if any embedding request carries
  credentials. `--completion-env PREFIX` sends completions to another
  OpenAI-compatible endpoint, read from `PREFIX_URL` and `PREFIX_KEY`. It is
  run by hand:
  `bun docs/verification/harnesses/sidecar-embedding-validation.ts --bin DIR --env-dir CODE_DIR --sidecar-url http://127.0.0.1:8081/v1 --model MODEL --out OUT`.
- [Runtime build comparison harness](harnesses/runtime-build-comparison.ts)
  drives the same work at two or more container images and reports the server's
  own CPU and memory; it is run by hand, not by CI
  ([2026-12-04 result](../research/benchmarks/runtime-build-comparison-2026-12-04.md)):
  `bun docs/verification/harnesses/runtime-build-comparison.ts --rounds 5 --output target/runtime-comparison.json IMAGE [IMAGE ...]`.

Write captures from a run to an ignored scratch path, not into the repository.
