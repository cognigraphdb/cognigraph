/** A refused success body reports the status it arrived with, after one attempt. */
import { describe, expect, test } from "bun:test";
import { CogniGraph, ProtocolError } from "../../src/index.js";
import { fakeFetch, type Reply } from "./fake.js";

const BASE = "http://db.test:3000/";
const STATUSES = [200, 201, 206];

function client(...replies: Reply[]) {
  const fake = fakeFetch(...replies);
  // Retries on, so a refused reply that were retryable would show as a second call.
  const db = new CogniGraph({
    baseUrl: BASE,
    fetch: fake.fetch,
    retry: { attempts: 3, baseMs: 0, maxMs: 0 },
  });
  return { db, calls: fake.calls };
}

const row = (key: string) => ({ _id: `notes/${key}`, _key: key });

async function drain(db: CogniGraph) {
  const keys: string[] = [];
  for await (const doc of db.documents.iterate("notes", { pageSize: 2 })) keys.push(doc._key);
  return keys;
}

const HELPERS: Record<string, (db: CogniGraph) => Promise<unknown>> = {
  query: (db) => db.query("RETURN 1"),
  mutate: (db) => db.mutate("INSERT {} INTO notes"),
  batch: (db) => db.batch([]),
  "documents.list": (db) => db.documents.list("notes"),
  "documents.iterate": drain,
};
const LISTING = ["documents.list", "documents.iterate"];

/** Bodies without a `results` array; the first is an empty body, which reads as null. */
const NO_RESULTS: unknown[] = [undefined, null, {}, [], "ok", { results: null }, { results: {} }];

/** Pages from offset 0 whose `next_offset` or rows a listing may not accept. */
const BAD_PAGES: Record<string, unknown> = {
  "no next_offset": { results: [row("a")], count: 1 },
  "a string next_offset": { results: [], next_offset: "2" },
  "a fractional next_offset": { results: [row("a")], next_offset: 1.5 },
  "a repeated next_offset": { results: [row("a")], next_offset: 0 },
  "a negative next_offset": { results: [row("a")], next_offset: -1 },
  "a skipping next_offset": { results: [row("a")], next_offset: 5 },
  "a next_offset after no rows": { results: [], next_offset: 2 },
  "a row without identity": { results: [row("a"), null], next_offset: null },
};

async function refused(call: (db: CogniGraph) => Promise<unknown>, status: number, body: unknown) {
  const { db, calls } = client(
    { status, json: body },
    { status: 200, json: { results: [], next_offset: null } },
  );
  const error = await call(db).then(
    () => undefined,
    (reason: unknown) => reason,
  );
  expect(error).toBeInstanceOf(ProtocolError);
  expect((error as ProtocolError).status).toBe(status);
  expect((error as ProtocolError).body).toEqual(body === undefined ? null : body);
  expect((error as ProtocolError).retryable).toBe(false);
  expect(calls).toHaveLength(1);
}

describe("a refused success body keeps its status", () => {
  for (const [name, call] of Object.entries(HELPERS)) {
    for (const status of STATUSES) {
      test(`${name}: ${status} without a results array`, async () => {
        for (const body of NO_RESULTS) await refused(call, status, body);
      });
    }
  }

  for (const name of LISTING) {
    const call = HELPERS[name] as (db: CogniGraph) => Promise<unknown>;
    for (const [problem, body] of Object.entries(BAD_PAGES)) {
      test(`${name}: ${problem}`, async () => {
        for (const status of STATUSES) await refused(call, status, body);
      });
    }
  }

  test("a later page reports its own status, not the first page's", async () => {
    const { db, calls } = client(
      { status: 200, json: { results: [row("a"), row("b")], next_offset: 2 } },
      { status: 206, json: { results: [row("c"), row("d")], next_offset: 2 } },
    );
    const error = await drain(db).then(
      () => undefined,
      (reason: unknown) => reason,
    );
    expect(error).toBeInstanceOf(ProtocolError);
    expect((error as ProtocolError).status).toBe(206);
    expect(calls).toHaveLength(2);
  });
});

test("a valid body is accepted under any success status", async () => {
  for (const status of STATUSES) {
    const reply: Reply = { status, json: { results: [row("a")], next_offset: null } };
    for (const name of ["query", "mutate", "batch"]) {
      expect(await HELPERS[name]?.(client(reply).db)).toEqual([row("a")]);
    }
    expect(await HELPERS["documents.list"]?.(client(reply).db)).toEqual({
      results: [row("a")],
      count: 1,
      nextOffset: null,
    });
    expect(await drain(client(reply).db)).toEqual(["a"]);
  }
});
