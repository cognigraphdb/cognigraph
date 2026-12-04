# v2.7.67 — Subquery clauses are counted one by one

- Date: 2026-12-04
- Status: v2.7.67
- Kind: Fix

## Changes

[CG-278](../issues/CG-278.md) is resolved under the amendment to the
[CGQL depth enforcement decision](../decisions/decision_cgql_depth_enforcement.md#amendment-2026-12-04-cg-278).

The query-text scan ended an operator chain at a clause keyword only at the
top level of a query. Inside a subquery the operators of all its clauses
were added together, so a subquery of 254 `FILTER d.n == 1` clauses was
refused with "expression depth exceeds the limit of 256" although nothing
in it was deep, and the error's advice did not apply.

A clause keyword now ends the chains of its own bracket level wherever it
stands as a keyword. A subquery is still one operand of the expression
around it, and one clause of a subquery is bounded exactly as before.

**Behaviour change:** subqueries with many clauses that were refused now
run. Nothing that ran before is refused.

## Verification

`cargo fmt --all -- --check`, both Clippy gates with `-D warnings`,
`cargo test --workspace` (946 passed, 2 ignored) and
`cargo test --workspace --features enterprise` (1,178 passed, 2 ignored)
pass. `cargo test -p cognigraph-query --release --test query_limits --test
query_depth_bypass --test query_subquery_limits` passes. Of the six new
tests, the two that run many-clause subqueries failed before the change
with the depth refusal; the other four passed before and after and pin what
must not move (one clause at 254 operators runs and at 255 is refused,
10,000-term chains inside a subquery are refused on a 256 KiB thread, a
chain through 300 subqueries is refused, a keyword between operands outside
a subquery is a parse error).

Live, on a 2.7.67 Community release build over HTTP, on `/api/query` and
`/api/search/query`: subqueries of 254 and 3,000 filters, 2,000 `LET`s, 40
clauses of 200 operators each and a lifted subquery of 1,000 filters
returned their results. A 255-operator clause, a 20,000-term chain of
keyword operands, a 15,000-level conditional of keywords, a chain through
300 subqueries and a keyword between operands in an array each returned
400. One accepted and one refused shape were also sent through Lua
`graph.query()`. The health route answered throughout.

Not run: the UI, Native storage modes, Helm, Docker and the advisory scan,
none of which this change touches.
