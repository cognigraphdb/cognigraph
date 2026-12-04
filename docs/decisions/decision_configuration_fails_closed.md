# Decision: a setting the server cannot read stops the start

Status: accepted and implemented 2026-11-12 for [CG-115](../issues/CG-115.md).

## Context

Settings were read with `value == "true"`, `.parse().unwrap_or(default)` and
`match … { _ => default }`. A value the server did not recognise became the
default, and for most settings the default is the unprotected side.
`COGNIGRAPH_AUTH_ENABLED=True` started a server without authentication;
`COGNIGRAPH_TOKEN_TTL_SECS=90d` issued tokens that never expire;
`COGNIGRAPH_CGQL_MAX_SOURCE_ROWS=10k` removed the row cap.

The Helm chart was a standing case. Helm reads numbers from a values file as
floats and printed the chart's own default `maxSourceRows: 1000000` as
`"1e+06"`, so a chart deployment has run without the row cap its values file
shows.

## Decision

1. **Refuse, do not default.** A value that is not recognised, out of range
   or empty fails startup. The process prints every refused setting, one per
   line beginning with the variable name, and exits before a store is opened.
   All of them are reported in one start, so an operator does not fix one
   setting per restart.
2. **Exit status 78** (`EX_CONFIG`), with no panic message or backtrace, so a
   supervisor can tell a refused configuration from a crash. Cross-setting
   checks that already existed (bootstrap passwords, artifact source,
   Enterprise-only settings in Community) leave by the same path.
3. **One spelling per value.** On/off is exactly `true` or `false`; a mode is
   its lower-case name; a whole number is plain digits within the type's
   range; a fraction is a finite number from 0 to 1. Surrounding whitespace
   is ignored. There is no unit, sign, separator or exponent syntax.
4. **A typed setting that is set but empty is refused.**
   `COGNIGRAPH_AUTH_ENABLED=${AUTH}` with `AUTH` undefined must not start a
   server without authentication. Text settings (paths, keys, model names)
   keep "empty means unset", which the provider lanes already document.
5. **Zero only where it has a meaning.** Zero stays "off" or "unlimited" for
   the settings documented that way. Where it would make the control
   meaningless (request timeout, session lifetime, cache lifetime and size)
   or was raised to one without notice (job batch sizes and ceilings, CGQL
   concurrency), it is refused. Before, a zero for the concurrency limit of
   the [CGQL runner](decision_cgql_execution_off_runtime.md) fell back to
   the number of CPUs.
6. **Checked whether or not the feature is on.** Query-cache settings are
   validated with the cache disabled. A bad value is found when it is
   written, not on the day the feature is switched on.
7. **Refusals do not echo long values.** A value over 40 characters is
   reported by its length; shorter ones are quoted with control characters
   escaped. Text settings never appear in a refusal.
8. **A `.env` file that cannot be read or parsed stops the start.** The
   loader applies the lines above the error and skips the rest; ignoring the
   error could skip the line that enables authentication. A directory the
   server cannot search is not such a file: the search ends there with no
   file, as it always did, so the container image (working directory
   `/home/nonroot`, not searchable by its runtime user) still starts.
9. **One reader.** `cognigraph_core::settings::Settings` does the reading for
   the server and the cache crate, takes its lookup as a parameter so tests
   do not touch the process environment, and returns the default after
   recording a refusal so reading continues.
10. **The Helm chart follows the same rule.** Numbers are rendered through a
    helper that prints plain digits and fails the render on a fraction, a
    negative or a non-number; booleans must be YAML booleans, because a
    quoted `"false"` is true to a template condition and false to the server.
11. **Rejected: case-insensitive and extended spellings** (`True`, `1`,
    `yes`, `on`). Each one is harmless alone, but the accepted set then has
    to be remembered, documented and kept identical in the chart, the compose
    file and every client. A refusal that quotes the value and names the two
    accepted spellings costs the operator one edit.
12. **Rejected: warn and continue.** The legacy-name check already warns on
    stderr before logging starts; nobody reads it. A server that runs is
    taken to be a server that is configured.
13. **Rejected: treating empty as unset for every setting.** It is the common
    convention, and it is also the path by which a failed template
    substitution switches a control off.

## Consequences

- A deployment that relied on a misread value stops at the next restart and
  says why. That is intended; the project has no deployed users to migrate.
- Helm deployments get the row cap from their values file for the first time.
  A values file with a fractional or quoted number now fails to render.
- `COGNIGRAPH_EMBEDDING_PROVIDER` with an unknown name is refused; it used to
  log a warning and disable semantic search.
- The completion, side-view and judge lanes were already strict; they still
  stop with a panic and exit status 101.
- Not covered: a misspelt variable name, and a setting that has no effect in
  the configured mode ([CG-202](../issues/CG-202.md)); lifetimes so large
  that the expiry arithmetic wraps ([CG-203](../issues/CG-203.md)).
