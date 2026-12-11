---
name: ci-preflight
description: Catch the CogniGraph CI failures a local run can catch before pushing or merging, and triage a red GitHub Actions run by its signature. Use before an authorized push or merge into develop or main, when a CI run, the nightly dependency check or the toolchain canary is red, or when asked why CI failed.
---

# CI preflight and triage

The pre-push hook already runs `task ci` and `task docker` locally, so a red
remote run is almost never an ordinary test failure. It is one of the kinds
below. Check the preventable ones before every push and merge; triage a red
run by its signature before changing any code.

## Before a push

1. `rustup update stable`, then `rustc --version`. GitHub installs the stable
   release of the day; an older local toolchain misses new Clippy lints.
2. Read the latest runs of the toolchain canary and of the scheduled
   dependency check on `develop`:
   `gh run list --limit 10 --json name,event,headBranch,conclusion,createdAt`.
   A red one is fixed in the outgoing candidate, not after it.
3. `task dependencies` and `task advisories` on the final candidate. Releases
   land daily; take the reported updates, bump the version and requalify.
4. If the change touches `.github/workflows/`: `actionlint`, then check that
   every tool a new step calls is installed on that job's runner image (a
   macOS job has no Bun unless a step installs it). The local suites run on
   the developer's machine and do not prove the runner's environment.
5. If a test or script reads directory listings, globs, hash maps or
   locale-sensitive comparisons: sort explicitly. macOS (APFS) returns
   directory entries in name order; Linux (ext4) does not, so a test can pass
   locally and fail in CI.
6. Before handing a change to the hook, run the whole suite it touches
   (`task scripts`, `task ui`, `task rust`), not only its tests: the suites
   include format, lint and type checks, and a carried-over patch can fail
   a formatter that changed since it was written.

## Before a merge into develop

Re-run `task dependencies` immediately before merging, even when the PR's
run is green: a release published after the push makes the merged tree
fail the nightly check. Take the update on the PR branch (new version, full
push gate), wait for its run, then merge.

## Triage a red run

```sh
gh run view <id> --json jobs --jq '.jobs[]|select(.conclusion!="success" and .conclusion!="skipped")|"\(.name): \(.conclusion)"'
gh api repos/cognigraphdb/cognigraph/actions/runs/<id>/jobs --jq '.jobs[]|{name,conclusion,runner_name,started_at,completed_at,steps:(.steps|length)}'
gh run view <id> --log-failed | grep -E '\(fail\)|Failed to run task|UPDATE |not found|error:'
```

| Signature | Cause | Action |
|---|---|---|
| Job `cancelled` after about 15 minutes with no steps and an empty `runner_name`; `CI required` fails | No hosted runner was assigned (most often `macos-15`) | `gh run rerun <id> --failed`. No code change |
| `Dependency freshness blocks integration` with `UPDATE` lines | Upstream releases after the candidate was qualified | Take them on the branch with a version bump and the full push gate. A red scheduled run is the drift report doing its job |
| `executable file not found`, exit 127 | The runner lacks a tool a step calls | Install it in the workflow step; run `actionlint` |
| `(fail)` or a failed Rust test that passes locally | Platform difference (ordering, paths, locale) or a newer toolchain | Reproduce the exact command from the log; sort explicitly or update the toolchain; add a test that fixes the order |
| New Clippy lint in CI only | Local toolchain behind stable | `rustup update stable`, fix the lint, requalify |
| `couldn't check if the package is yanked` with a registry timeout | crates.io was slow | Rerun; not a finding on its own |

Report each red run with its signature, cause and the action taken. Record a
product or workflow fault as a ticket; a runner or registry hiccup needs only
the rerun.
