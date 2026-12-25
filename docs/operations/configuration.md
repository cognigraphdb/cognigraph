# Configuration

CogniGraph opens Native storage directly. Set `COGNIGRAPH_NATIVE_PATH` for
persistence or leave it unset for an in-memory store.

The default build is Community. Multi-tenant storage, governance, construction,
job and artifact settings belong to the Enterprise build; Community rejects
configured multi-tenant storage, governance roots and artifact CAS. Enable the
Cargo feature or select the corresponding Docker image as described in
[build editions](running.md#build-editions).

## How values are read

The server reads its settings once, at startup. A value it cannot read stops
the start: it never falls back to the default, because for most settings the
default is the unprotected side (authentication off, no expiry, no limit).
Every refused setting is printed to stderr on its own line, beginning with
the variable's name, and the process exits with status 78 before any store is
opened or any file written.
This includes the Enterprise completion, side-view and judge settings: a
provider without its key, or an unknown provider name, stops the start the
same way.

| Kind of setting | Accepted | Refused |
|---|---|---|
| On or off | `true`, `false` | Every other spelling: `True`, `TRUE`, `1`, `yes`, `on` |
| Whole number | Plain digits, from the setting's minimum to its maximum: `0`, `600`, `1000000` | Units, signs, separators, decimals and exponents: `90d`, `5s`, `10k`, `+5`, `1_000`, `1.0`, `1e6` |
| Fraction | A number from 0 to 1: `0.7`, `1` | `nan`, `inf`, `70%`, `0,7`, anything outside the range |
| One of a list | The lower-case names given in the tables below: `paged`, `json`, `gemini` | Every other spelling: `Paged`, `JSON` |
| Text: paths, keys, model names, `COGNIGRAPH_HOST` | Taken as written, never trimmed | Bytes that are not UTF-8 |

Whitespace around an on/off, number, fraction or list value is ignored. Such
a setting that is set but empty (`COGNIGRAPH_AUTH_ENABLED=`) is refused; an
empty text setting counts as unset. A refused value longer than 40 characters
is reported by its length only, so a key pasted into the wrong variable does
not reach the log.

Zero means "off" or "unlimited" only where the tables say so. These settings
have a minimum of 1: `COGNIGRAPH_REQUEST_TIMEOUT_SECS`,
`COGNIGRAPH_HEADER_READ_TIMEOUT_SECS`, `COGNIGRAPH_MAX_CONNECTIONS`,
`COGNIGRAPH_SHUTDOWN_TIMEOUT_SECS`,
`COGNIGRAPH_JWT_TTL_SECS`, `COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES`,
`COGNIGRAPH_QUERY_CACHE_TTL_SECS`, `COGNIGRAPH_QUERY_CACHE_MAX_ENTRIES`, `COGNIGRAPH_QUERY_CACHE_MAX_BYTES`, the
two artifact byte limits and, in Enterprise, the job batch sizes and active-job
ceilings.

A `.env` file in the working directory, or the nearest one above it, is
loaded first, and the log names the file it loaded. One that cannot be read
or parsed also stops the start: the lines below the error would otherwise
be skipped without notice. On Unix the file must belong to the user running
the server (or to root) and must not be writable by its group or by others;
otherwise the start stops with a message naming the file, because the file
can sit in any directory above the working directory and another local user
could otherwise choose settings such as where documents are sent. Variables
already in the environment are never overridden. The search stops, finding
nothing, at a directory the server is not allowed to look into, such as the
container image's `/home/nonroot`.

After changing settings, confirm the control from outside, for example that
an unauthenticated request answers 401.

### Names and settings that cannot take effect

A `COGNIGRAPH_*` variable that no CogniGraph program reads also stops the
start, with the nearest name that exists:
`COGNIGRAPH_AUTH_ENABLE is not read by any CogniGraph program, so it has no
effect; did you mean COGNIGRAPH_AUTH_ENABLED?`. The prefix is compared in any
letter case, so `cognigraph_auth_enabled` is refused too. Names that other
CogniGraph programs read are accepted, because they may share the server's
environment: the CLI's `COGNIGRAPH_URL`, `COGNIGRAPH_TOKEN` and
`COGNIGRAPH_PASSWORD`, the image's `COGNIGRAPH_CONTAINER_INIT`, the build and
release tooling's names, the test harnesses' names and the console
development server's `COGNIGRAPH_UI_DEV_*`. Variables without the prefix,
such as `OPENAI_API_KEY` or `RUST_LOG`, are not checked.

A setting that cannot take effect with the rest of the configuration stops
the start the same way:

| Setting | Refused when |
|---|---|
| `COGNIGRAPH_STORAGE_MODE`, `COGNIGRAPH_VECTOR_MODE`, `COGNIGRAPH_CACHE_BYTES`, `COGNIGRAPH_PAGE_CACHE_BYTES` | Neither `COGNIGRAPH_NATIVE_PATH` nor `COGNIGRAPH_DATA_DIR` is set: the store is in memory |
| `COGNIGRAPH_CACHE_BYTES` | `COGNIGRAPH_STORAGE_MODE` is not `paged`: only paged storage keeps a document cache |
| `COGNIGRAPH_STORAGE_MODE=paged` | `COGNIGRAPH_VECTOR_MODE` is not `sidecar` (it defaults to `embedded`): paged storage keeps no vectors in the store, for one store and for tenant stores alike |
| `COGNIGRAPH_QUERY_CACHE_PATH` | `COGNIGRAPH_QUERY_CACHE_BACKEND` is `memory` |
| `COGNIGRAPH_JWT_TTL_SECS` | `COGNIGRAPH_JWT_SECRET` is not set: no sessions are issued |
| `COGNIGRAPH_NATIVE_PATH` | Enterprise, together with `COGNIGRAPH_DATA_DIR`. The container image sets `COGNIGRAPH_NATIVE_PATH`; clear it with an empty value (`-e COGNIGRAPH_NATIVE_PATH=`) when you set a data directory |
| `COGNIGRAPH_QUERY_CACHE_BACKEND=persistent` | Enterprise, with `COGNIGRAPH_DATA_DIR`: each tenant's query cache is kept in memory |
| `COGNIGRAPH_MAX_OPEN_TENANT_STORES`, `COGNIGRAPH_TENANT_STORE_IDLE_SECS` | Enterprise, without `COGNIGRAPH_DATA_DIR` |
| `COGNIGRAPH_EMBEDDING_BASE_URL`, `COGNIGRAPH_EMBEDDING_API_KEY` | `COGNIGRAPH_EMBEDDING_PROVIDER` is `gemini` or `ollama`: they apply to the OpenAI-compatible protocol only |
| `COGNIGRAPH_GEMINI_VERTEX_LOCATION` | `COGNIGRAPH_GEMINI_VERTEX_PROJECT` is not set |
| `GEMINI_API_KEY`, `GEMINI_BASE_URL` | `COGNIGRAPH_GEMINI_VERTEX_PROJECT` is set: Vertex AI authenticates with Application Default Credentials and has its own endpoints |
| The job settings, `COGNIGRAPH_ALLOW_LEGACY_PROMOTION_IMPORT`, the tenant store settings, the two artifact byte limits, and the completion, side-view and judge settings | Community: `enterprise_feature_required`, nothing in the build reads them |

An empty value counts as unset here as everywhere, so an optional variable
written as `${NAME:-}` in a compose file is not refused.

These are accepted although they change nothing in the mode shown; they are
still checked, so a feature is switched by its one on/off setting without
its tuning being removed or rewritten:

| Setting | Accepted while | Why |
|---|---|---|
| The other `COGNIGRAPH_QUERY_CACHE_*` settings | `COGNIGRAPH_QUERY_CACHE_ENABLED=false` | The cache is switched on and off with that setting alone |
| `COGNIGRAPH_JWT_SECRET`, `COGNIGRAPH_TOKEN_TTL_SECS`, `COGNIGRAPH_LOGIN_FAILURE_LIMIT` | `COGNIGRAPH_AUTH_ENABLED=false` | Authentication is switched with that setting alone; the bootstrap passwords are refused without it, because they would create accounts |
| `COGNIGRAPH_EMBEDDING_MODEL`, `COGNIGRAPH_EMBEDDING_TIMEOUT_SECS`, `COGNIGRAPH_EMBEDDING_INPUT_HINTS`, `COGNIGRAPH_EMBEDDING_DIMENSIONS`, `COGNIGRAPH_EMBEDDING_BASE_URL`, `COGNIGRAPH_EMBEDDING_API_KEY` | `COGNIGRAPH_EMBEDDING_PROVIDER=none` | Embeddings are switched with the provider alone |
| `COGNIGRAPH_ARTIFACT_MAX_EVALUATION_BYTES` | Enterprise, `COGNIGRAPH_ARTIFACT_SOURCE=disabled` | Artifact consumption is switched with the source alone; the custody limit applies in either mode |

## Configuration reference

| Variable | Default | Meaning |
|---|---|---|
| `COGNIGRAPH_HOST` / `COGNIGRAPH_PORT` | `0.0.0.0` / `3000` | Listen address. The host is an IP address, an IPv6 one in square brackets (`[::1]`); a host name is refused |
| `COGNIGRAPH_NATIVE_PATH` | unset | redb file; unset = in-memory (no durability) |
| `COGNIGRAPH_VECTOR_MODE` | `embedded` | `embedded` or `sidecar`. `sidecar` = int8 mmap vectors, ~7x less RAM |
| `COGNIGRAPH_STORAGE_MODE` | `resident` | `resident` or `paged`. `paged` = keys+LRU in RAM (requires sidecar) |
| `COGNIGRAPH_CACHE_BYTES` | 256 MiB | Paged storage only. Paged-mode document cache budget in bytes of document JSON; least recently used documents are evicted first, a document larger than the budget is not cached, `0` disables the cache. In multi-tenant mode the budget is for the whole process: each open tenant store gets `COGNIGRAPH_CACHE_BYTES / COGNIGRAPH_MAX_OPEN_TENANT_STORES` |
| `COGNIGRAPH_PAGE_CACHE_BYTES` | 1 GiB | Largest size in bytes of redb's page cache for a persistent store, in both storage modes. It fills as the store is read and written. In multi-tenant mode the budget is for the whole process, divided among open tenant stores like `COGNIGRAPH_CACHE_BYTES`; `0` leaves only redb's minimum |
| `COGNIGRAPH_AUTH_ENABLED` | `false` | `true` or `false`. Bearer tokens + RBAC |
| `COGNIGRAPH_ADMIN_PASSWORD` | unset | Bootstraps the `admin` user at startup and owns its password while set: a changed value is applied at the next start and ends the account's sessions; requires auth and `COGNIGRAPH_JWT_SECRET`; a value `.env.example` once shipped is refused |
| `COGNIGRAPH_HOST_ADMIN_PASSWORD` | unset | Separately bootstraps the control-plane-only `host-admin` user and owns its password the same way; changing it and restarting is the host-level password reset; requires auth and `COGNIGRAPH_JWT_SECRET`; a value `.env.example` once shipped is refused |
| `COGNIGRAPH_JWT_SECRET` / `COGNIGRAPH_JWT_TTL_SECS` | unset / 3600 | Enables `POST /api/auth/login` sessions. The secret signs every session, so it must be at least 32 bytes and not a value `.env.example` once shipped (generate one with `openssl rand -hex 32`); the lifetime is refused without the secret, and above 3,153,600,000 seconds (100 years) |
| `COGNIGRAPH_GOVERNANCE_ROOT_PUBLIC_KEY` | unset | M19-M26 trust anchor: canonical unpadded base64url encoding of exactly 32 Ed25519 root public-key bytes. Signed-governance mutations fail closed when absent or invalid; never configure a private key. |
| `COGNIGRAPH_ALLOW_LEGACY_PROMOTION_IMPORT` | `false` | Enterprise. Lets `POST /api/admin/import` introduce unsigned M18 promotion evidence and decisions that the store does not hold. For a disaster restore of pre-M19 history only: with it on, a tenant Admin can import a promotion chain nobody signed. Switch it off after the restore |
| `COGNIGRAPH_ARTIFACT_SOURCE` | `disabled` | M21-M23 evaluation and M26 generation source: `disabled` or `local-cas`. Context-v4/v5/v6 evaluation and M26 build are rejected while disabled. No mode dereferences a signed location or fetches over the network. |
| `COGNIGRAPH_ARTIFACT_CAS_ROOT` | unset | Required with `COGNIGRAPH_ARTIFACT_SOURCE=local-cas`: existing absolute, normal non-symlink operator-staged root containing a normal `tenants` directory. Mount read-only; CogniGraph never creates, uploads, replaces, or deletes blobs. |
| `COGNIGRAPH_ARTIFACT_MAX_EVALUATION_BYTES` | 1073741824 (1 GiB) | Positive maximum cumulative declared lengths charged for actual M21-M23 verification and M26 generation-build reads after safe digest+length reuse. This variable is not a peak-memory, CPU, or elapsed-time limit. M21-M23 durable verification separately enforces 10,000 entries, 4,096 unique digest+length pairs, and a fixed 300-second operation deadline. M26 narrows its synchronous build to one at-most-64-MiB canonical prepared corpus plus its generation bounds and is canceled by the configured HTTP request timeout; there is no separate M26 300-second deadline. M22 pins corpus/candidate/graph derivation caps, and M23 additionally pins raw-document and preparation caps. |
| `COGNIGRAPH_ARTIFACT_MAX_CUSTODY_BYTES` | 2147483648 (2 GiB) | Positive maximum distinct bytes projected into one M24 evidence recovery plan. A plan may union at most 8,192 unique candidate/baseline blobs. The offline CLI separately enforces its selected copy/verification bound. |
| `COGNIGRAPH_TOKEN_TTL_SECS` | 0 (never) | Default expiry for new API tokens, at most 3,153,600,000 seconds (100 years) |
| `COGNIGRAPH_LOGIN_FAILURE_LIMIT` | 5 | Failed sign-ins of one username from one client address within 15 minutes before the next sign-in for that name from that address is refused with 429 and a `Retry-After`, without checking the password; one address may fail four times as often across names. A success clears that name's failures from that address. `0` switches the throttle off. The address is the connection's peer: behind a reverse proxy every client shares the proxy's address, so raise the limit or set `0` there and throttle sign-ins at the proxy |
| `COGNIGRAPH_JOB_INGEST_BATCH_SIZE` | 25 | Chunks per durable `construct.ingest` checkpoint; lower values reduce replay after interruption at the cost of more transactions |
| `COGNIGRAPH_JOB_MODEL_BATCH_SIZE` | 1 | Documents per durable checkpoint of the model-bound kinds, `construct.draft` and `sideviews.generate`, frozen into each job at submission. Pause, cancellation, suspension and shutdown are observed between batches, so the default stops a job within one document's model calls; a larger value saves checkpoint writes and lengthens that wait. At least 1 |
| `COGNIGRAPH_TENANT_DRAIN_TIMEOUT_SECS` | 30 | How long tenant suspension and deletion wait for the tenant's running job step to checkpoint. They wait outside the lock every request's admission takes, so other tenants are served meanwhile. A suspension returns after it either way; a deletion answers 409 and stays marked, to be finished by retrying it. At least 1 |
| `COGNIGRAPH_JOB_MAX_ACTIVE_TOTAL` | 1000 | Process-wide admission ceiling for nonterminal durable jobs (`queued`, `running`, and `cancel_requested`) |
| `COGNIGRAPH_JOB_MAX_ACTIVE_PER_TENANT` | 100 | Host ceiling for one tenant incarnation; a tenant `max_active_jobs` quota may lower but not raise it |
| `COGNIGRAPH_JOB_RETENTION_SECS` | 2592000 (30 days) | Default terminal-job age used when `POST /api/admin/jobs/archive` omits `before_ms`; it does not start an automatic purge |
| `COGNIGRAPH_JOB_ARCHIVE_BATCH_SIZE` | 100 | Default terminal records processed by one archive request; operator requests are capped at 1000 |
| `COGNIGRAPH_CGQL_MUTATIONS_ENABLED` | `false` | Mounts read-write `POST /api/query` |
| `COGNIGRAPH_CGQL_MAX_SOURCE_ROWS` | 0 (off) | Per-query cap on rows read from sources, for HTTP CGQL and Lua `graph.query()` |
| `COGNIGRAPH_CGQL_TIME_BUDGET_MS` | nine tenths of the request timeout (27000) | Per-query wall-clock budget, counted from when the query starts to run, but not past 95 % of the request timeout after a [wait](../reference/cgql.md#concurrency-and-cancellation), unless the budget is longer than that itself; Lua shares it across the whole script. The margin lets the query's typed 422 arrive before the request timeout's 408. 0 = unlimited; the request timeout still cancels the query |
| `COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES` | the number of CPUs | HTTP CGQL queries and Lua scripts that execute at once, counted together, each on its own thread off the async workers. The queries a script runs belong to the script. Further queries and scripts wait for a slot, at most nine tenths of the request timeout, and then get 429; so do new ones while clients have yet to take answers that hold this number times `COGNIGRAPH_CGQL_MAX_MEMORY_BYTES`. At least 1: there is no unlimited, and zero is refused |
| `COGNIGRAPH_CGQL_MAX_INTERMEDIATE_ROWS` | 100000000 | Per-query cap on rows produced by `FOR` and read by `COLLECT` and `SORT`. 0 = unlimited |
| `COGNIGRAPH_CGQL_MAX_MEMORY_BYTES` | 1073741824 (1 GiB) | Per-query cap on the estimated memory of what a query builds and keeps, the memory a Lua script may allocate, and what each value may weigh that it returns, writes or binds. Together, queries, scripts and the answers that are being sent can hold about three times this times `COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES` ([capacity notes](running.md#capacity-notes)). 0 = unlimited |
| `COGNIGRAPH_LUA_INSTRUCTION_LIMIT` | 1000000000 | Lua instructions one script may run, so that an endless loop ends before the time budget. The default is one second of a tight loop on a current server CPU and up to eight seconds of a script that builds tables or text; sorting 100,000 rows by a field takes about a hundredth of it. 0 = unlimited; the time budget and the request timeout still stop the script |
| `COGNIGRAPH_QUERY_CACHE_ENABLED` | `false` | Semantic query cache (`COGNIGRAPH_QUERY_CACHE_*` tunables) |
| `COGNIGRAPH_QUERY_CACHE_BACKEND` / `COGNIGRAPH_QUERY_CACHE_PATH` | `memory` / unset | `memory` or `persistent`. `persistent` requires the path, a redb file, and makes cached embeddings survive restarts (results stay in-memory). The path is refused with `memory`, and `persistent` with `COGNIGRAPH_DATA_DIR` |
| `COGNIGRAPH_EMBEDDING_PROVIDER` | `none` | `none`, `openai`, `ollama` or `gemini`, with the provider's keys. An unknown name is refused; it used to disable semantic search with a warning. Measured 2026-09-23 on five languages, `gemini` with `gemini-embedding-2` retrieved best; with `openai` use `COGNIGRAPH_EMBEDDING_MODEL=text-embedding-3-large` ([benchmark](../research/benchmarks/embedding-recall-2026-09-23.md)). Every embedding and completion provider call is retried twice on 408, 429, a transient 5xx, a timeout or a refused connection, waiting for `Retry-After` when the provider sends one of at most 30 seconds (a longer one returns the error at once) and otherwise for a jittered backoff of 0.5 then 1 second |
| `COGNIGRAPH_COMPLETION_PROVIDER` | inferred | `openai` or `gemini`; unset selects a nonblank OpenAI key first, then Gemini (a Gemini key or `COGNIGRAPH_GEMINI_VERTEX_PROJECT`). No key and no explicit provider disables the optional lane. Invalid explicit settings fail startup. |
| `COGNIGRAPH_COMPLETION_MODEL` | `gpt-5.6-luna` / `gemini-3.8-flash` | Main provider's model for directed construction, drafting, proposal, answer evaluation, and fallback review. Luna uses the selected `reasoning_effort: low` baseline wherever it is resolved; other OpenAI model overrides keep their provider defaults. |
| `COGNIGRAPH_SIDEVIEWS_PROVIDER` | inherits main provider | Optional separate `openai` / `gemini` lane; an explicit provider uses its own default model unless `COGNIGRAPH_SIDEVIEWS_MODEL` is set. |
| `COGNIGRAPH_SIDEVIEWS_MODEL` | inherits main model | Overrides the inherited model, or the explicitly selected side-view provider's default. Invalid configuration fails startup. |
| `OPENAI_API_KEY` / `GEMINI_API_KEY` | unset | Each selected completion lane needs its provider's nonblank key, except Gemini on Vertex AI. `COGNIGRAPH_EMBEDDING_PROVIDER=gemini` needs the Gemini key or `COGNIGRAPH_GEMINI_VERTEX_PROJECT`; with neither the start stops, naming `GEMINI_API_KEY` |
| `OPENAI_BASE_URL` | `https://api.openai.com/v1` | OpenAI endpoint base for every OpenAI call the server makes: completions, side-view lanes, both dedicated judges, and embeddings when `COGNIGRAPH_EMBEDDING_PROVIDER=openai` unless `COGNIGRAPH_EMBEDDING_BASE_URL` is set. Without that setting a proxy set here for completions receives the document text sent for embedding too. Absolute HTTP(S), without query or fragment; whitespace and trailing slashes are normalized |
| `GEMINI_BASE_URL` | `https://generativelanguage.googleapis.com/v1beta` | Gemini endpoint base for completions and side-view lanes only. Gemini embeddings always go to the public endpoint above, even when this points at a gateway. Absolute HTTP(S), without query or fragment; whitespace and trailing slashes are normalized |
| `COGNIGRAPH_GEMINI_VERTEX_PROJECT` | unset | Google Cloud project that turns on Vertex AI for the `gemini` embedding provider and every Gemini completion lane, authenticated with Application Default Credentials: the file named by `GOOGLE_APPLICATION_CREDENTIALS`, the gcloud ADC file, or the metadata server, in that order. The start reads the credentials and obtains one token, and stops if it cannot; a Gemini key or `GEMINI_BASE_URL` set as well stops it too. See [Gemini on Vertex AI](gemini-vertex.md) |
| `COGNIGRAPH_GEMINI_VERTEX_LOCATION` | `global` | Vertex AI location; a region such as `us-central1` uses its regional endpoint. Lower-case letters, digits and hyphens |
| `COGNIGRAPH_JUDGE_MODEL` | unset | Dedicated OpenAI review-judge model for `/api/construct/review`, independent of the main provider/model; uses `OPENAI_API_KEY` and `OPENAI_BASE_URL`. Unset/blank falls back to completion. A nonempty model requires a nonempty OpenAI key; invalid selected judge configuration fails startup before storage opens |
| `COGNIGRAPH_JUDGE_PARTNER_MODEL` | unset | Dedicated OpenAI agreement-lane (Lane A+) partner with the same key/base validation. Unset/blank = A+ degrades to queue; explicit model without a nonempty key fails startup. Review-policy qualification and exact pair matching remain required |
| `COGNIGRAPH_DATA_DIR` | unset | Multi-tenant mode: per-tenant stores at `<dir>/<tenant>.redb`, control store (auth + tenant records) at `<dir>/_control.redb`. Refused together with `COGNIGRAPH_NATIVE_PATH`; with the container image, which sets that path, clear it with an empty value |
| `COGNIGRAPH_MAX_OPEN_TENANT_STORES` | 64 | Enterprise, multi-tenant mode. Most tenant stores open at once, at least 1. A request for a tenant whose store is closed opens it, closing the least recently used store that no request is using; when every open store is in use the request answers 429 with `Retry-After`. Also divides `COGNIGRAPH_CACHE_BYTES`, `COGNIGRAPH_PAGE_CACHE_BYTES`, `COGNIGRAPH_QUERY_CACHE_MAX_ENTRIES` and `COGNIGRAPH_QUERY_CACHE_MAX_BYTES` among the stores |
| `COGNIGRAPH_TENANT_STORE_IDLE_SECS` | 300 | Enterprise, multi-tenant mode. A tenant store unused for this many seconds is closed and reopened on the next request; `0` keeps stores open until the cap needs the room |
| `COGNIGRAPH_RATE_LIMIT_PER_MINUTE` | 0 (off) | Requests a minute per client address before the rest of the minute answers 429. The address is the connection's peer, an IPv6 one by its /64 and an IPv4-mapped one as IPv4: behind a reverse proxy every client shares the proxy's address, so limit per client at the proxy and leave this off, or set it as a ceiling for the whole proxy. At most 100,000 addresses are tracked in a minute; past that a new address is refused until the minute turns. `GET /health`, `/health/database`, `/health/jobs`, `/health/promotions` and `/metrics` are not counted |
| `COGNIGRAPH_CORS_ALLOWED_ORIGINS` | unset (same origin only) | Other origins a browser page may call the API from, comma-separated, each as scheme, host and optional port (`https://app.example.com`, `http://localhost:3000`), or `*` alone for any origin. Unset, the server sends no CORS header, so only pages it serves itself, such as the embedded console, can read its answers. Entries are compared exactly as a browser sends its `Origin`: a different port or scheme is another origin. Credentials are not allowed cross-origin; send the token in the `Authorization` header. An entry with a path, query or user name, or `*` mixed with origins, stops the start |
| `COGNIGRAPH_REQUEST_TIMEOUT_SECS` | 30 | Request deadline (408 past it, also while a search, traversal, listing or export is still reading the store; the read finishes on its own thread). A client that takes nothing of its answer for as long is disconnected, so that the answer does not stay in memory. Over HTTP/2 only that answer is ended, within twice the time, and the connection when a ping is not answered in ten times the time. One that reads slowly is not, unless the value is only a few seconds: what a client reads becomes visible in steps of up to some hundred KiB. At least 1 |
| `COGNIGRAPH_HEADER_READ_TIMEOUT_SECS` | 30 | Seconds a connection has to deliver a complete request head, counted from the connection's start for its first request and, on HTTP/1, from the end of the previous response for each later one; past it the connection is closed without a response. An idle kept-alive HTTP/1 connection is closed after the same time. At least 1 |
| `COGNIGRAPH_MAX_CONNECTIONS` | 4096 | Open client connections at most. Past it the server stops accepting until a connection closes; new clients wait in the operating system's listen backlog. Keep it below the process's file-descriptor limit. At least 1 |
| `COGNIGRAPH_SHUTDOWN_TIMEOUT_SECS` | 25 | On SIGTERM or SIGINT the server stops accepting, lets in-flight requests finish and, in Enterprise, waits for running job steps to checkpoint, both at once; it exits when they are done or after this many seconds, abandoning what is still running. Set it below the orchestrator's stop grace period (Kubernetes and the Helm chart: 30 s; `docker stop`: 10 s unless `--time` or `stop_grace_period` says otherwise). At least 1 |
| `COGNIGRAPH_LOG_FORMAT` | `text` (`json` in the container image) | `text` or `json`; `json` for log shippers |
| `RUST_LOG` | unset | Log filter in `tracing` directive syntax; the server adds `cognigraph=info` to it. `RUST_LOG=tower_http=info` adds a line per request ([Running](running.md)) |
| `COGNIGRAPH_UI_DIST` | unset | Directory with the built console (`ui/dist`). When set, the server serves it with an SPA fallback: real files win, a missing top-level file answers 404, any other non-`/api` path answers `index.html` so the console's path URLs deep-link. Unknown `/api` paths stay JSON 404. Cache and security headers: see [Running](running.md). Unset = API-only. |

Production baseline: `COGNIGRAPH_AUTH_ENABLED=true`, separate
`COGNIGRAPH_ADMIN_PASSWORD` and `COGNIGRAPH_HOST_ADMIN_PASSWORD` secrets set,
`COGNIGRAPH_JWT_SECRET` set, budgets on
(`COGNIGRAPH_CGQL_MAX_SOURCE_ROWS`; the CGQL time, intermediate-row and memory budgets and the Lua instruction limit are on by default),
a per-client rate limit at your reverse proxy (or `COGNIGRAPH_RATE_LIMIT_PER_MINUTE` when clients
connect directly), `COGNIGRAPH_LOG_FORMAT=json`. TLS terminates at your
reverse proxy. An M19-M26 governed deployment also requires one externally
managed `COGNIGRAPH_GOVERNANCE_ROOT_PUBLIC_KEY`; graph-only and historical
M18 deployments may leave it unset, but no signed-governance mutation will
then be accepted. M21-M23 and M26 additionally require an operator-staged read-only
local CAS; leave `COGNIGRAPH_ARTIFACT_SOURCE=disabled` when verified
consumption and derivation are not in use.

## Variables other programs read

These are read by the container start-up and by the CLI, not by the server
itself, and may share its environment.

| Variable | Read by | Meaning |
|---|---|---|
| `COGNIGRAPH_CONTAINER_INIT` | Container image | Set to `1` by the image. When the process starts as root with it set, start-up requires the Railway volume (`RAILWAY_VOLUME_MOUNT_PATH=/data` and `COGNIGRAPH_NATIVE_PATH=/data/native/cognigraph.redb`), creates the private `/data/native` directory once, then drops to user 10001 before the server starts. Ignored when not root |
| `RAILWAY_VOLUME_MOUNT_PATH` | Container image | The volume mount Railway reports; checked only by the root start-up above |
| `COGNIGRAPH_URL` / `COGNIGRAPH_TOKEN` | CLI | Server address and API token when `--url` / `--token-file` / `--token` are not given; without a URL the CLI uses `http://127.0.0.1:$COGNIGRAPH_PORT` (3000 when unset) ([CLI](cli.md)) |
| `COGNIGRAPH_PASSWORD` | CLI | Password for `login`, `user create`, `user password` and the first tenant Admin; without it the CLI reads one line from standard input |
| `COGNIGRAPH_CLI_TIMEOUT_SECS` | CLI | Total time limit of one CLI request when `--timeout` is not given; `0` or unset means none |

## Provider and cache details

| Variable | Default | Meaning |
|---|---|---|
| `COGNIGRAPH_EMBEDDING_MODEL` | Provider default | Model name override |
| `COGNIGRAPH_EMBEDDING_TIMEOUT_SECS` | `120` | How long one request to the embedding provider may take, connection included, from 1 to 3600 seconds. Each retry gets the whole limit again. Raise it for a large local model that embeds a 32-text batch slowly; a request that runs out of time is logged as `… embeddings request timed out after …`, not as a connection failure |
| `COGNIGRAPH_EMBEDDING_INPUT_HINTS` | `false` | `true` marks each text as a search query or a stored document, the way models trained for asymmetric retrieval expect: `gemini-embedding-2` gets the prefixes `task: search result \| query: ` and `title: none \| text: `, earlier Gemini models the task types `RETRIEVAL_QUERY` and `RETRIEVAL_DOCUMENT`, and Qwen3 embeddings (`qwen3-embedding` on Ollama, `Qwen/Qwen3-Embedding-*` behind an OpenAI-compatible server) an instruction on queries only. Other models get the text unchanged. Search queries are queries; texts sent to `/api/documents/embed` and generated side-view questions are documents. Vectors stored with one setting do not match queries embedded with the other, so after changing it re-embed every collection this provider filled (documents, chunks and side views). Cached query vectors need no clearing: the query cache keys them on the model and how it marks a query, so a query embedded under the other setting is embedded again |
| `COGNIGRAPH_EMBEDDING_DIMENSIONS` | unset | The vector size requested from an embedding model that can return reduced sizes, a whole number of at least 1: sent as `dimensions` to `openai` (and an OpenAI-compatible endpoint) and as `outputDimensionality` to `gemini`, on queries and documents alike. Unset, each model returns its own size. `ollama` cannot honour it and refuses to start. An answer of any other length is refused, so a model that ignores the request fails on its first embedding instead of storing vectors of its default size. Smaller vectors use less memory and usually retrieve somewhat worse; vectors of one size do not match queries of another, so after changing it re-embed every collection this provider filled |
| `COGNIGRAPH_EMBEDDING_BASE_URL` | unset | Own endpoint for `COGNIGRAPH_EMBEDDING_PROVIDER=openai`, such as a local Text Embeddings Inference or vLLM server (`http://127.0.0.1:8081/v1`). Absolute HTTP(S), without query or fragment; a trailing slash is ignored. When set, embeddings no longer use `OPENAI_BASE_URL`, and `OPENAI_API_KEY` is never sent there; completions keep their own endpoint. Set `COGNIGRAPH_EMBEDDING_MODEL` to the model the server serves; see [embeddings from a local sidecar](embedding-sidecar.md) |
| `COGNIGRAPH_EMBEDDING_API_KEY` | unset | Bearer key for embeddings only. With `COGNIGRAPH_EMBEDDING_BASE_URL` it is the only key sent, and without it no `Authorization` header is sent, as a local server usually expects; without that setting it replaces `OPENAI_API_KEY` for embeddings at `OPENAI_BASE_URL`. `COGNIGRAPH_EMBEDDING_PROVIDER=openai` with neither key nor endpoint stops the start, naming `OPENAI_API_KEY` |
| `OLLAMA_BASE_URL` | `http://localhost:11434` | Ollama server URL for embeddings when `COGNIGRAPH_EMBEDDING_PROVIDER=ollama`; a trailing slash is ignored. Ollama is not a completion provider |
| `COGNIGRAPH_QUERY_CACHE_TTL_SECS` | `900` | Time-to-live for cache entries, at least 1 |
| `COGNIGRAPH_QUERY_CACHE_MAX_ENTRIES` | `1000` | Most cached result lists, and most cached query embeddings (in memory and, with the persistent backend, in its file, where the oldest written are removed first, also when the file is opened with a lower limit), from 1 to 100000. Nothing is reserved up front. In multi-tenant mode it is shared among open tenant stores (at least 1 entry each) |
| `COGNIGRAPH_QUERY_CACHE_MAX_BYTES` | 128 MiB | Byte budget of the cached result lists (rows, route metadata, keys and query vectors, estimated in memory), at least 1. The least recently used lists are evicted to make room, and a list larger than the whole budget is not cached. In multi-tenant mode it is shared among open tenant stores like `COGNIGRAPH_QUERY_CACHE_MAX_ENTRIES` |
| `COGNIGRAPH_QUERY_CACHE_SIMILARITY_FLOOR` | `0.7` | Minimum similarity for cache influence, from 0 to 1 |
| `COGNIGRAPH_QUERY_CACHE_STRONG_THRESHOLD` | `0.97` | Similarity for direct return (fast path), from 0 to 1 |
