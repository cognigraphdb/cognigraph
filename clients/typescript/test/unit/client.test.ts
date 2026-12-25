import { describe, expect, test } from "bun:test";
import {
  AuthenticationError,
  BadRequestError,
  CogniGraph,
  CogniGraphError,
  ConflictError,
  ForbiddenError,
  NetworkError,
  NotFoundError,
  ProtocolError,
  ProviderNotConfiguredError,
  QueryBudgetError,
  RateLimitError,
  ServerError,
  TimeoutError,
  UnavailableError,
  UniqueViolationError,
  UnprocessableError,
} from "../../src/index.js";
import { rejects } from "../rejects.js";
import { fakeFetch } from "./fake.js";

const BASE = "http://db.test:3000/";

function client(...replies: Parameters<typeof fakeFetch>) {
  const fake = fakeFetch(...replies);
  const db = new CogniGraph({ baseUrl: BASE, token: "t0k", fetch: fake.fetch });
  return { db, calls: fake.calls, fetch: fake.fetch };
}

const ok = (json: unknown) => ({ status: 200, json });
/** A stored document as a listing returns it. */
const stored = (key: string) => ({ _id: `notes/${key}`, _key: key });

/** The error a promise rejects with; fails the test if it resolves. */
async function rejection<E>(promise: Promise<unknown>): Promise<E> {
  try {
    await promise;
  } catch (error) {
    return error as E;
  }
  throw new Error("expected the call to reject");
}

describe("requests", () => {
  test("a script is sent with its parameters, an empty object without any", async () => {
    const { db, calls } = client(ok({ result: [1, 2] }), ok({ result: 3 }));
    expect(await db.lua<number[]>("return params.list", { list: [1, 2] })).toEqual([1, 2]);
    expect(await db.lua<number>("return 3")).toBe(3);
    expect(calls.map((call) => [call.url, call.body])).toEqual([
      [`${BASE}api/lua/execute`, { script: "return params.list", params: { list: [1, 2] } }],
      [`${BASE}api/lua/execute`, { script: "return 3", params: {} }],
    ]);
  });

  test("query and mutate send CGQL with bind_vars and a bearer token", async () => {
    const { db, calls } = client(ok({ results: [{ a: 1 }], count: 1 }));
    const rows = await db.query<{ a: number }>("FOR d IN notes FILTER d.n > @n RETURN d", { n: 2 });
    expect(rows).toEqual([{ a: 1 }]);
    expect(calls[0]).toMatchObject({
      method: "POST",
      url: "http://db.test:3000/api/search/query",
      headers: { authorization: "Bearer t0k", "content-type": "application/json" },
      body: { query: "FOR d IN notes FILTER d.n > @n RETURN d", bind_vars: { n: 2 } },
    });
    await db.mutate("INSERT {} INTO notes");
    expect(calls[1]).toMatchObject({
      url: "http://db.test:3000/api/query",
      body: { query: "INSERT {} INTO notes", bind_vars: {} },
    });
  });

  test("document calls encode every key character ArangoDB allows", async () => {
    const key = "c_5(x)+,=;$!*'%:@.";
    // One body that every document helper accepts; the test is about the URLs.
    const { db, calls } = client(ok({ _id: "x/k", _key: key, collection: "x", deleted: true }));
    await db.documents.get("customers", key);
    expect(calls[0]?.url).toBe(
      `http://db.test:3000/api/documents/customers/${encodeURIComponent(key)}`,
    );
    await db.documents.create("notes", { _key: "n1", title: "x" });
    expect(calls[1]).toMatchObject({
      method: "POST",
      url: "http://db.test:3000/api/documents",
      body: { collection: "notes", _key: "n1", title: "x" },
    });
    await db.documents.update("notes", "n1", { title: "y" });
    await db.documents.replace("notes", "n1", { title: "z" });
    await db.documents.delete("notes", "n1");
    expect(calls.slice(2).map((c) => [c.method, c.url])).toEqual([
      ["PATCH", "http://db.test:3000/api/documents/notes/n1"],
      ["PUT", "http://db.test:3000/api/documents/notes/n1"],
      ["DELETE", "http://db.test:3000/api/documents/notes/n1"],
    ]);
  });

  test("a document field named collection is refused before any request", async () => {
    const { db, calls } = client(ok({}));
    (await rejects(db.documents.create("notes", { collection: "x" }))).toBeInstanceOf(TypeError);
    expect(calls).toHaveLength(0);
  });

  test("a key of . or .. or an empty one is refused before any request, naming it", async () => {
    for (const key of [".", "..", ""]) {
      const { db, calls } = client(ok({}));
      const sends = [
        () => db.documents.get("notes", key),
        () => db.documents.update("notes", key, { title: "y" }),
        () => db.documents.replace("notes", key, { title: "z" }),
        () => db.documents.delete("notes", key),
        () => db.documents.get(key, "n1"),
        () => db.indexes.drop("users", key),
      ];
      for (const send of sends) {
        const refused = await rejection<RangeError>(send());
        expect(refused).toBeInstanceOf(RangeError);
        expect(refused.message).toContain(JSON.stringify(key));
      }
      expect(calls).toHaveLength(0);
    }
  });

  test("keys that only contain dots are ordinary segments", async () => {
    const { db, calls } = client(ok({ _id: "notes/k", _key: "k", deleted: true }));
    await db.documents.get("notes", "...");
    await db.documents.delete("notes", "a..");
    expect(calls.map((c) => c.url)).toEqual([
      "http://db.test:3000/api/documents/notes/...",
      "http://db.test:3000/api/documents/notes/a..",
    ]);
  });

  test("a missing document is null, not an error; list pages with query parameters", async () => {
    const { db, calls } = client({ status: 404, json: { error: "not found" } });
    expect(await db.documents.get("notes", "gone")).toBeNull();
    const listing = client(ok({ results: [stored("a")], count: 1, next_offset: 21 }));
    expect(
      (await listing.db.documents.list("my notes", { limit: 10, offset: 20 })) as unknown,
    ).toEqual({ results: [stored("a")], count: 1, nextOffset: 21 });
    expect(listing.calls[0]?.url).toBe(
      "http://db.test:3000/api/documents?collection=my+notes&limit=10&offset=20",
    );
    expect(calls).toHaveLength(1);
  });

  test("the last page of a list has no next offset", async () => {
    const { db } = client(ok({ results: [], count: 0, next_offset: null }));
    expect((await db.documents.list("notes")).nextOffset).toBeNull();
  });

  test("a list reply without next_offset is a protocol error, not a silent last page", async () => {
    for (const reply of [
      { results: [], count: 0 },
      { results: [], count: 0, next_offset: "2" },
    ]) {
      const { db } = client(ok(reply));
      (await rejects(db.documents.list("notes"))).toBeInstanceOf(ProtocolError);
    }
  });

  test("iterate walks every page by next_offset with a bounded page size", async () => {
    const { db, calls } = client(
      ok({ results: [stored("a"), stored("b")], count: 2, next_offset: 2 }),
      ok({ results: [stored("c")], count: 1, next_offset: null }),
    );
    const keys: string[] = [];
    for await (const doc of db.documents.iterate("notes", { pageSize: 2 })) keys.push(doc._key);
    expect(keys).toEqual(["a", "b", "c"]);
    expect(calls.map((call) => call.url)).toEqual([
      "http://db.test:3000/api/documents?collection=notes&limit=2&offset=0",
      "http://db.test:3000/api/documents?collection=notes&limit=2&offset=2",
    ]);
  });

  test("iterate asks for pages of 100 by default and can start at an offset", async () => {
    const { db, calls } = client(ok({ results: [], count: 0, next_offset: null }));
    for await (const _ of db.documents.iterate("notes", { offset: 300 })) {
      throw new Error("no rows expected");
    }
    expect(calls[0]?.url).toBe(
      "http://db.test:3000/api/documents?collection=notes&limit=100&offset=300",
    );
  });

  test("iterate refuses a page size outside 1 to 1000 before any request", async () => {
    for (const pageSize of [0, 1001, 1.5, Number.NaN]) {
      const { db, calls } = client(ok({ results: [], count: 0, next_offset: null }));
      const walk = db.documents.iterate("notes", { pageSize });
      (await rejects(walk.next())).toBeInstanceOf(RangeError);
      expect(calls).toHaveLength(0);
    }
  });

  test("batch, indexes, health and the raw escape hatch", async () => {
    const index = {
      index_type: "persistent",
      fields: ["email"],
      unique: true,
      sparse: false,
      name: null,
    };
    const { db, calls } = client(
      ok({ results: [{ _key: "a" }, null], count: 2 }),
      ok({ collection: "users", index }),
      ok({ collection: "users", count: 1, indexes: [index] }),
      ok({ collection: "users", index: "email/unique", dropped: true }),
      ok({ status: "ok" }),
      ok({ results: [] }),
    );
    const results = await db.batch([
      { op: "insert", collection: "notes", doc: { _key: "a" } },
      { op: "delete", collection: "notes", key: "b" },
      { op: "upsert", collection: "notes", doc: { _key: "c", n: 1 } },
    ]);
    expect(results).toEqual([{ _key: "a" }, null]);
    expect(calls[0]?.body).toEqual({
      ops: [
        { op: "insert", collection: "notes", doc: { _key: "a" } },
        { op: "delete", collection: "notes", key: "b" },
        { op: "upsert", collection: "notes", doc: { _key: "c", n: 1 } },
      ],
    });
    await db.indexes.ensure("users", { fields: ["email"] });
    expect(calls[1]).toMatchObject({
      method: "POST",
      url: "http://db.test:3000/api/collections/users/indexes",
      body: { fields: ["email"] },
    });
    await db.indexes.list("users");
    await db.indexes.drop("users", "email/unique");
    expect(calls[3]?.url).toBe("http://db.test:3000/api/collections/users/indexes/email%2Funique");
    await db.health();
    expect(calls[4]?.url).toBe("http://db.test:3000/health");
    await db.request("GET", "/api/collections");
    expect(calls[5]?.url).toBe("http://db.test:3000/api/collections");
  });

  test("database health reports 503 instead of throwing", async () => {
    const { db } = client({ status: 503, json: { database: "disconnected", error: "ping" } });
    expect(await db.databaseHealth()).toEqual({
      ok: false,
      status: 503,
      body: { database: "disconnected", error: "ping" },
    });
  });

  test("login returns the token without changing the client; withToken derives one", async () => {
    const { fetch, calls } = client(ok({ token: "jwt", expires_in: 900 }), ok({ results: [] }));
    const anonymous = new CogniGraph({ baseUrl: BASE, fetch });
    const session = await anonymous.login("admin", "secret");
    expect(session).toEqual({ token: "jwt", expiresIn: 900 });
    expect(calls[0]?.headers.authorization).toBeUndefined();
    await anonymous.withToken(session.token).query("RETURN 1");
    expect(calls[1]?.headers.authorization).toBe("Bearer jwt");
    expect(anonymous.options.token).toBeUndefined();
  });

  test("login sends a tenant only when one is given; the server's request for one keeps its code", async () => {
    const ambiguous = {
      error:
        "Authentication error: these credentials open accounts in more than one tenant; sign in with `tenant`",
      code: "tenant_required",
    };
    const { fetch, calls } = client(
      { status: 401, json: ambiguous },
      ok({ token: "jwt-acme", expires_in: 900, tenant: "acme" }),
      ok({ token: "jwt-bravo", expires_in: 900, tenant: "bravo" }),
    );
    const anonymous = new CogniGraph({ baseUrl: BASE, fetch });
    const refused = await rejection<AuthenticationError>(anonymous.login("ann", "shared"));
    expect(refused).toBeInstanceOf(AuthenticationError);
    expect([refused.status, refused.code]).toEqual([401, "tenant_required"]);
    expect(await anonymous.login("ann", "shared", { tenant: "acme" })).toEqual({
      token: "jwt-acme",
      expiresIn: 900,
    });
    expect(await anonymous.login("ann", "shared", { tenant: "bravo" })).toEqual({
      token: "jwt-bravo",
      expiresIn: 900,
    });
    expect(calls.map((call) => call.body)).toEqual([
      { username: "ann", password: "shared" },
      { username: "ann", password: "shared", tenant: "acme" },
      { username: "ann", password: "shared", tenant: "bravo" },
    ]);
  });

  test("custom headers are sent, and an empty base path segment is not doubled", async () => {
    const fake = fakeFetch(ok({ results: [] }));
    const db = new CogniGraph({
      baseUrl: "http://db.test/prefix//",
      fetch: fake.fetch,
      headers: { "x-tenant": "acme" },
    });
    await db.query("RETURN 1");
    expect(fake.calls[0]?.url).toBe("http://db.test/prefix/api/search/query");
    expect(fake.calls[0]?.headers["x-tenant"]).toBe("acme");
  });
});

describe("errors", () => {
  const cases: [
    number,
    Record<string, unknown> | string,
    new (...a: never[]) => CogniGraphError,
  ][] = [
    [400, { error: "syntax" }, BadRequestError],
    [403, { error: "no", code: "enterprise_feature_required" }, ForbiddenError],
    [404, { error: "gone" }, NotFoundError],
    [408, "request timed out", TimeoutError],
    [409, { error: "exists" }, ConflictError],
    [409, { error: "dup", code: "unique_violation" }, UniqueViolationError],
    [422, { error: "script failed", code: "lua_script_error" }, UnprocessableError],
    [422, { error: "stopped", code: "query_budget_exceeded" }, QueryBudgetError],
    [429, { error: "slow down" }, RateLimitError],
    [500, { error: "boom" }, ServerError],
    [503, { error: "down" }, UnavailableError],
    [503, { error: "no provider", code: "provider_not_configured" }, ProviderNotConfiguredError],
  ];

  for (const [status, body, kind] of cases) {
    test(`${status} ${typeof body === "string" ? body : body.error} maps to ${kind.name}`, async () => {
      const reply = typeof body === "string" ? { status, text: body } : { status, json: body };
      const { db } = client(reply);
      const error = await db.mutate("RETURN 1").catch((e: unknown) => e);
      expect(error).toBeInstanceOf(kind);
      expect(error).toBeInstanceOf(CogniGraphError);
      const failure = error as CogniGraphError;
      expect(failure.status).toBe(status);
      expect(failure.message).toBe(typeof body === "string" ? body : String(body.error));
      expect(failure.code).toBe(typeof body === "string" ? undefined : (body.code as string));
      const permanent = typeof body !== "string" && body.code === "provider_not_configured";
      expect(failure.retryable).toBe([408, 429, 503].includes(status) && !permanent);
    });
  }

  test("a budget stop is a 422 the caller handles, not a server error", async () => {
    const { db } = client({
      status: 422,
      json: {
        error: "stopped",
        code: "query_budget_exceeded",
        budget: "time",
        limit: 10,
        unit: "ms",
      },
    });
    const error = await rejection<QueryBudgetError>(db.query("FOR d IN docs RETURN d"));
    expect(error).toBeInstanceOf(UnprocessableError);
    expect(error).not.toBeInstanceOf(ServerError);
    expect(error.body).toMatchObject({ budget: "time", limit: 10, unit: "ms" });
  });

  test("a missing provider is a 503 that retrying cannot fix", async () => {
    const { db } = client({
      status: 503,
      json: { error: "no provider", code: "provider_not_configured" },
    });
    const error = await rejection<ProviderNotConfiguredError>(db.query("RETURN 1"));
    expect(error).toBeInstanceOf(UnavailableError);
    expect(error.retryable).toBe(false);
  });

  test("a unique violation is also a conflict", async () => {
    const { db } = client({ status: 409, json: { error: "dup", code: "unique_violation" } });
    (await rejects(db.documents.create("users", { email: "a" }))).toBeInstanceOf(ConflictError);
  });

  test("Retry-After in seconds and as an HTTP date", async () => {
    const seconds = await rejection<RateLimitError>(
      client({ status: 429, json: {}, headers: { "retry-after": "2" } }).db.query("RETURN 1"),
    );
    expect(seconds.retryAfterMs).toBe(2000);
    const date = new Date(Date.now() + 5000).toUTCString();
    const dated = await rejection<UnavailableError>(
      client({ status: 503, json: {}, headers: { "retry-after": date } }).db.query("RETURN 1"),
    );
    expect(dated.retryAfterMs).toBeGreaterThan(3000);
    expect(dated.retryAfterMs).toBeLessThanOrEqual(5000);
    const junk = await rejection<UnavailableError>(
      client({ status: 503, json: {}, headers: { "retry-after": "soon" } }).db.query("RETURN 1"),
    );
    expect(junk.retryAfterMs).toBeUndefined();
  });

  test("network failures, bad success bodies and client timeouts", async () => {
    const network = await client(new TypeError("fetch failed"))
      .db.query("RETURN 1")
      .catch((e: unknown) => e);
    expect(network).toBeInstanceOf(NetworkError);
    expect((network as NetworkError).retryable).toBe(true);
    expect((network as NetworkError).status).toBe(0);

    const garbled = await client({ status: 200, text: "<html>" })
      .db.query("RETURN 1")
      .catch((e: unknown) => e);
    expect(garbled).toBeInstanceOf(ProtocolError);

    const fake = fakeFetch("hang");
    const slow = new CogniGraph({ baseUrl: BASE, fetch: fake.fetch, timeoutMs: 20 });
    const timeout = await slow.query("RETURN 1").catch((e: unknown) => e);
    expect(timeout).toBeInstanceOf(TimeoutError);
    expect((timeout as TimeoutError).status).toBe(0);
  });

  test("a caller's abort rejects with the caller's reason and is never retried", async () => {
    const fake = fakeFetch("hang");
    const db = new CogniGraph({ baseUrl: BASE, fetch: fake.fetch, retry: { attempts: 5 } });
    const controller = new AbortController();
    const pending = db.query("RETURN 1", {}, { signal: controller.signal });
    controller.abort(new Error("user navigated away"));
    (await rejects(pending)).toThrow("user navigated away");
    expect(fake.calls).toHaveLength(1);
  });
});

describe("opt-in retries", () => {
  const fast = { attempts: 3, baseMs: 1, maxMs: 5 };

  test("off by default: one attempt even for a retryable read", async () => {
    const { db, calls } = client({ status: 503, json: { error: "down" } }, ok({ results: [] }));
    (await rejects(db.query("RETURN 1"))).toBeInstanceOf(UnavailableError);
    expect(calls).toHaveLength(1);
  });

  test("reads retry 408, 429, 503 and network errors, then succeed", async () => {
    const fake = fakeFetch(
      { status: 503, json: {} },
      new TypeError("reset"),
      { status: 429, json: {}, headers: { "retry-after": "60" } },
      ok({ results: [7] }),
    );
    const db = new CogniGraph({
      baseUrl: BASE,
      fetch: fake.fetch,
      retry: { ...fast, attempts: 4 },
    });
    // Retry-After 60 s is capped by maxMs, so the test stays fast.
    expect(await db.query("RETURN 7")).toEqual([7]);
    expect(fake.calls).toHaveLength(4);
  });

  test("attempts are bounded and the last error is thrown", async () => {
    const fake = fakeFetch({ status: 503, json: { error: "down" } });
    const db = new CogniGraph({ baseUrl: BASE, fetch: fake.fetch, retry: fast });
    (await rejects(db.documents.list("notes"))).toBeInstanceOf(UnavailableError);
    expect(fake.calls).toHaveLength(3);
  });

  test("errors that are not transient are never retried", async () => {
    for (const status of [400, 403, 404, 409, 500]) {
      const fake = fakeFetch({ status, json: { error: "x" } });
      const db = new CogniGraph({ baseUrl: BASE, fetch: fake.fetch, retry: fast });
      await db.query("RETURN 1").catch(() => undefined);
      expect(fake.calls).toHaveLength(1);
    }
  });

  test("a 503 for a missing provider is not retried", async () => {
    const fake = fakeFetch(
      { status: 503, json: { error: "no provider", code: "provider_not_configured" } },
      ok({ results: [] }),
    );
    const db = new CogniGraph({ baseUrl: BASE, fetch: fake.fetch, retry: fast });
    (await rejects(db.query("RETURN 1"))).toBeInstanceOf(ProviderNotConfiguredError);
    expect(fake.calls).toHaveLength(1);
  });

  test("mutations, batches, writes and login are never retried automatically", async () => {
    const fake = fakeFetch({ status: 503, json: { error: "down" } });
    const db = new CogniGraph({ baseUrl: BASE, fetch: fake.fetch, retry: fast });
    const writes: (() => Promise<unknown>)[] = [
      () => db.mutate("INSERT {} INTO notes"),
      () => db.batch([{ op: "delete", collection: "notes", key: "a" }]),
      () => db.lua("return 1", {}, { idempotent: true }),
      () => db.documents.create("notes", {}),
      () => db.documents.update("notes", "a", {}),
      () => db.documents.replace("notes", "a", {}),
      () => db.documents.delete("notes", "a"),
      () => db.indexes.ensure("notes", { fields: ["a"] }),
      () => db.indexes.drop("notes", "a"),
      () => db.login("u", "p"),
    ];
    for (const write of writes) await write().catch(() => undefined);
    expect(fake.calls).toHaveLength(writes.length);
  });

  test("a per-call idempotent flag opts a raw request in", async () => {
    const fake = fakeFetch({ status: 503, json: {} }, ok({ fine: true }));
    const db = new CogniGraph({ baseUrl: BASE, fetch: fake.fetch, retry: fast });
    expect(await db.request<{ fine: boolean }>("PUT", "/api/x", {}, { idempotent: true })).toEqual({
      fine: true,
    });
    expect(fake.calls).toHaveLength(2);
  });

  test("invalid retry and timeout settings are refused at construction", () => {
    for (const options of [
      { retry: { attempts: 0 } },
      { retry: { attempts: 2.5 } },
      { retry: { attempts: 2, baseMs: -1 } },
      { timeoutMs: 0 },
      { timeoutMs: Number.NaN },
    ]) {
      expect(() => new CogniGraph({ baseUrl: BASE, ...options })).toThrow(RangeError);
    }
    expect(() => new CogniGraph({ baseUrl: "not a url" })).toThrow(TypeError);
  });
});
