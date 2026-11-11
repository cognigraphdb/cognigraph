# v2.7.61 — Issue identifiers are allocated and checked across branches

- Date: 2026-11-11
- Status: v2.7.61
- Kind: Workflow

## Changes

[CG-152](../issues/CG-152.md) is resolved under the
[cross-branch identifier decision](../decisions/decision_issue_identifiers_across_branches.md).

`scripts/issue.py` allocated from the checked-out branch's history only, so
a ticket created on an unmerged branch could be given the same `CG-N` as an
unrelated ticket elsewhere.

- `next` and `new` count every local and remote-tracking branch, and a
  detached checkout.
- `new` reserves an identifier that only an unmerged branch holds by copying
  that ticket's original record and row, then allocates the next one.
- `new` refuses on a checkout that is behind `develop` or `main`.
- `check` fails when any branch holds an identifier under another title, and
  its output gains `held_on_other_branches`.

No product code changed. The workspace version moves to 2.7.61 (2.7.59 and 2.7.60 went to the
develop changes this one was merged with).

## Validation

`python3 -m unittest discover -s scripts/tests` passes (189 tests). The
eleven tests in `test_issue_branches.py` fail on the previous script. The
documentation, decision-index, public-distribution and issue checks pass,
and `issue.py check` passes on this repository with every local and
remote-tracking branch present.

The original collision was replayed on a clone at the commit before CG-103
was reserved by hand: the previous script answered CG-103, the new one
answered CG-104 and reserved CG-103 from the unmerged branch.

Not run: the Rust suites, which this change does not touch, and the full CI
and Docker suites, which the push gate runs.
