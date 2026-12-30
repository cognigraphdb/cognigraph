# Running

For a fresh store and first live environment, start with the
[first-deployment guide](first-deployment.md).

## Build editions

Cargo and Docker build **Community** by default. Its server and CLI exclude
Enterprise crates, accept only the default tenant and keep ordinary database,
query, search, Lua, authentication and snapshot operations. `/health` reports
`edition`; `/openapi.yaml` advertises the operations in that build.

```sh
# Community server and CLI
cargo build --release -p cognigraph-server -p cognigraph-cli
# Enterprise server and CLI (production use requires the commercial license)
cargo build --release -p cognigraph-server -p cognigraph-cli --features enterprise
# Enterprise container
docker build --build-arg COGNIGRAPH_EDITION=enterprise -t cognigraph:enterprise .
```

Cargo features are additive: build only the desired binary packages and feature
set when producing a Community artifact. Building/testing every workspace crate
still compiles the Enterprise libraries as standalone workspace members. CI
checks each binary's normal dependency graph separately.

Community rejects `COGNIGRAPH_DATA_DIR`, a governance root or configured artifact
CAS before opening storage. Tenant lifecycle and non-default identity requests
return HTTP 403 with `code: enterprise_feature_required`; governed routes return
404. The CLI rejects Enterprise commands locally. No runtime license key is used.

Ordinary Native stores and snapshots share their format between editions.
Community refuses nonempty managed/generated and `_cognigraph_*` collections at
startup/import because their consistency needs Enterprise lifecycle handling.
This includes the already-reserved construction collections such as `entities`,
`chunks` and `facts`.
Keep using Enterprise for such stores; this is not an automatic downgrade tool.

## Running

### Docker (recommended)

```sh
docker build -t cognigraph .
docker run -d -p 3000:3000 -v cognigraph-data:/data cognigraph
```

or, production-shaped (auth + cache + budgets + JSON logs), with secrets
generated into a file only you can read:

```sh
umask 077
printf 'COGNIGRAPH_ADMIN_PASSWORD=%s\nCOGNIGRAPH_HOST_ADMIN_PASSWORD=%s\nCOGNIGRAPH_JWT_SECRET=%s\n' \
  "$(openssl rand -hex 16)" "$(openssl rand -hex 16)" "$(openssl rand -hex 32)" > cognigraph.env
docker compose --env-file cognigraph.env up -d
```

The admin passwords to sign in with are in `cognigraph.env`; keep it out of
version control. The server refuses the placeholder values published in
`.env.example` (such as `change-me`) for every secret.

The image runs as UID/GID 10001 on the distroless static runtime: CA
certificates, time zone data and two static binaries, with no C library,
shell, package manager, `curl` or OpenSSL. TLS is compiled into the binaries
and uses the image's CA certificates; host names are resolved from
`/etc/hosts` and the DNS servers in `/etc/resolv.conf` only. The server in
the image uses the mimalloc allocator. It keeps the persistent native backend at
`/data/cognigraph.redb`. Its HEALTHCHECK runs the bundled `cognigraph health`
command, which checks `/health` and `/health/database` on the port in
`COGNIGRAPH_PORT`, so a container started with another port stays healthy. Debug with the
bundled CLI or a helper container sharing the process or volume, for example
`docker run --rm --pid=container:cognigraph busybox cat /proc/1/status`. A local `docker build`
produces an image for the Docker host's own platform; published releases
from 2.9.24 on are `linux/amd64` and `linux/arm64` indexes.

The Dockerfile pins each base image by digest, so rebuilding a commit uses
the same base images. Its builder compiles both editions in one layer before
`COGNIGRAPH_EDITION` is read: the second edition's build reuses that layer,
and a single-edition build still compiles both. `task dependencies` (part of
`task ci`, except on CI runs for a push and for a release tag pushed through
the push hook, and of the daily dependency drift run) reports a pin whose tag now
resolves to another digest; refresh it by replacing the digest with the one
`docker buildx imagetools inspect IMAGE:TAG` prints.

#### Licences in the image

`/usr/share/licenses/cognigraph` in the image holds the product's own licences
and the notices of the libraries it contains. The image has no shell; copy the
folder out of a container that is never started:

```sh
docker create --name cognigraph-licenses cognigraph/cognigraph:latest
docker cp cognigraph-licenses:/usr/share/licenses/cognigraph ./cognigraph-licenses
docker rm cognigraph-licenses
```

| File | Holds |
|---|---|
| `LICENSE`, `LICENSE-COMMERCIAL` | The licences of CogniGraph |
| `LICENSE-LUAJIT` | The notices of LuaJIT and Lua, for the parts translated from them |
| `THIRD-PARTY-NOTICES.txt` | Every crate linked into the two binaries, musl, and every package in the console, each with its version, its licence and the texts that apply to it |
| `rust-standard-library.html` | The notices of the Rust standard library, as Rust ships them |

The image build writes the notices from the two lockfiles, for its own edition.
`bun scripts/third-party-notices.ts --check` (part of `task ci`; build the
console first) fails when a library has no notice text. Record where the text
comes from in `scripts/policies/notice-exceptions.json`: another package from
the same repository, a file in `licenses/`, or a section of the package's own
README.

### Bare binary

```sh
cargo build --release -p cognigraph-server
COGNIGRAPH_NATIVE_PATH=/var/lib/cognigraph/cognigraph.redb \
    target/release/cognigraph-server
```

The nearest `.env` file at or above the working directory is loaded at
startup ([configuration](configuration.md)). On SIGTERM or
SIGINT the server stops accepting, drains connections and checkpoints running
jobs together, and exits within `COGNIGRAPH_SHUTDOWN_TIMEOUT_SECS` (25 s by
default; set it below the orchestrator's stop grace period). systemd
`Type=exec` works as-is. A connection must deliver each request head within
`COGNIGRAPH_HEADER_READ_TIMEOUT_SECS` and the server holds at most
`COGNIGRAPH_MAX_CONNECTIONS` connections. A client that takes nothing of its
answer for `COGNIGRAPH_REQUEST_TIMEOUT_SECS` is disconnected
([configuration](configuration.md)).
Supported build platforms are Linux `amd64`/`arm64` and macOS Apple
Silicon. CI builds and checks the Linux images; before every release both
editions are built on arm64 macOS and pass
`scripts/check-platform-smoke.ts` (`task platform-smoke`: startup, `/health/database`, an
authenticated write, restart persistence and a CLI read). The same script
qualifies any developer machine. On macOS it builds a copy of the working tree
in the system's sandbox, without your home folder, Homebrew, installed
applications or the network; `bun scripts/check-platform-smoke.ts --here` builds
in place instead.

```ini
[Unit]
Description=CogniGraph
After=network.target

[Service]
Type=exec
User=cognigraph
ExecStart=/usr/local/bin/cognigraph-server
Environment=COGNIGRAPH_NATIVE_PATH=/var/lib/cognigraph/cognigraph.redb
Environment=COGNIGRAPH_AUTH_ENABLED=true
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

### Kubernetes

A single-node Helm chart lives in [`deploy/helm/cognigraph`](../../deploy/helm/cognigraph/README.md):
StatefulSet with a persistent volume, auth Secret, probes on `/health` and
`/health/database`. Back it up with the bundled `cognigraph export` or a volume
snapshot (see the chart README). `replicaCount`
is fixed at 1; read replicas are not implemented. Install it from `main`:
the chart's default image tag is its version, published only for releases
([chart image notes](../../deploy/helm/cognigraph/README.md#image)).

```sh
helm install cognigraph ./deploy/helm/cognigraph -n cognigraph --create-namespace \
  --set auth.adminPassword=... --set auth.hostAdminPassword=... --set auth.jwtSecret=...
```

## Endpoint namespaces

All application endpoints are served under **`/api`** (`/api/documents`,
`/api/graph`, `/api/neurons`, `/api/semantic-repairs`, `/api/query`, …) so the
web UI can own `/` and serve its built assets without shadowing an API route.
The operational routes stay at the **root** by convention: `GET /health`,
`GET /health/database`, `GET /health/jobs`, `GET /health/promotions`,
`GET /metrics`, and `GET /openapi.yaml`. The `openapi_drift` tests enforce that
the router and the specification agree on every path and its HTTP methods in
both editions.

## Health and monitoring

- `GET /health` — process liveness (no auth). `GET /health/database` — backend
  readiness: HTTP 200 with `database: connected`, or HTTP 503 with
  `database: disconnected`; the cause is logged, not returned. Use the latter
  for platform readiness probes. In multi-tenant mode it checks the control
  store (without authentication, that the data directory exists) and opens no
  tenant store; it is not a check of every tenant store. While a new version
  [moves a store to its format](recovery.md#upgrading-to-2190-the-store-is-rewritten),
  `/health` answers with the status `upgrading` and everything else with 503.
- `GET /health/jobs` and `GET /health/promotions` — generic subsystem
  readiness (Enterprise only); they name no tenant and return no error text.
  Detailed tenant-local diagnostics stay behind Admin endpoints and in the log.
- `GET /metrics` — request counts/latencies in Prometheus text format, and
  `cognigraph_handler_panics_total`, the requests whose handler panicked.
  With paged storage, `cognigraph_vector_filter_walks_total` counts the walks
  of a whole collection for the filter of a vector search, and
  `cognigraph_vector_filter_reuses_total` the searches that needed none because
  an earlier one had the same filter. Walks that keep growing call for an index
  on the filtered field.
  The counters cover the whole process, so with authentication enabled the
  route needs a credential whose role grants the Admin scope, or in
  multi-tenant mode, where an Admin administers one tenant, the host
  administrator's: give the scraper that account's API token (the Helm
  chart's `metrics.serviceMonitor.bearerTokenSecret`).
  Every answer is counted, including a 408 from the request timeout and a
  429 from the rate limiter.
- Load envelope (single node with 12 CPU threads, 2026-12-25 benchmarks): ~110k
  point reads/s with p99 < 3 ms and ~75k small CGQL queries/s with p99 < 4 ms at
  128 concurrent clients; vector search saturates CPU around 20k req/s
  (rayon parallelizes each query across all cores). Durable single writes reach
  ~220/s, whatever the number of clients, and batches of 100 ~115/s: put writes
  into batches. See the [dated benchmark results](../research/benchmarks/native-backend.md).

### Errors and logs

- Every **non-2xx response is logged to stdout** (structured `tracing`;
  set `COGNIGRAPH_LOG_FORMAT=json` for JSON lines) with method, path,
  status, latency, tenant, and the error message — `warn` for 5xx,
  `info` for 4xx, including 408 and 429. The message is read from the
  first 64 KiB of the body; a longer body still reaches the client whole
  and is logged as its opening characters. In production, capture stdout
  (docker/journald/etc.).
- A request whose handler panics is answered 500 with `internal error: the
  request could not be completed`; other requests, including those on the
  same connection, are not affected. It is counted with the 5xx responses
  and in `cognigraph_handler_panics_total`, listed in the recent errors, and
  the panic message is logged at `error` level with the method and path. A
  panic does not leave the tenant store registry, the rate limiter or the
  recent-errors ring unusable: later requests keep using them.
- The same events also fill a bounded in-memory log (the last 200 of an
  identified caller and, apart, the last 200 without one, so failing
  requests without a credential cannot push a tenant's events out), exposed
  at **`GET /api/admin/logs`** (Admin scope) and shown in the console's
  Operations screen. It is scoped to the caller's tenant: a request
  rejected after its caller was identified (a 403, a suspended tenant)
  belongs to that caller's tenant. Requests with no identifiable caller
  (401s, unknown routes) are listed for every admin; on a multi-tenant
  server their path is reduced to the route group (`/api/documents/…`), so
  a tenant admin never sees another tenant's collection names or keys.
  Stdout keeps the full path. It is a live operational aid, not a
  durable audit log: it is process-local and lossy, and clears on restart.
- To also see a span per request (all statuses), raise the log filter:
  `RUST_LOG=cognigraph=info,tower_http=info` turns on the mounted
  `TraceLayer`.
- Streaming these events to an external HTTP consumer (Datadog Vector,
  etc.) is a planned extension — the ring's `record` is the fan-out point.

## Capacity notes

- Resident mode holds all documents in RAM, and small documents take several
  times their size as JSON: 400,000 documents with five short fields (47 MiB of
  JSON) take about 440 MiB, 4,000 with a text of 50 KB (191 MiB) about 290 MiB,
  without the page cache.
  Embedded vectors come on top; `sidecar` cuts vector RAM ~7x. `paged` keeps
  only keys and an LRU cache for datasets larger than RAM: the same two stores
  take 50 and 23 MiB once they are open.
- Both modes read the file through a page cache of up to
  `COGNIGRAPH_PAGE_CACHE_BYTES` (1 GiB by default), which fills as the store is
  read and written, up to the size of the file.
- Budgets (`COGNIGRAPH_CGQL_*`, `COGNIGRAPH_LUA_INSTRUCTION_LIMIT`) are the guardrails against
  untrusted queries. An HTTP CGQL query runs on its own thread, at most
  `COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES` at once, so long queries do not
  keep health checks and other requests waiting. It is ended by its time
  budget (nine tenths of the request timeout by default) or by its request
  going away. Plan three times that limit times
  `COGNIGRAPH_CGQL_MAX_MEMORY_BYTES` for queries and scripts at their worst.
  Two of the three are for those that run: the budget caps what a query keeps,
  what a script allocates and, counted apart, each value a script returns,
  writes or binds, and the text of an answer is written while its rows are
  still there. With the defaults, a machine with 12 CPUs would need 36 GiB for
  that. Lower one of the two where memory is short, always in a container:
  the number of CPUs is the machine's when the container has no CPU limit.
- The third is for finished answers. An answer stays in memory until its client
  has taken it, without a slot. While such answers hold as much as all slots
  together may, new queries and scripts wait. A client that takes nothing
  is disconnected after `COGNIGRAPH_REQUEST_TIMEOUT_SECS`.
- The process keeps freed memory to use it again; in the image it does not give
  it back when a load ends. What it holds after a peak is not what it needs.
- Single-node by design. HA/replication is out of scope for this phase;
  disaster recovery composes tested backend recovery, an M24 artifact bundle,
  and separately retained configuration/trust/secrets. No one component is a
  complete disaster-recovery story.

## Management console

Build the optional React console from `ui/` with Bun:

```sh
bun install --frozen-lockfile
bun run build
```

Set `COGNIGRAPH_UI_DIST` to the absolute path of `ui/dist` when starting the Rust
server. The production console calls the origin it was loaded from, preserving
the scheme, host and port. Direct page URLs and reloads use the server's SPA
fallback. The build explicitly removes the development API-port override.

The shell (`index.html`) is served `no-cache` and the content-hashed build
files `immutable`, so a browser picks up an upgrade at its next load. A
missing top-level file such as an older build's script answers 404 rather
than the shell. Every console response carries a same-origin content
security policy (no inline scripts, `frame-ancestors 'none'`),
`X-Frame-Options: DENY`, `X-Content-Type-Options: nosniff` and
`Referrer-Policy: no-referrer`; the console cannot be embedded in another
site's frame.

For the split-port development setup, start the Rust API on port 3001 with
`COGNIGRAPH_CORS_ALLOWED_ORIGINS=http://localhost:3000` (the console's origin;
without it the browser refuses the API's answers), then run
`bun run dev` from `ui/`. Bun serves the UI on its advertised localhost URL
(normally port 3000); the dev command explicitly selects API port 3001 while
keeping the browser's host and protocol. To select different ports:

```sh
# The Rust API on 38471, accepting the UI's origin:
COGNIGRAPH_HOST=127.0.0.1 COGNIGRAPH_PORT=38471 \
COGNIGRAPH_CORS_ALLOWED_ORIGINS=http://localhost:3020 cargo run -p cognigraph-server
# From ui/: UI on 3020.
COGNIGRAPH_UI_DEV_API_PORT=38471 bun --port=3020 ./index.html
```

`ui/bunfig.toml` allows Bun's HTML dev server to inline only the public
`COGNIGRAPH_UI_DEV_*` variables. Do not use this prefix for credentials or enable
unrestricted environment inlining. See [Bun's HTML environment configuration](https://bun.com/docs/bundler/html-static#inline-environment-variables).

The console verifies a protected catalog read before opening its screens.
It checks collections first; on 403 it checks the tenant catalog, which is the
permitted surface for host administrators. Either path requires a recognizable
successful response. A 401 requests login; unreachable servers, denied catalogs, server
errors or invalid responses show an unverified connection screen with Retry.
A saved session can retain an older API target. If verification fails,
**Use default server** removes that target and its token/session together before
returning to the current production origin (or explicitly configured dev port).
A fresh session on an authentication-disabled server is labelled accordingly.

JSON results in the console (Query, Lua, Graph, Construct, Operations, search
and the inspectors) show at most the first 1,000 pretty-printed lines. A
longer result says how many lines are not shown and offers **Download full
JSON**, which saves the whole response as `result.json`. Reads never return a
document's stored `embedding`, so the document inspector does not show it. To keep a large read fast end to end, bound it in CGQL with
`LIMIT` or set `COGNIGRAPH_CGQL_MAX_SOURCE_ROWS`.

Document content keeps the server's number text in the Collections screen,
the document inspector, Query results and Lua results: an integer past 2^53 such as
`9007199254740993` and a float written as `1.0` are shown as stored, and an
inspector edit sends them back unchanged, including when it resends a
top-level object because a value inside it changed. This relies on the
browser's `JSON.rawJSON` and the source text `JSON.parse` passes to a
reviver; a browser without them shows such numbers as JavaScript prints them. Other screens
(search results, Graph, Construct) show numbers as JavaScript prints
them; their raw response is the download.

The Lua screen sends the JSON of its **Parameters** field as `params`. When a
script fails, the editor marks the line, and the result shows the message with
the traceback under it.

The Graph screen shows at most 300 nodes. A traversal or **Expand from
here** that reaches more keeps the nodes already shown, adds the nearest
ones (the start vertex first, then by depth, then by path score) up to the
limit, and states how many nodes and edges it left out; the JSON view still
has the full response. Nodes are placed on rings around the start vertex,
and an expansion places only its new nodes, fanned out from the expanded
node, so nodes already shown stay where they are.

A running CGQL query shows **Cancel**. Cancel, a newer run, or leaving the
Query, search or Graph screen drops that read's request, and the server
stops the query instead of holding one of its CGQL slots until the query
ends. The editor's background validation (an `EXPLAIN` of the query after
each pause in typing) likewise drops the previous check. Requests that may
write, including Lua scripts, are never dropped by the console. Every
console request gives up after 300 seconds (a snapshot export after 30
minutes) and reports that no answer came; the server's own request timeout
(`COGNIGRAPH_REQUEST_TIMEOUT_SECS`) normally ends a request first. A write
that reports this may still have been applied.

The console checks `/health` and `/health/database` every 15 seconds, each
for at most 10 seconds, and never starts a check while the previous one is
still waiting. A server that answers `/health` is shown as reachable; if its
database ping fails (`/health/database` answers 503) the status reads
**Database unavailable** rather than offline. Only a `/health` that fails or
does not answer shows **Offline**. While offline, the Collections screen
does not request its list or search and says so, with **Check connection**
to check again at once.

In the Collections screen the inspector, and its Edit, Embed and Delete
actions, always refer to the document you selected or the one you just
created. A document created while a search is active is shown from the
server's copy even if the search does not list it; on a plain page the page
is read again, so it keeps its size. When the selected document is not in
the current view, the inspector closes rather than showing another one.

Browsers allow the console's Copy buttons (a new API token, a document key)
only on a page served over HTTPS or from localhost. On a console opened as
`http://host:port` on a network name, or when the browser refuses the
copy, the button selects the value and says to press Ctrl+C (⌘C on a Mac);
it shows **Copied** only after a real copy. Serve the console over HTTPS
for one-click copying.

The graph, query and Lua screens are fetched when first opened, as separate
files served from the same console directory. A browser still showing a
console from before a server upgrade may ask for files the server no longer
has; the screen then says it could not be loaded and offers **Reload the
console**.
