# Replace chrono with time — 2026-12-03

- Date: 2026-12-03
- Status: Active
- Scope: [CG-200](../issues/CG-200.md), owner decision of 2026-12-03
- Amends: item 4 of the [2026-12-03 dependency refresh](decision_dependency_refresh_2026_12_03.md)

## Context

RUSTSEC-2026-0543 marks `chrono` unmaintained, with no patched release; RustSec
recommends `jiff` or `time`. Only CogniGraph crates depended on `chrono`.
`time` 0.3.55 was already compiled in through Tantivy, so it adds no crate to
the tree; `jiff` would. CG-200 records the review and a 26-input differential
run of all three libraries.

## Decision

1. **`time` replaces `chrono` in every crate.** `chrono` leaves `Cargo.lock`
   and `cargo audit` no longer reports RUSTSEC-2026-0543.
2. **Stored and returned timestamps stay byte-identical.**
   `cognigraph_core::timestamp::format_rfc3339` writes the layout `chrono`'s
   `to_rfc3339` produced: a 3-, 6- or 9-digit fraction, a `±HH:MM` offset
   (`+00:00` for UTC) and a signed year outside 0–9999. Native
   `created_at`/`updated_at`, `NOW()` and `DATE_ADD` use it. The core
   `Document`/`Edge` timestamp fields keep `chrono`'s UTC serde form (`Z`
   suffix) through `timestamp::utc_option`.
3. **CGQL date input narrows to its documented grammar.** The functions accept
   RFC 3339 or a bare `YYYY-MM-DD` with a four-digit year and two-digit month
   and day, as the [CGQL reference](../reference/cgql.md) always stated.
   Results recorded with `chrono` 0.4.45 are pinned in tests for every
   documented input, including a fraction longer than nine digits, which both
   libraries truncate. These undocumented behaviours change on purpose:
   - `chrono`'s lenient `%Y-%m-%d` accepted `2026-2-3`, `2026-12-3`,
     `+2026-12-03` and a leading space; these now give null.
   - `DATE_ADD` past 9999-12-31 gives null instead of a `+10000-…` string.
   - A leap second (`23:59:60`) reads as the last nanosecond of second 59;
     `DATE_TIMESTAMP` returns `…799999` instead of the next second's
     millisecond.
4. **Rejected: keeping `chrono` with a dated review.** It is unmaintained, and
   it is the only crate in the tree that needs it.
5. **Rejected: `jiff`.** It adds a dependency. Its Temporal parser accepts
   inputs `chrono` rejected (`+0200`, a missing offset, `HH:MM`, a `,`
   decimal separator, `20261203`), so null results would silently become
   values.
6. **Rejected: a hand-written parser that reproduces `chrono`'s leniency.**
   The [custom-vs-library decision](decision_custom_vs_library.md) keeps date
   grammars on a library, and the lenient forms were never part of the
   contract.

## Consequences

A query that relied on one of the lenient forms now sees null, as it would
for any other input outside the grammar. Stored data, API responses and every
documented CGQL result are unchanged.
