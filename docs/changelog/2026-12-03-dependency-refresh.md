# v2.7.59 — Dependency refresh with redb 5, and preparation on Unicode 18 tables

- Date: 2026-12-03
- Status: v2.7.59
- Kind: Dependencies

## Changes

**Dependencies ([CG-199](../issues/CG-199.md)).** The freshness gate refused
develop at v2.7.58. The refresh takes:

- Cargo: `redb` 4.5.0 → 5.0.1 (breaking; Native storage and the persistent
  embedding cache), `anyhow` 1.0.105, `lru` 0.19.2, `mlua` 0.12.3, `pest`
  and `pest_derive` 2.9.7, `regex` 1.13.2, `regex-syntax` 0.8.12,
  `serde-saphyr` 2.2.0, `sha2` 0.11.3, `uuid` 1.29.3, `unicode-normalization`
  0.1.26, and a fresh compatible resolution of the transitive crates (among
  them `rustls` 0.23.48, `hyper` 1.13.0 and `zstd-sys` 2.2.0 with zstd 1.6.0).
- UI and TypeScript client: Biome 2.6.10 (and both schema references),
  `@codemirror/lint` 6.9.8, `@codemirror/view` 6.44.2, Playwright 1.65.2,
  `@types/bun` 1.4.5, `@types/node` 26.6.11, `@types/react` 19.3.3, Ant
  Design 6.7.2 and React Router 8.5.3.

redb 5 reads existing stores unchanged; the code follows two API changes
(`ReadableTable::get` and an untyped `range()`).

**Preparation on Unicode 18 tables ([CG-194](../issues/CG-194.md)).** Rust
1.100 ships Unicode 18.0.0, so develop no longer compiled on stable. The M23
preparer keeps its version, semantics and every digest. It now runs on Unicode
18.0.0 tables and rejects the 34 combining marks whose combining class
changed: content containing one fails with `UnsupportedUnicodeCharacter`, and
ids or titles containing one fail as invalid metadata. Every accepted input
prepares byte-identically to Unicode 17.0.0. The `unicode-normalization` pin
and its dependency exception are removed.

**Console editors ([CG-201](../issues/CG-201.md)).** `@codemirror/view`
6.44.0–6.44.2 adds a trailing line break to the first edit after the console
loads when a selection running to the end of the document is replaced by
typing or pasting. A narrow transaction filter in both editors removes it;
the existing browser regression guards it.

The [2026-12-03 decision](../decisions/decision_dependency_refresh_2026_12_03.md)
records both. [CG-200](../issues/CG-200.md) tracks the new `chrono`
maintenance advisory (RUSTSEC-2026-0543), a warning that does not fail the
advisory gate.

## Validation

CG-199 and CG-194 record the executed checks: the dependency and advisory
suites, Clippy and tests in both editions on Rust 1.100.1 (890 Community,
1,121 Enterprise), the same suites on Rust 1.99.1 before the Unicode change,
the old-to-new store harness in three modes for both editions, the UI and
client suites, the browser regressions with the CG-201 workaround, and the
exhaustive Unicode comparison. The Docker suite passed locally for both
editions with the sandbox proxy CA added to the build stages of a temporary
Dockerfile copy; remote CI builds the committed Dockerfile.
