# v2.7.66 — CGQL depth is enforced on the tree and on values

- Date: 2026-12-04
- Status: v2.7.66
- Kind: Security fix

## Changes

[CG-231](../issues/CG-231.md) is resolved under the
[CGQL depth enforcement decision](../decisions/decision_cgql_depth_enforcement.md).

The text scan of v2.7.45 was the only bound on expression depth, and three
shapes got past it: a chain of field accesses, a clause keyword used as an
identifier, and a value wrapped again in every `LET`. A query of 10 to 84 KB
overflowed a worker stack and ended the server process.

- The tree builder enforces depth 256 itself, before it makes a node. Field
  accesses now count, one level each.
- The scan reads a word as a clause keyword only where an operand cannot
  stand. `1 + for + 1` and a variable named `insert` no longer end a chain.
- A query reads no value nested deeper than 256 arrays and objects. The
  check runs before a variable, a bind variable or a `DOCUMENT()` result is
  copied, and answers 400 with "value nesting exceeds the limit of 256".

**Behaviour change:** a chain of more than 256 field accesses, and a query
that reads a value nested deeper than 256, are refused. Stored documents
nest at most 100 levels, so only a query that builds such a value itself is
affected. `docs/reference/cgql.md` states the limits.

[CG-278](../issues/CG-278.md) records what is left: inside a subquery the
scan still adds up the operators of every clause and refuses some harmless
queries.

## Verification

`cargo fmt --all -- --check`, both Clippy gates with `-D warnings`,
`cargo test --workspace` (940 passed, 2 ignored) and
`cargo test --workspace --features enterprise` (1,172 passed, 2 ignored)
pass. `cargo test -p cognigraph-query --release --test query_limits --test
query_depth_bypass` passes, including the release-only tests that run the
worst accepted shapes on a 1 MiB thread. Before the fix seven of the eight
debug-build tests failed, five of them by overflowing the stack; the eighth
pins behaviour that must stay (a real clause boundary still ends a chain).

Live, on a 2.7.66 Community release build over HTTP: a 100,000-access field
chain, a 20,000-term chain of keyword operands, a 25,000-term chain of a
variable named `insert`, 2,000 `LET`s of 30 arrays each and a 15,000-level
conditional of keywords each returned 400 on `/api/query` and
`/api/search/query`. The first two were also sent through Lua
`graph.query()` and came back as errors. Queries at the limits returned
their results and the health route answered throughout.

Not run: the UI, Native storage modes, Helm, Docker and the advisory scan,
none of which this change touches. Debug builds use several times more
stack per level and are not covered by the stack figures.
