/** The client against a real server over real HTTP. */
import { afterAll, beforeAll, expect, test } from "bun:test";
import { join } from "node:path";
import {
  AuthenticationError,
  BadRequestError,
  CogniGraph,
  ConflictError,
  ForbiddenError,
  NotFoundError,
  ProviderNotConfiguredError,
  UniqueViolationError,
  UnprocessableError,
} from "../../src/index.js";
import { rejects } from "../rejects.js";
import { type LiveServer, PASSWORD, startServer } from "./server.js";

let server: LiveServer;
let db: CogniGraph;
const ROOT = join(import.meta.dir, "../..");

beforeAll(async () => {
  server = await startServer();
  const anonymous = new CogniGraph({ baseUrl: server.baseUrl });
  db = anonymous.withToken((await anonymous.login("admin", PASSWORD)).token);
});

afterAll(async () => {
  await server?.stop();
});

test("health, database readiness and identity", async () => {
  const health = await db.health();
  expect(["community", "enterprise"]).toContain(health.edition as string);
  expect(await db.databaseHealth()).toMatchObject({ ok: true, status: 200 });
});

test("bad credentials and a bad token are authentication errors", async () => {
  const anonymous = new CogniGraph({ baseUrl: server.baseUrl });
  (await rejects(anonymous.login("admin", "wrong"))).toBeInstanceOf(AuthenticationError);
  (await rejects(anonymous.withToken("not-a-token").query("RETURN 1"))).toBeInstanceOf(
    AuthenticationError,
  );
});

test("a sign-in names its tenant: the account's own opens, another tenant's does not", async () => {
  const anonymous = new CogniGraph({ baseUrl: server.baseUrl });
  const session = await anonymous.login("admin", PASSWORD, { tenant: "default" });
  expect(session.token.length).toBeGreaterThan(0);
  let refused: unknown;
  try {
    await anonymous.login("admin", PASSWORD, { tenant: "elsewhere" });
  } catch (error) {
    refused = error;
  }
  expect(refused).toBeInstanceOf(AuthenticationError);
});

test("document CRUD with every key punctuation class, and a missing document is null", async () => {
  const key = "c_5(x)+,=;$!*'%:@.";
  const created = await db.documents.create("client_docs", { _key: key, title: "one", n: 1 });
  expect(created._key).toBe(key);
  const stored = await db.documents.get<{ title: string; n: number }>("client_docs", key);
  expect(stored).toMatchObject({ _key: key, _id: `client_docs/${key}`, title: "one", n: 1 });
  await db.documents.update("client_docs", key, { title: "two" });
  expect((await db.documents.get("client_docs", key))?.title).toBe("two");
  await db.documents.replace("client_docs", key, { only: true });
  const replaced = await db.documents.get("client_docs", key);
  expect(replaced?.only).toBe(true);
  expect(replaced?.title).toBeUndefined();
  expect((await db.documents.delete("client_docs", key)).deleted).toBe(true);
  expect(await db.documents.get("client_docs", key)).toBeNull();
});

test("list pages and CGQL LIMIT binds page the same rows", async () => {
  for (const n of [1, 2, 3, 4, 5]) await db.documents.create("client_pages", { _key: `p${n}`, n });
  const page = await db.documents.list("client_pages", { limit: 2, offset: 1 });
  expect(page.results).toHaveLength(2);
  expect(page.nextOffset).toBe(3);
  expect((await db.documents.list("client_pages", { offset: 3 })).nextOffset).toBeNull();
  const walked: string[] = [];
  for await (const doc of db.documents.iterate("client_pages", { pageSize: 2 }))
    walked.push(doc._key);
  expect(walked.sort()).toEqual(["p1", "p2", "p3", "p4", "p5"]);
  const keys = await db.query<string>(
    "FOR d IN client_pages SORT d.n LIMIT @offset, @count RETURN d._key",
    { offset: 1, count: 2 },
  );
  expect(keys).toEqual(["p2", "p3"]);
});

test("unique constraints: declare, enforce on documents and CGQL, list and drop", async () => {
  await db.indexes.ensure("client_users", { fields: ["email"] });
  expect((await db.indexes.list("client_users")).map((i) => [i.fields, i.unique])).toEqual([
    [["email"], true],
  ]);
  await db.documents.create("client_users", { _key: "a", email: "a@example.test" });
  const duplicate = await db.documents
    .create("client_users", { _key: "b", email: "a@example.test" })
    .catch((e: unknown) => e);
  expect(duplicate).toBeInstanceOf(UniqueViolationError);
  expect(duplicate).toBeInstanceOf(ConflictError);
  expect((duplicate as UniqueViolationError).code).toBe("unique_violation");
  (
    await rejects(
      db.mutate("INSERT { _key: @k, email: @e } INTO client_users", {
        k: "c",
        e: "a@example.test",
      }),
    )
  ).toBeInstanceOf(UniqueViolationError);
  const dropped = await db.indexes.drop("client_users", "email_unique");
  expect(dropped.dropped).toBe(true);
  await db.documents.create("client_users", { _key: "b", email: "a@example.test" });
});

test("a script runs with its parameters, and its error says where it failed", async () => {
  const params = { list: [1, 2, 3], none: null };
  expect(await db.lua<typeof params>("return params", params)).toEqual(params);
  const failed = await rejects(db.lua("local row = params.row\nreturn row.title"));
  failed.toBeInstanceOf(UnprocessableError);
  failed.toMatchObject({ code: "lua_script_error", body: { line: 2 } });
});

test("mutations return rows and a failing batch applies nothing", async () => {
  const rows = await db.mutate<{ _key: string }>(
    "INSERT { _key: @k } INTO client_batch RETURN NEW",
    {
      k: "kept",
    },
  );
  expect(rows[0]?._key).toBe("kept");
  const failure = await db
    .batch([
      { op: "insert", collection: "client_batch", doc: { _key: "fresh" } },
      { op: "insert", collection: "client_batch", doc: { _key: "kept" } },
    ])
    .catch((e: unknown) => e);
  expect(failure).toBeInstanceOf(ConflictError);
  expect(await db.documents.get("client_batch", "fresh")).toBeNull();
  const applied = await db.batch([
    { op: "insert", collection: "client_batch", doc: { _key: "fresh" } },
    { op: "update", collection: "client_batch", key: "kept", merge: { touched: true } },
  ]);
  expect(applied).toHaveLength(2);
  expect((await db.documents.get("client_batch", "kept"))?.touched).toBe(true);
});

test("an empty collection name outside the URL path reaches the server", async () => {
  // Validated as a name: 400.
  const invalid = [
    () => db.documents.create("", { n: 1 }),
    () => db.batch([{ op: "insert", collection: "", doc: { n: 1 } }]),
    () => db.query("FOR d IN @@c RETURN d", { "@c": "" }),
  ];
  for (const call of invalid) {
    (await rejects(call())).toBeInstanceOf(BadRequestError);
  }
  // Looked up as a collection: none has that name.
  (await rejects(db.documents.list(""))).toBeInstanceOf(NotFoundError);
});

test("a server without an embedding provider answers 503 that is not retryable", async () => {
  const retrying = new CogniGraph({
    baseUrl: server.baseUrl,
    retry: { attempts: 3, baseMs: 1, maxMs: 5 },
  }).withToken((await db.login("admin", PASSWORD)).token);
  const error = await retrying
    .request("POST", "/api/search/semantic", { query: "anything" }, { idempotent: true })
    .catch((e: unknown) => e);
  expect(error).toBeInstanceOf(ProviderNotConfiguredError);
  expect((error as ProviderNotConfiguredError).status).toBe(503);
  expect((error as ProviderNotConfiguredError).retryable).toBe(false);
});

test("CGQL errors are typed: syntax is 400, a viewer's mutation is 403", async () => {
  (await rejects(db.query("FOR d IN"))).toBeInstanceOf(BadRequestError);
  await db.request("POST", "/api/users", {
    username: "clientviewer",
    password: PASSWORD,
    role: "viewer",
  });
  const anonymous = new CogniGraph({ baseUrl: server.baseUrl });
  const viewer = anonymous.withToken((await anonymous.login("clientviewer", PASSWORD)).token);
  expect(await viewer.query("RETURN 1")).toEqual([1]);
  (await rejects(viewer.mutate("INSERT {} INTO client_docs"))).toBeInstanceOf(ForbiddenError);
});

test("the compiled package runs under Node and the docs example runs under Bun", async () => {
  const env = { ...process.env, COGNIGRAPH_URL: server.baseUrl, COGNIGRAPH_PASSWORD: PASSWORD };
  const node = Bun.spawnSync(["node", join(ROOT, "test/live/node-smoke.mjs")], { env });
  expect(node.stderr.toString()).toBe("");
  expect(node.exitCode).toBe(0);
  expect(node.stdout.toString()).toContain("node smoke ok");
  const example = Bun.spawnSync(["bun", join(ROOT, "../../docs/examples/typescript-client.ts")], {
    env,
  });
  expect(example.stderr.toString()).toBe("");
  expect(example.exitCode).toBe(0);
  expect(example.stdout.toString()).toContain("constraint held");
});
