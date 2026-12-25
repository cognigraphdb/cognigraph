/** A typed helper returns only a success body that has the fields it promises. */
import { describe, expect, test } from "bun:test";
import { CogniGraph, ProtocolError } from "../../src/index.js";
import { fakeFetch, type Reply } from "./fake.js";

const BASE = "http://db.test:3000/";

function client(...replies: Reply[]) {
  const fake = fakeFetch(...replies);
  // Retries on, so a refused reply that were retryable would show as a second call.
  const db = new CogniGraph({
    baseUrl: BASE,
    token: "t0k",
    fetch: fake.fetch,
    retry: { attempts: 3, baseMs: 0, maxMs: 0 },
  });
  return { db, calls: fake.calls };
}

/** The error a call rejects with; fails if it resolves. */
async function failure(promise: Promise<unknown>): Promise<unknown> {
  try {
    await promise;
  } catch (error) {
    return error;
  }
  throw new Error("expected the call to reject");
}

/** Bodies no typed helper may accept: empty, null and other JSON that is not an object. */
const NOT_OBJECTS: Reply[] = [
  { status: 200, text: "" },
  { status: 200, json: null },
  { status: 200, json: [] },
  { status: 200, json: "ok" },
  { status: 200, json: 1 },
  { status: 200, json: true },
];

type Helper = (db: CogniGraph) => Promise<unknown>;

const document = { _id: "notes/a", _key: "a", n: 1 };
const index = { index_type: "persistent", fields: ["z"], unique: true, sparse: false, name: "z" };

/** Each typed helper, a valid body, the value it returns, and incomplete or mistyped bodies. */
const HELPERS: { name: string; call: Helper; valid: unknown; returns: unknown; bad: unknown[] }[] =
  [
    {
      name: "lua",
      call: (db) => db.lua("return params.n", { n: 1 }),
      valid: { result: null },
      returns: null,
      bad: [{}, { results: [] }],
    },
    {
      name: "login",
      call: (db) => db.login("admin", "secret"),
      valid: { token: "jwt", expires_in: 900, role: "admin", tenant: "default" },
      returns: { token: "jwt", expiresIn: 900 },
      bad: [
        {},
        { token: "jwt" },
        { expires_in: 900 },
        { token: "", expires_in: 900 },
        { token: 7, expires_in: 900 },
        { token: null, expires_in: 900 },
        { token: "jwt", expires_in: "900" },
        { token: "jwt", expires_in: -1 },
        { token: "jwt", expires_in: 1.5 },
      ],
    },
    {
      name: "documents.create",
      call: (db) => db.documents.create("notes", { n: 1 }),
      valid: { _id: "notes/a", _key: "a", collection: "notes" },
      returns: { _id: "notes/a", _key: "a", collection: "notes" },
      bad: [
        {},
        { _id: "notes/a", _key: "a" },
        { _id: "notes/a", collection: "notes" },
        { _key: "a", collection: "notes" },
        { _id: 1, _key: "a", collection: "notes" },
        { _id: "notes/a", _key: null, collection: "notes" },
      ],
    },
    {
      name: "documents.get",
      call: (db) => db.documents.get("notes", "a"),
      valid: { ...document, token: "user field" },
      returns: { ...document, token: "user field" },
      bad: [{}, { _key: "a" }, { _id: "notes/a" }, { _id: "notes/a", _key: 1 }],
    },
    {
      name: "documents.update",
      call: (db) => db.documents.update("notes", "a", { n: 2 }),
      valid: { ...document, nested: { _key: 5 } },
      returns: { ...document, nested: { _key: 5 } },
      bad: [{}, { _key: "a", n: 2 }, { _id: "notes/a", _key: false }],
    },
    {
      name: "documents.replace",
      call: (db) => db.documents.replace("notes", "a", { n: 3 }),
      valid: document,
      returns: document,
      bad: [{}, { _id: "notes/a", n: 3 }],
    },
    {
      name: "documents.delete",
      call: (db) => db.documents.delete("notes", "a"),
      valid: { _id: "notes/a", deleted: true, side_views_deleted: 0 },
      returns: { _id: "notes/a", deleted: true, side_views_deleted: 0 },
      bad: [
        {},
        { _id: "notes/a" },
        { deleted: true },
        { _id: "notes/a", deleted: "yes" },
        { _id: "notes/a", deleted: true, side_views_deleted: "0" },
      ],
    },
    {
      name: "indexes.list",
      call: (db) => db.indexes.list("notes"),
      valid: { collection: "notes", count: 1, indexes: [{ ...index, used_for_reads: true }] },
      returns: [{ ...index, used_for_reads: true }],
      bad: [
        {},
        { indexes: null },
        { indexes: {} },
        { indexes: [null] },
        { indexes: [{}] },
        { indexes: [{ ...index, fields: "z" }] },
        { indexes: [{ ...index, fields: [1] }] },
        { indexes: [{ ...index, unique: "true" }] },
        { indexes: [{ ...index, name: 3 }] },
        { indexes: [{ ...index, used_for_reads: 1 }] },
      ],
    },
    {
      name: "indexes.ensure",
      call: (db) => db.indexes.ensure("notes", { fields: ["z"] }),
      valid: { collection: "notes", index: { ...index, name: null } },
      returns: { collection: "notes", index: { ...index, name: null } },
      bad: [{}, { collection: "notes" }, { index }, { collection: "notes", index: {} }],
    },
    {
      name: "indexes.drop",
      call: (db) => db.indexes.drop("notes", "z"),
      valid: { collection: "notes", index: "z", dropped: false },
      returns: { collection: "notes", index: "z", dropped: false },
      bad: [{}, { collection: "notes", index: "z" }, { collection: "notes", dropped: true }],
    },
    {
      name: "health",
      call: (db) => db.health(),
      valid: { status: "ok", edition: "community" },
      returns: { status: "ok", edition: "community" },
      bad: [],
    },
  ];

describe("typed helpers check the success body", () => {
  for (const helper of HELPERS) {
    test(`${helper.name}: a valid body is returned whole`, async () => {
      const { db, calls } = client({ status: 200, json: helper.valid });
      expect(await helper.call(db)).toEqual(helper.returns);
      expect(calls).toHaveLength(1);
    });

    test(`${helper.name}: an empty, null or non-object body is a ProtocolError after one request`, async () => {
      for (const reply of NOT_OBJECTS) {
        const { db, calls } = client(reply, { status: 200, json: helper.valid });
        const error = await failure(helper.call(db));
        expect(error).toBeInstanceOf(ProtocolError);
        expect((error as ProtocolError).status).toBe(200);
        expect((error as ProtocolError).retryable).toBe(false);
        expect(calls).toHaveLength(1);
      }
    });

    if (helper.bad.length > 0) {
      test(`${helper.name}: a body missing or mistyping a field is a ProtocolError naming it`, async () => {
        for (const body of helper.bad) {
          const { db, calls } = client(
            { status: 200, json: body },
            { status: 200, json: helper.valid },
          );
          const error = await failure(helper.call(db));
          expect(error).toBeInstanceOf(ProtocolError);
          expect((error as ProtocolError).body).toEqual(body);
          expect((error as ProtocolError).message).toContain(helper.name);
          expect(calls).toHaveLength(1);
        }
      });
    }
  }

  test("the error carries the response's own success status", async () => {
    for (const helper of HELPERS) {
      const { db } = client({ status: 201, json: [] });
      const error = (await failure(helper.call(db))) as ProtocolError;
      expect(error).toBeInstanceOf(ProtocolError);
      expect([helper.name, error.status]).toEqual([helper.name, 201]);
    }
  });

  test("a missing document is still null, whatever the 404 body", async () => {
    for (const reply of [
      { status: 404, text: "" },
      { status: 404, json: { error: "gone" } },
    ]) {
      const { db } = client(reply);
      expect(await db.documents.get("notes", "a")).toBeNull();
    }
  });
});
