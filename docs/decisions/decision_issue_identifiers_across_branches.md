# Decision: issue identifiers are allocated across branches

Status: accepted and implemented 2026-11-11 for [CG-152](../issues/CG-152.md).

## Context

`scripts/issue.py` allocated the next `CG-N` from the history of the checked
out branch. A ticket created on a branch that was not yet merged was
invisible everywhere else, so a second branch got the same identifier for an
unrelated finding. Merging the two would have forced a renumbering, which the
registry forbids. It happened once: CG-103 lived on a paused ticket branch
while `develop` was about to allocate CG-103 again, and was avoided by hand.

## Decision

1. **Allocation looks at every branch.** The next identifier is one above
   the highest held by this checkout, by any local branch or by any
   remote-tracking branch. `HEAD` is included explicitly, so a detached
   checkout, as in CI, counts too. Tags and the stash are not consulted;
   they do not hold tickets that no branch holds.
2. **An identifier only an unmerged branch holds is reserved here.** `new`
   copies that ticket's original record and registry row into the current
   branch before it allocates. The registry stays contiguous on every branch
   and in CI, which may not have the other branch at all, and the ledger
   shows the ticket as soon as its number is taken.
3. **The copy is the record as first committed.** If the other branch has
   since resolved its ticket, that resolution arrives with the branch.
4. **A checkout behind the integration branch must catch up.** When
   `develop` or `main`, local or remote-tracking, holds identifiers this
   checkout lacks, `new` refuses and writes nothing. Copying would duplicate
   every newer ticket in its first version and conflict with each one that
   has changed since.
5. **One identifier under two titles fails `check` on every branch**, naming
   the branch and both titles, and blocks `new` on a branch that holds
   neither.
6. **Rejected: skipping the number and allowing a gap.** The contiguity check
   would then depend on the other branch being present, and CI on a branch
   whose sibling was never pushed would fail or pass by accident.
7. **Rejected: a reservation list in the registry.** It adds a second format
   to keep consistent and hides the reserved ticket's content.

## Consequences

- Merging the branch that owns a reserved ticket conflicts on the registry
  and, if the ticket changed there, on its file. Take the owning branch's
  file, keep every row and the higher counter; `issue.py check` names what
  is left to reconcile.
- `check` output gains `held_on_other_branches`, which lists identifiers
  that would be reserved or that the checkout is behind on. It is
  information, not an error.
- A stale or abandoned local branch that holds an identifier keeps reserving
  it until the branch is deleted.
- A remote branch that reuses an identifier under another title turns
  `check` red on every branch that can see it, including in CI.
- Branches that are never fetched are still invisible; the rule covers what
  the checkout can see.
