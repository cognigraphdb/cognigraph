# @cognigraph/client

Typed HTTP client for [CogniGraph](https://github.com/cognigraphdb/cognigraph)
for Bun and Node 20.3+. Zero runtime dependencies: it uses the platform
`fetch`. Compiled ESM with type declarations; no bundler needed.

```ts
import { CogniGraph, UniqueViolationError } from "@cognigraph/client";

const anonymous = new CogniGraph({ baseUrl: "http://127.0.0.1:3000", retry: { attempts: 3 } });
const db = anonymous.withToken((await anonymous.login("admin", process.env.PASSWORD!)).token);

await db.indexes.ensure("users", { fields: ["email"] });
try {
  await db.documents.create("users", { _key: "ana", email: "ana@example.test" });
} catch (error) {
  if (error instanceof UniqueViolationError) console.log("email taken");
  else throw error;
}
const page = await db.query<{ _key: string }>(
  "FOR u IN users SORT u._key LIMIT @offset, @count RETURN u",
  { offset: 0, count: 20 },
);
```

A complete runnable example is [docs/examples/typescript-client.ts](../../docs/examples/typescript-client.ts).

## API

| Call | Route | Retried when `retry` is set |
|---|---|---|
| `login(username, password, { tenant }?)` → `{ token, expiresIn }`; `tenant` picks the account when the password opens one of this name in several tenants (otherwise 401 with `code: "tenant_required"`) | `POST /api/auth/login` | no |
| `withToken(token)` → new client | — | — |
| `query<T>(cgql, bindVars?)` → `T[]` | `POST /api/search/query` (read-only) | yes |
| `mutate<T>(cgql, bindVars?)` → `T[]` | `POST /api/query` | no |
| `lua<T>(script, params?)` → what the script returned; it reads `params`, any JSON value, as a global | `POST /api/lua/execute` | no |
| `batch(ops)` → results | `POST /api/batch`, all-or-nothing, at most 10,000 operations | no |
| `documents.get(collection, key)` → document or `null` | `GET /api/documents/{c}/{k}` | yes |
| `documents.list(collection, { limit, offset })` → `{ results, count, nextOffset }`: one page, 100 documents when `limit` is omitted, at most 1000; `nextOffset` is `null` on the last page, and otherwise `offset` plus the rows of a nonempty page: any other value is a `ProtocolError`, and so is a page with a row that is not a document with a string `_id` and `_key` | `GET /api/documents` | yes |
| `documents.iterate(collection, { pageSize, offset })` → async iterator over every document, fetching pages of `pageSize` (default 100, at most 1000) | `GET /api/documents`, one request per page | yes |
| `documents.create(collection, doc)` | `POST /api/documents` | no |
| `documents.update` / `replace` / `delete` | `PATCH` / `PUT` / `DELETE /api/documents/{c}/{k}` | no |
| `indexes.list` / `ensure` / `drop` | `/api/collections/{c}/indexes` | list only |
| `health()`, `databaseHealth()` → `{ ok, status, body }` | `/health`, `/health/database` | yes |
| `request(method, path, body?, { idempotent })` | any route | only with `idempotent: true` |

`databaseHealth()` reports a 503 as `ok: false` instead of throwing, with
the JSON body, the text of a proxy page, or `null` for an empty body.

Collection names and keys are percent-encoded, so every key character
ArangoDB allows round-trips. Where a collection name, key or index name goes
into the URL path (`documents.get`, `update`, `replace`, `delete` and the
`indexes` calls), `.`, `..` or the empty string is refused with a
`RangeError` before any request: URLs drop or merge such a path segment
whatever its encoding, so the request would reach another resource; address
those documents with CGQL. Calls that send the name in the body or the query
string pass it on as it is: the server answers an empty collection name with
400 from `documents.create`, `batch` and a `@@collection` bind value, and with
404 from `documents.list`, since no collection has that name. A document
field named `collection` is refused
by `documents.create` because the API reserves that name; use a CGQL `INSERT`
for such documents. Every call accepts `{ signal, timeoutMs }`.

Always pass values as bind variables, including `LIMIT @offset, @count`.
Never splice them into CGQL text.

## Errors

Every failure is a `CogniGraphError` with `status` (0 when no response
arrived), the server's `message` and `code`, the parsed `body`, `retryable`
and `retryAfterMs`, except that aborting a call through its `signal` rejects
with the signal's reason, at any point of the call, and is never retried.

| Class | When | `retryable` |
|---|---|---|
| `BadRequestError` | 400: CGQL or Lua syntax, validation, malformed input | no |
| `AuthenticationError` | 401 | no |
| `ForbiddenError` | 403; `code` may be `enterprise_feature_required` | no |
| `NotFoundError` | 404 (except `documents.get`, which returns `null`) | no |
| `ConflictError` / `UniqueViolationError` | 409; the latter for `code: "unique_violation"` | no |
| `UnprocessableError` | 422: a Lua script error or limit (`code` `lua_script_error` or `lua_limit_exceeded`) ; `body` has the `line`, a `traceback` and the `data` that the script raised | no |
| `QueryBudgetError` | 422 with `code: "query_budget_exceeded"`: a CGQL execution budget stopped `query` or `mutate`; `body` carries `budget`, `limit` and `unit`. An `UnprocessableError`; the same request stops the same way | no |
| `TimeoutError` | 408, or no complete response within `timeoutMs`, headers and body (status 0) | yes |
| `RateLimitError` | 429, with `retryAfterMs` from `Retry-After` | yes |
| `ServerError` | 500 and other 5xx not listed here | no |
| `BadGatewayError` | 502, usually from a proxy in front of the server; a `ServerError` | yes |
| `UnavailableError` | 503 | yes |
| `ProviderNotConfiguredError` | 503 with `code: "provider_not_configured"`: the server runs without the provider the call needs, so a retry cannot help until it is configured. An `UnavailableError` | no |
| `GatewayTimeoutError` | 504, usually from a proxy; a `ServerError` | yes |
| `NetworkError` | connection refused or DNS failure, or a reset before or during the body (status 0) | yes |
| `ProtocolError` | a success status whose body is not the documented JSON: not JSON, empty, or without a field the helper returns, such as a login `token` or a created or listed document's `_key` (a document's own fields are not checked) | no |

## Retries

Off by default. `retry: { attempts, baseMs = 200, maxMs = 5000 }` retries
retryable failures (408, 429, 502, 503 other than `provider_not_configured`, 504 and network errors) of reads
(`query`, document reads, index listing, health, and `request` with
`idempotent: true`) with full-jitter exponential backoff.
It never waits less than the server's `Retry-After` and never more than
`maxMs`. Mutations, scripts, batches, document writes, index changes and login are
never retried automatically, even with `idempotent: true` in their call
options (that flag is for `request` only): a timed-out write may still have
committed. For
those, catch the typed error and decide, for example by re-reading the
document or using an idempotent `UPSERT`. A caller's `AbortSignal` stops a
call and its retries at once.

## In a browser

Bun and Node are not subject to CORS. A browser page served from another
origin than the server can call it only if the server lists that origin in
`COGNIGRAPH_CORS_ALLOWED_ORIGINS` (scheme, host and port, comma-separated, or
`*`); by default the server answers only its own origin, which the embedded
console uses.

## Development

```sh
bun install --frozen-lockfile
bun run check          # bun lint, bun fmt --check, bun check
bun test test/unit
bun run build          # dist/ with .d.ts
CG_CLIENT_SERVER_BIN=../../target/release/cognigraph-server bun test test/live
```

The live tests start a disposable server, cover every call against it, run
the compiled package under Node and run the documentation example.
`task client`, run from the repository root, runs all of it and is part of CI.

## License

FSL-1.1-Apache-2.0, like the Community server. Publishing to npm is a
separate step and has not happened yet.
