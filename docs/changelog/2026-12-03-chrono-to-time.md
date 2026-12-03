# v2.7.60 — Replace chrono with time

- Date: 2026-12-03
- Status: v2.7.60
- Kind: Dependencies

## Changes

**`chrono` leaves the tree ([CG-200](../issues/CG-200.md)).** RUSTSEC-2026-0543
marks `chrono` unmaintained. Following the owner's decision, `time` 0.3.55
(already compiled in through Tantivy) replaces it in every crate, and
`cargo audit` no longer reports the advisory. The
[chrono decision](../decisions/decision_chrono_to_time.md) records the scope.

- Stored `created_at`/`updated_at`, `NOW()` and `DATE_ADD` keep `chrono`'s
  RFC 3339 layout exactly through `cognigraph_core::timestamp`.
- CGQL date functions accept their documented grammar: RFC 3339, or
  `YYYY-MM-DD` with a four-digit year and two-digit month and day. `chrono`'s
  lenient forms (`2026-2-3`, `2026-12-3`, `+2026-12-03`, a leading space) now
  give null. So does `DATE_ADD` past 9999-12-31. A leap second reads as the
  last nanosecond of second 59.
- The [CGQL reference](../reference/cgql.md) states the year range and the
  `DATE_ADD` upper bound.

## Validation

Golden values recorded with `chrono` 0.4.45 pin every documented CGQL date
input, and the layout and serde tests pin the stored forms. Clippy and tests
pass in both editions on Rust 1.100.1 (894 Community, 1,125 Enterprise).
CG-200 records the full local CI and Docker suite results.
