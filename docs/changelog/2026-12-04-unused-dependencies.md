# v2.7.63 — Drop unused dependencies

- Date: 2026-12-04
- Status: v2.7.63
- Kind: Dependencies

## Changes

Cargo 1.100 warns about a dependency that no target of its crate uses. The
push gate for v2.7.62 printed four such warnings; each is removed.

- `cognigraph-core` no longer depends on `uuid`, which none of its code
  uses. The native, auth, artifacts and CLI crates keep their own.
- `cognigraph-embeddings` no longer depends on `cognigraph-core`; none of its
  code refers to it.
- `cognigraph-query` uses `tokio` only in its integration tests, so it moves
  to `[dev-dependencies]` and the library no longer pulls in a runtime.
- The nine crates that repeated `license = "FSL-1.1-Apache-2.0"` inherit it
  with `license.workspace = true`, so the workspace field is used. Package
  metadata is unchanged; the three crates with a `license-file` keep it.

`serde-saphyr` in the server's `[dev-dependencies]` stays, and Community test
builds still warn about it. Its only user is the OpenAPI contract test, which
is Enterprise-only. Cargo cannot scope a dev-dependency to a feature, and the
alternatives (an optional runtime dependency, or allowing the lint for the
whole crate) cost more than the warning.

No behaviour changes. `Cargo.lock` drops the two edges.

## Verification

`cargo check --workspace --all-targets` reports no warnings in either
edition; `cargo test --no-run` reports only the `serde-saphyr` one above, in
Community. Formatting, Clippy with `-D warnings` and the tests pass in both
editions; the docs, issue and script gates pass.
