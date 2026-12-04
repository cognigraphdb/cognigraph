# v2.7.64 — 2026-12-04 code review recorded in the issue registry

- Date: 2026-12-04
- Status: v2.7.64
- Kind: Documentation

## Changes

A full code review of revision `534b39a` (v2.7.63), with performance, CPU
and memory use in scope and the console in `ui/` covered for the first time,
is recorded in the [issue registry](../issues/README.md).

- 74 new tickets, [CG-204](../issues/CG-204.md) to
  [CG-277](../issues/CG-277.md): 2 P1, 40 P2, 32 P3.
- The two P1 findings were reproduced against the current code:
  [CG-204](../issues/CG-204.md) (the Lua instruction limit does not stop
  finalizers or loops wrapped in `coroutine.resume`) and
  [CG-231](../issues/CG-231.md) (a small CGQL query still overflows the
  stack). Every other finding is source-confirmed, as its verification line
  states.
- 23 existing Open tickets carry a dated "Added by the 2026-12-04 review"
  section. [CG-1](../issues/CG-1.md) and [CG-105](../issues/CG-105.md),
  both Resolved, point to their follow-ups.

No code changes. The review fixed nothing.

## Verification

`issue.py check`, `check-docs.py`, `check-decision-index.py` and
`check-public-distribution.py` pass.
