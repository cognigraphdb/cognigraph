# v2.7.62 — A setting the server cannot read stops the start

- Date: 2026-11-12
- Status: v2.7.62
- Kind: Security, Operations

## Changes

[CG-115](../issues/CG-115.md) is resolved under the
[configuration decision](../decisions/decision_configuration_fails_closed.md).

Settings were read with fallbacks, so a value the server did not recognise
became the default. `COGNIGRAPH_AUTH_ENABLED=True` started a server without
authentication, `COGNIGRAPH_TOKEN_TTL_SECS=90d` issued tokens that never
expire and `COGNIGRAPH_CGQL_MAX_SOURCE_ROWS=10k` removed the row cap.

- **Breaking.** A value that is not recognised, out of range or empty now
  fails startup. Every refused setting is printed with its variable name and
  the process exits with status 78 before a store is opened. On/off settings
  accept exactly `true` and `false`; modes accept their lower-case names;
  whole numbers are plain digits. The
  [configuration guide](../operations/configuration.md#how-values-are-read)
  lists the accepted spellings.
- **Breaking.** Zero is refused for `COGNIGRAPH_REQUEST_TIMEOUT_SECS`,
  `COGNIGRAPH_JWT_TTL_SECS`, `COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES`, the
  query-cache lifetime and size, and the Enterprise job batch sizes and
  ceilings. An unknown `COGNIGRAPH_EMBEDDING_PROVIDER` is refused; it used
  to disable semantic search with a warning.
- Query-cache settings are validated whether or not the cache is enabled:
  similarities must be finite numbers from 0 to 1, and the persistent store
  needs its path.
- A `.env` file that cannot be read or parsed stops the start. The loader
  used to apply the lines above the error and skip the rest without notice.
  A directory the server cannot look into counts as holding no `.env`: the
  first version refused every search error, and the container image, whose
  working directory `/home/nonroot` its runtime user cannot search, exited
  with status 78 on every start. The Docker suite caught it before the push.
- **Helm chart 0.2.2.** The chart printed its default
  `server.cgql.maxSourceRows: 1000000` as `"1e+06"`, which the server read as
  "no cap". Numbers are now rendered in plain digits, and the render fails
  on a fraction, a negative, a non-number or a quoted boolean.
- `cognigraph_core::settings::Settings` is the one reader for the server and
  the cache crate. `CacheConfig::from_env` is replaced by
  `CacheConfig::from_settings`, and `CacheConfig::backend` is the
  `CacheStore` enum.

Opened: [CG-202](../issues/CG-202.md) (a misspelt or inapplicable setting is
still ignored) and [CG-203](../issues/CG-203.md) (very large lifetimes wrap
in the expiry arithmetic).

## Validation

`cargo fmt --all -- --check` and Clippy with `-D warnings` pass on both
editions. `cargo test --locked --all` passes 911 tests on Community and
1,143 with `--features enterprise`; 23 and 24 of them are new and cover the
reject path of every parser and every server setting.

Live, on a Community release server built from the CG-115 branch over real HTTP (141 checks):
nineteen refused starts, each with exit status 78, the variable named, no
panic text and no file written, among them `COGNIGRAPH_AUTH_ENABLED=True`,
an empty value, bytes that are not UTF-8, a secret-length value that is not
echoed, five bad settings reported together and a `.env` with a broken line
above its auth setting. With `COGNIGRAPH_AUTH_ENABLED=true` an
unauthenticated `POST /api/documents` answers 401 and the admin can log in;
with `false` or nothing set the write succeeds.

`python3 scripts/verify.py --suite native` passes on release builds of both
editions: 348 runtime checks each, and 16 (Community) and 18 (Enterprise)
refused starts, eleven of them new and each required to exit with status 78
without a panic.

`scripts/check-helm.py` passes for both editions (11 variants, 17 rejection
cases, plain-digit and `true`/`false` environment values) and fails on the
previous chart. The script tests and the documentation, decision-index,
public-distribution, issue and server-modularity checks pass.

Not run: the UI suites, the Docker image build and the live Helm check
against the CI image, which the push gate runs.
