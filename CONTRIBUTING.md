# Contributing

## Before your first commit

Every commit needs a `Signed-off-by:` trailer (`git commit -s`). The trailer
means you accept the [Contributor License Agreement](CLA.md), which lets
Gedank Rayze keep CogniGraph under the [Functional Source License](LICENSE)
with its future Apache 2.0 grant and under the
[Enterprise License](LICENSE-COMMERCIAL). Read [LICENSING.md](LICENSING.md)
for which crates fall under which license.

Pull requests without sign-off on every commit are not merged.

## Where things live

- `crates/` — the Rust workspace. `cognigraph-governance`, `cognigraph-construct`
  and `cognigraph-artifacts` are Enterprise Components.
- `ui/` — the management console (Bun, React, Biome).
- `docs/` — developer documentation: reference, architecture, operations,
  DataOps, examples and benchmarks.
- `fixtures/` — sealed evidence. Do not edit bytes; add a new dated package.
- `scripts/` — the checks CI runs.

## Engineering rules

The rules that apply to every change are in [AGENTS.md](AGENTS.md). The short
version:

- Every released version gets a section in [CHANGELOG.md](CHANGELOG.md), a
  line or two long.
- Defects are reported with reproduction evidence.
- Claims about measured behavior cite their fixture, corpus, model and unit.
- Server modules stay within the modularity convention checked by
  `scripts/check-server-modularity.py`.

## Local gate before pushing

```sh
task ci       # everything CI runs on the source, both editions
task docker   # both images and the live Helm checks
task --list   # every check, including smaller parts such as `task ui`
```

You need [Task](https://taskfile.dev), Rust, Bun and Docker. `task hooks:install`
installs the tracked pre-push hook that
runs the same gate. The push policy itself is in
[AGENTS.md](AGENTS.md#push-workflow).

## Reporting security issues

Do not open a public issue. Write to info@skitsanos.com with the details and,
if you have one, a reproduction. You will get an acknowledgement within three
working days.
