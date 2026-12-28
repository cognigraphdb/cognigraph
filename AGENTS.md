# Project Instructions

These instructions apply to the whole code repository. Read any applicable
nested instructions before editing a component, including [ui/AGENTS.md](ui/AGENTS.md).

## Communication

- Always answer in English.
- Keep explanations direct and focused on the current task.

## Repository Discipline

- Treat the worktree as shared. Do not revert or overwrite changes you did not make unless the user explicitly asks.
- Do not edit secrets or local environment files directly: `.env`, `.env.*`, `secrets/`, or `.git/`.
- `.env.example` may be edited when documenting configuration.
- Prefer `rg` for searching text and files.

## Documentation And Records

This repository is public. `docs/` holds developer documentation only:
reference, architecture, operations, DataOps, examples, published benchmarks
and the verification harnesses. `scripts/policies/public-distribution.json`
lists what may be tracked there and `scripts/check-public-distribution.ts`
refuses anything else.

Internal records live in the private records repository, checked out at
`docs/private/` and ignored here. It keeps the layout the public tree once had:

| Path under `docs/private/` | Holds |
|---|---|
| `issues/` | Only the `CG-N.md` tickets, their registry table and its lock |
| `reviews/` | Whole-product review reports |
| `decisions/` | Decision records and their index |
| `changelog/` | One detailed record per logical change, and their index |
| `plans/`, `implementation-plan.md` | Current plans, status and archived delivery history |
| `research/` | Experiments, pilots and ideas (published benchmarks stay public) |
| `operations/` | Internal guides: push, CI, the develop gate, image publication, Docker cleanup, hosted QA, UI testing |
| `evidence/`, `verification/` | The evidence catalog, dated acceptance records, and the live checks of fixes not yet pushed (`verification/YYYY-MM-DD-cg-N/`, deleted once pushed) |
| `architecture/design-notes/`, `ui/TODO.md` | Design proposals and the UI work tracker |

- Start with `docs/private/README.md` and `docs/private/implementation-plan.md`.
  Update the plan when project direction, feature status, or next work changes.
  Archived plans describe their historical checkpoints, not the current backlog.
- A public file never links into `docs/private/` and never quotes a private
  record. Public documentation states the contract itself; the reasoning stays
  in the decision record. `bun scripts/check-docs.ts` refuses such a link.
- Public files do not name a ticket or a decision record either: no ticket
  number or decision file name in a source comment, test string, report field,
  documentation page, fixture or the changelog. State the behaviour and, where
  it helps, the reason in a sentence. `scripts/check-public-distribution.ts`
  refuses both shapes outside the ticket tool and the script tests. Commit
  messages and pull request text follow the same rule.
- Use synthetic organizations in regression tests. Do not copy client-specific
  research or publishing assets into code fixtures; keep them outside this repository.
- Raw captures, labelled research packages and deployment inventories belong in
  the private optional sibling `../evidence/` repository. Product strategy,
  sales, positioning, papers and publishing assets belong in the optional
  sibling `../docs/` directory.
- Keep issue identifiers and statuses stable. Create a
  new issue only with `bun scripts/issue.ts new "Title" --priority P2 --area "..."`,
  which allocates the next identifier from the records repository (working
  tree, index, the history of every local and remote-tracking branch and the
  registry counter), refuses to overwrite an existing file, and adds the
  registry row. Never write `docs/private/issues/CG-{number}.md` by hand or
  reuse an identifier: `bun scripts/issue.ts check` fails when a committed
  issue's original title changes, when any branch holds the same identifier
  under another title, or when a file and its registry row disagree. The
  registry lists only tickets in flight: to resolve or close one, set its
  Status, record the resolution and its measured result in the ticket itself,
  and delete its registry row. Do not delete the registry lock file.
- Use decision records for rationale and contract amendments, indexed in
  `docs/private/decisions/README.md` and linked from the ticket. A ticket
  that chooses between alternatives (a contract, an API, a trade-off or an
  owner's answer) gets a decision record file; a plain bug fix states its
  decision in a short paragraph of the ticket's Resolution instead. Add a change
  record under `docs/private/changelog/` and regenerate its index with
  `bun scripts/check-docs.ts --write-changelog-index`.
- Every released version also gets a section in the public `CHANGELOG.md`:
  `## vX.Y.Z - YYYY-MM-DD` and a line or two that a user of the product can
  read. No ticket numbers, no client or prospect names, no unpublished figures.
  The push and image gates require this section for the outgoing version.
- Commit the records repository separately from this one. Its commits and
  pushes follow the same owner authorization as any other repository here.
- In a checkout without `docs/private/` (a public clone, CI), the ticket,
  decision and change-record checks report that they were skipped; the public
  checks still run in full.
- Link to the owning guide rather than duplicating configuration, model choices,
  measurements or status lists in entry points and agent instructions.
- Preserve sealed captures, manifests, source hashes and historical results.
  Put new measurements and protocol/scorer amendments in new versioned records
  or packages; do not rewrite frozen evidence to match newer code or paths.
- Follow each experiment's protocol and split boundaries. Holdout execution is
  a qualification step, not routine validation. Report the corpus, model, policy
  and scoring units that bound a measured claim.

## Query And Backend Direction

- Native is the only runtime storage backend. Follow the
  [storage model](docs/architecture/native-storage.md) and the
  [first-deployment guide](docs/operations/first-deployment.md), and requalify
  changed runtime/build inputs before deployment.
  Preserve useful `GraphBackend` contracts, Native storage modes and explicit
  capabilities, including guarded and tenant-scoped wrappers.
- Public HTTP and Lua query text uses parsed CGQL. Backend language declarations
  and caller roles must never enable opaque query passthrough.
- Keep `graph.query()` as the Lua query entry point and preserve the separate
  authorization of HTTP read and mutation surfaces.
- Keep grammar, validation, planning and executor ownership in `cognigraph-query`;
  update Native, server and Lua integration where the requested behavior requires it.
- CGQL keywords are case-insensitive; identifiers remain case-sensitive.
  Multiple `FOR` clauses, joins and read subqueries are already implemented.
  Follow the [current specification](docs/reference/cgql.md) and its tested
  restrictions when extending them; update the contract and plan when scope changes.

## Rust Workflow

- Follow the existing crate layout and local patterns before adding new abstractions.
- Keep changes scoped to the requested behavior.
- Follow the file modularity convention: target coherent source/test modules of 300–400 lines, with the documented soft
  cap and exceptions. Avoid mechanical splits that obscure a logical unit.
- A test must not depend on the speed of the machine: a hosted runner can stop a
  process at any point. Wait for an event, such as a message or a freed slot,
  instead of expecting it by some time. Use Tokio's paused clock where neither a
  socket nor a blocking thread is involved. Where a real limit is tested, leave
  at least a second between it and what the test expects, or repeat an attempt
  that ran out before it came to the point with twice the time.
- For Rust changes, finish with:

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all
cargo clippy --locked --all-targets --features enterprise -- -D warnings
cargo test --locked --all --features enterprise
```

`task rust` runs the four clippy and test commands (both editions).

- If formatting fails because code needs rewriting, run `cargo fmt --all`, then rerun the validation commands.
- When changing the governed server modules covered by the size guard, also run
  `bun scripts/check-server-modularity.ts`. Its exception budgets are in
  `scripts/policies/server-modularity-exceptions.json`; it is not a
  whole-workspace size check.

## Documentation Validation

The checks below cover ordinary editing. The [push workflow](#push-workflow)
requires the full applicable CI checks before publishing, including docs-only changes.

For documentation, navigation or agent-workflow changes, run from the code root:

```bash
bun scripts/check-docs.ts
bun scripts/check-decision-index.ts
bun scripts/check-public-distribution.ts
```

- When changing cross-repository links or product docs, also run
  `bun scripts/check-docs.ts --include-product` with the sibling checkout present.
  The default code checks must work without that checkout.
- With the records checkout present, the first two also check the private
  tree, archived reading copies included. Preserve original bytes and add
  provenance when amending navigation; do not rewrite historical migration
  hashes. Only the hash-bound originals named in `docs/private/docs-links.json`
  are exempt.
- For documentation-only changes, use these checks and any relevant example,
  script or publishing validation. A changed runnable example needs a real run;
  a wording or navigation edit does not require the full Rust suite.

## Fixes and Review Before Closure

- Group work by the behaviour that must stay true. Five tickets is a ceiling
  for a validation batch. Keep one owner for a shared state transition, even
  when several tickets describe its symptoms. If the same failure recurs,
  trace the competing paths and revisit the shared rule before adding a guard.
- Before editing, identify the starting revision and any local changes.
  Describe the failure, the opposite case that must keep working, and how to
  observe both. For asynchronous work, vary when reads actually happen and
  when replies arrive. Include deletion, key reuse and failed reads where
  relevant. For writes, check stored state independently of the response.
- Before fixing the defect, show the failure on the starting candidate and
  verify the opposite case. Keep the distinguishing tests in the suite.
  Compare new failures with the starting candidate as well as the review
  base when the two differ. Apply the verification depth below.
- Before resolving issues, review the combined change through its callers
  and consumers. Try to break the proposed rule with a case the author did
  not use to design it. When `changes-review` is requested alongside fixes,
  include the uncommitted candidate and finish that review before closure.
  Fix regressions in scope, rerun affected checks and qualify the final
  candidate. A failing variant of the same requirement keeps the issue
  open. Record unrelated findings separately and assess their impact
  without silently extending the batch.

### Solo or Parallel Work

- Start solo for a bounded change with a clear check. Keep tightly coupled
  implementation with one writer. For a recurring or high-risk fix, use an
  independent subagent when available. Start it during design and ask it
  to derive counterexamples from the contract before seeing the author's
  tests or conclusions. Check those cases against the integrated result.
- Use multiple subagents when independent questions justify parallel work,
  such as console behaviour, persistence and import compatibility. Split by
  responsibility. Give each agent the baseline, expected behaviour and a
  distinct question or disjoint edit scope. Reviewers return evidence only.
- The lead owns shared interfaces, cross-component scenarios, integration,
  final verification and issue dispositions. Coordinate resource-heavy
  suites and mutation runs. If working alone, derive the counterexamples
  separately and state when there was no independent review.

## Feature Verification

- Unit and route tests are necessary but not sufficient. After implementing a feature, live test it first — run the real binary and exercise the feature end to end (e.g. a release-build server over real HTTP with the relevant env/config) — and only then declare it done or suggest next steps and possible directions.
- Match the verification to the risk of the change (owner policy 2026-12-07):
  - **Full depth** for security and data-integrity fixes, P1 and P2 tickets,
    and changes to storage, persistence, concurrency, authorization or
    tenancy: tests written first and seen failing; the affected crates'
    tests; a live check of a release build against the previous `develop`
    build (before and after); and a mutation check of the changed lines.
  - **Light depth** for other P3 tickets, tooling, documentation and console
    copy: tests written first and seen failing, the affected crates' tests,
    `cargo fmt` and clippy for both editions. A live check only when the
    behaviour cannot be observed through tests, and then of the change alone,
    without a `develop` build. No mutation check.
  - A mutation check applies a handful of targeted mutants to the changed
    lines, one at a time, and restores the files; never edit the tree while
    it runs.
- Run the full gates (`cargo fmt`, clippy and `cargo test` for both editions,
  and `task scripts`) once per batch of up to five locally merged tickets and
  always before a push, not after every ticket. A batch failure is fixed
  before the next ticket starts.
- Prefer disposable databases and isolated local configuration for verification.
  Preserve existing data unless the user has authorized the required reset or repair.
- Run Railway tests only when the user explicitly requests them. Builds, CI,
  pushes and releases do not authorize hosted QA. The ordinary live verification
  requirement is satisfied with local binaries and Docker; the hosted QA
  lifecycle is in `docs/private/operations/railway.md`.
- Finish each test session by removing its CogniGraph containers, temporary
  images, networks and disposable volumes, including after failures. Only
  explicitly identified reusable Evidence data volumes may be retained to avoid
  reimporting data. Follow `docs/private/operations/docker-cleanup.md`
  for ownership checks; other projects' resources are outside this cleanup scope.
- Distinguish unit/route tests, executed live integration checks, and checks that
  skipped or returned early because credentials or services were unavailable.
  An early-returning integration test is not executed backend coverage.
- Report failures and untested boundaries honestly. Record verification in the
  relevant ticket, decision or change record; distinguish local results
  from remote CI, release and deployment evidence.

## Push Workflow

Use `develop` for integration; `main` is the production release
branch. Follow `docs/private/operations/ci.md`. An authorized push of
`develop` goes directly to the remote branch through the push hook
(`git push origin develop:develop`): no integration branch and no pull
request, and CI reports on the push afterwards. Dependency bots still open
pull requests against `develop`. Promote to main only when the user authorizes
that release, through a pull request with passing CI. Keep only main/develop as permanent branches; remove included topic
branches, locally and on the remote, after verifying their work is preserved.
The local checkout keeps `develop` alone: no local `main` (promotions go
through pull requests and the hook fetches `main` when it needs it), no backup
tags and no second remote; a topic branch lives only while it holds unmerged
work.

Every integration into develop follows the dependency and incoming-work gate
(`docs/private/operations/develop-gate.md`). Review and
account for incoming PRs, refresh direct Cargo/UI dependencies to their current
release channels and compatible transitive resolutions, and close every fixable
vulnerability before qualification. Breaking upgrades and deliberate pins require
an explicit, dated decision; do not invent exceptions to get a passing gate.
Checks are read-only and must not silently update a candidate. Recheck incoming
heads and dependency/advisory state immediately before an authorized merge.

Before every authorized push, complete these steps in order:

Install the tracked hook once per checkout with `task hooks:install`.
`docs/private/operations/push.md` explains its checks and limitations.
Run `task ci` for the same checks as CI and `task docker` for its image build;
`task --list` shows every check. [Taskfile.yml](Taskfile.yml) is the single
entry point for local runs, the push hook and CI. New repository tooling is TypeScript run
with Bun from `scripts/` (its own package, checked by `task scripts`); do not
add Python (`bun scripts/check-no-python.ts`, part of `task ci`, refuses a
Python file, interpreter line or call). Do not bypass a
failing hook with `--no-verify` or disable it to publish an unchecked candidate.
Every `COGNIGRAPH_*` name the programs, the Taskfile, the Dockerfile, the
compose file or the deployment files use is registered in
`crates/cognigraph-server/src/config_names.rs`; a server test refuses an
unregistered one, and `task scripts` does not run it, so run
`cargo test -p cognigraph-server config::names` after adding a name.

Docker Hub is the only distribution channel. A GitHub release is an annotated
tag and release notes that point at the image; do not add a workflow that
builds release binaries, attach assets to a release, or document a binary
download.

1. Fetch the relevant remote and inspect incoming commits and all open PRs,
   including their target branches, review state and checks. Review and process
   incoming work within the user's authorized scope. Record each PR's disposition
   (included, needs changes, superseded or explicitly deferred); resolve outstanding
   inclusion decisions before proceeding. Verify the combined code after integration.
   An unavailable PR listing is an incomplete gate, not evidence of no incoming work.
   Run `task dependencies` and `task advisories`
   before finalizing the candidate. Resolve reported updates and requalify the
   combined code; the develop gate guide owns
   exception scope, transitive-version limits and required post-merge checks.
   Reviewed pins and PR dispositions are the gate inputs in
   `scripts/policies/dependency-exceptions.json` and
   `scripts/policies/pr-dispositions.json`.
2. Bump the product version for every outgoing change set, including documentation
   and maintenance pushes. Use `[workspace.package].version` in `Cargo.toml`, keep
   inherited member versions/internal requirements consistent, refresh `Cargo.lock`,
   set the Helm chart's `appVersion` (`deploy/helm/cognigraph/Chart.yaml`) to the
   same version (its default image tag; a scripts test fails otherwise)
   and record the version in `CHANGELOG.md` and in a change record under
   `docs/private/changelog/`. Use a patch increment for routine
   compatible fixes/docs; features and breaking changes require the appropriate
   semantic version increment. Honor any exact version already chosen by the user.
   Compare with the latest published product version, not only the last local tag.
   Branch and release-tag refs publishing the same candidate share one version;
   a retry of that unchanged candidate does not require another increment.
   A push of only a release tag names a commit already on `develop` or
   `main`: it needs no bump, and its checks skip dependency freshness (the
   commit passed that gate when it was integrated) while advisories still run.
   A tag pushed together with its branch is a branch push.
3. Inspect the current [CI workflows](.github/workflows/) and run every applicable
   check locally against the final integrated, versioned candidate. This gate
   applies to PR branches and even to docs-only pushes. The Taskfile is
   authoritative; CI setup owns tool prerequisites (Task, Rust, Bun, Helm,
   actionlint and cargo-audit):

   ```sh
   task ci       # UI, formatting, tooling tests, policy and record checks,
                 # advisories, dependencies, clippy and tests for both editions,
                 # Helm rendering, Native qualification, platform smoke, client and
                 # browser suites (a GitHub runner leaves the smoke and the browser
                 # suites out)
   task docker   # both images, their checks and the live Helm checks
   ```

   Smaller tasks (`task rust`, `task ui`, `task ui-browser`, `task native`,
   `task platform-smoke`, `task helm`, `task client`, `task scripts`) run one part. For every outgoing
   branch candidate run `task docker` (Community and Enterprise). Follow current workflow conditions and toolchain
   requirements if they change. Run the relevant UI gates and real-binary/browser
   regression checks for affected behavior. A failed or unavailable required check
   blocks the push; report intentional CI service skips separately from executed
   live coverage. Local success does not establish a remote CI result.

   The shared suite includes the console checks, unit tests and build on every
   run. The browser suites run in the push hook and in a local `task ci`, not on
   GitHub's runners, so a push from a checkout without the hook leaves the
   console's behaviour untested: install the hook first. The same holds for the
   platform smoke, the only check of both editions' server and CLI on Apple
   Silicon: push from a Mac with it, or run `task platform-smoke` on one. On
   macOS it builds in a clean room (`scripts/lib/clean-room.ts`), which hides
   home folders, Homebrew, installed applications, files Git ignores and the
   network. A build that fails only there needs something this machine has.
   `docs/private/operations/ui-testing.md` covers Bun/Chromium setup and
   the browser suite's disposable Community/Enterprise scope.
4. Re-check incoming PRs and the target remote head immediately before pushing,
   and repeat incoming/dependency/advisory checks immediately before merging a
   pull request into develop or main.
   If new incoming work changes the candidate, process it and repeat the checks
   affected by that change. Report the final version, commit, PR dispositions and
   validation results; push only the authorized refs. An uncertain push result
   requires checking remote state before retrying.

For explicitly owner-authorized removal of private material from history, use
the separate manifest-bound procedure in `docs/private/operations/push.md`.
It retains candidate verification and remote-drift checks; ordinary pushes
remain subject to the fast-forward and immutable-tag rules.

This is standing authorization to prepare the required version bump as part of
an authorized push. Commit, remote merge, push, tagging and package publication
still follow the user's requested scope; this rule does not initiate them by itself.

## Cleanup After A Merge Or Push

After every merge or push, clean up what the work created before reporting it
done. This is part of the task, not an optional follow-up.

- Remove any extra Cargo target directory that was used, and
  `cargo clean --release` when release builds were made for a live check.
  Keep the rest of `target/` between local merges so the next build is
  incremental. Run a full `cargo clean` after a push, before the `ci` or
  `docker` suites, and whenever free disk is under 8 GiB before a build:
  `target/` grows by tens of gigabytes in a day of CI and Docker runs and
  has filled the disk.
- Remove the session's test images and containers by name or ID under
  `docs/private/operations/docker-cleanup.md`: `cognigraph:ci`,
  `cognigraph:ci-enterprise` and anything pulled only for the tests. No
  machine-wide pruning; other projects' resources and the shared builder cache
  are out of scope unless the owner asks.
- Remove Git worktrees created for the work and prune stale records. Keep
  branches that still hold unmerged commits.
- Delete the live-check folders (`docs/private/verification/YYYY-MM-DD-cg-N/`)
  of the tickets the push or merge carried, with `git rm` in the records
  repository, and unlink them from their tickets and change records. The
  ticket keeps the result in words; git history keeps the files.
- Remove temporary files and folders: scratch binaries, logs, disposable
  stores, harness output and local servers left running.
- Report what was removed, the space freed and anything kept on purpose.

Check free disk space before starting the `ci` or `docker` suites.

## Shared Agent Workflows

Project workflow procedures live in `.claude/skills/`:

- [/check](.claude/skills/check/SKILL.md) runs the standard Rust validation workflow.
- [/review-changes](.claude/skills/review-changes/SKILL.md) reviews incoming merged work, not local uncommitted changes.
- [/rust-release-workflow](.claude/skills/release-workflow/SKILL.md) handles release preparation and must respect its confirmation gates.
- [/ci-preflight](.claude/skills/ci-preflight/SKILL.md) catches the CI failures a local run can catch before a push or merge, and triages a red run by its signature.
- [/cgql-dev](.claude/skills/cgql-dev/SKILL.md) guides CGQL grammar, validation, planner, executor, and documentation work.
- [/native-backend-dev](.claude/skills/native-backend-dev/SKILL.md) guides Native storage, traversal, vector search, and query routing work.
- [/backend-contract](.claude/skills/backend-contract/SKILL.md) checks shared `GraphBackend` semantics across Native storage modes, the server's wrappers and the capability test doubles.

The [cognigraph-ui-qa](.agents/skills/cognigraph-ui-qa/SKILL.md) skill lives in
`.agents/skills/` for Codex discovery. Its
[Claude entry point](.claude/skills/cognigraph-ui-qa/SKILL.md) links the same
procedure. Use it for UI implementation or an explicit UI/UX audit, with only
the flow checks relevant to the request. Maintain one canonical procedure.

Two review skills are generic and live in `.agents/skills/` so that any
agent can run them and they can be copied to another repository unchanged;
each has a Claude entry point beside the others:

- [fresh-code-review](.agents/skills/fresh-code-review/SKILL.md) reviews the
  whole repository from scratch, for a new model or a second independent
  reviewer.
- [changes-review](.agents/skills/changes-review/SKILL.md) reviews what
  changed since the reviewer's last recorded review or a named commit. It
  finds defects in a range of commits; `/review-changes` above explains what
  incoming merged work means for current work.

Here their records go to the private records repository: issues through
`bun scripts/issue.ts new`, reports and the review ledger under
`docs/private/reviews/`.

When the user requests a matching workflow, read its linked `SKILL.md` and follow
the applicable procedure, including its release gates. Agents without slash-command
integration follow the procedure manually. User instructions and applicable
repository instructions take precedence over conflicting skill guidance.
