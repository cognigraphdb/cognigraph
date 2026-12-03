# Dependency refresh, redb 5 and Unicode 18 tables — 2026-12-03

- Date: 2026-12-03
- Status: Amended by the [chrono decision](decision_chrono_to_time.md), which replaces `chrono` in item 4
- Scope: [CG-199](../issues/CG-199.md) and [CG-194](../issues/CG-194.md), with the owner's decisions of 2026-12-03

## Decision

The owner asked for the dependency and advisory refresh into develop and chose
to resolve CG-194 in the same candidate.

1. **redb 4.5 to 5.0.1.** The Native store and the persistent embedding cache
   take the new major release. Its encoding change covers only
   `Option<&str>`, `Option<String>`, `Option<bool>` and `Option<char>`, which
   no CogniGraph table uses, and CogniGraph implements no custom `Value`
   type, so stored data is read unchanged. Stores written by the previous
   release are reopened by the candidate in every persistent mode of both
   editions; CG-199 records the result. The two source changes are API
   follow-ups, not behaviour changes.
2. **The preparation contract stays on Unicode 17.0.0 semantics, on Unicode
   18.0.0 tables.** Rust 1.100 ships Unicode 18.0.0 `char` tables, and the
   compile guard refused the build. An exhaustive comparison of both table
   generations (CG-194) shows that whitespace, control classification and
   single-character normalization are unchanged; only 34 combining marks,
   unassigned in 17.0.0, gain a non-zero combining class. Preparer version 1
   keeps its semantics, identities and digests, rejects those 34 code points,
   and is otherwise byte-identical to Unicode 17.0.0. The guard now requires
   18.0.0 from both table sources.
3. **The `unicode-normalization` pin ends.** All six manifests take 0.1.26,
   and `docs/operations/dependency-exceptions.json` is empty again.
4. **`chrono` stays for now.** RUSTSEC-2026-0543 marks it unmaintained. It is
   a warning, not a vulnerability. [CG-200](../issues/CG-200.md) owns the
   review of keeping or replacing it.
5. **Rejected: a Unicode 18 preparer version 2 now.** It would add a new plan,
   receipt and loader generation so that 34 newly assigned combining marks
   could be prepared. Nothing needs them yet.
6. **Rejected: pinning the toolchain at Rust 1.99.** It would reverse the
   [toolchain decision](decision_toolchain_policy.md) to clear a guard that the
   comparison shows can be satisfied exactly.

## Evidence and outcome

[CG-199](../issues/CG-199.md) owns the dependency, advisory and store-upgrade
evidence; [CG-194](../issues/CG-194.md) owns the Unicode comparison and its
tests. This amends item 4 of the
[2026-11-11 refresh decision](decision_dependency_refresh_2026_11_11.md) and
the Unicode clause of D3 in the
[M23 preparation decision](decision_m23_reproducible_raw_document_prepared_corpus_processing.md).
