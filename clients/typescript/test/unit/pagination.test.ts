/** Document paging must move forward: a page that does not advance is refused before another request. */
import { describe, expect, test } from "bun:test";
import { CogniGraph, ProtocolError } from "../../src/index.js";
import { rejects } from "../rejects.js";
import { fakeFetch, type Reply } from "./fake.js";

const BASE = "http://db.test:3000/";
/** Requests a walk may make before the probe stops it, so a loop fails instead of hanging. */
const PROBE_LIMIT = 5;

/** A scripted fetch that refuses every request past `PROBE_LIMIT`. */
function bounded(...replies: Reply[]) {
  const fake = fakeFetch(...replies);
  const fetch = ((input: string | URL | Request, init?: RequestInit) => {
    if (fake.calls.length >= PROBE_LIMIT) {
      return Promise.reject(new Error(`probe stopped after ${PROBE_LIMIT} requests`));
    }
    return fake.fetch(input, init);
  }) as typeof globalThis.fetch;
  return { db: new CogniGraph({ baseUrl: BASE, fetch }), calls: fake.calls };
}

const page = (keys: string[], next: unknown) => ({
  status: 200,
  json: {
    results: keys.map((_key) => ({ _id: `notes/${_key}`, _key })),
    count: keys.length,
    next_offset: next,
  },
});

/** Walks `iterate` to its end or first error, keeping what it yielded. */
async function walk(db: CogniGraph, options?: { pageSize?: number; offset?: number }) {
  const keys: string[] = [];
  try {
    for await (const doc of db.documents.iterate("notes", options)) keys.push(doc._key);
  } catch (error) {
    return { keys, error };
  }
  return { keys, error: undefined };
}

describe("a list page must advance its offset", () => {
  test("a next offset equal to, before or after the page's end is refused; null ends it", async () => {
    // Requested offset 10, two rows: the only valid next offset is 12.
    for (const next of [10, 11, 9, 0, -1, 13, 1_000_000]) {
      const { db, calls } = bounded(page(["a", "b"], next));
      const error = await rejects(db.documents.list("notes", { limit: 2, offset: 10 }));
      error.toBeInstanceOf(ProtocolError);
      error.toThrow(/next_offset/);
      expect(calls).toHaveLength(1);
    }
    const { db } = bounded(page(["a", "b"], 12));
    expect((await db.documents.list("notes", { limit: 2, offset: 10 })).nextOffset).toBe(12);
    const last = bounded(page(["a"], null));
    expect((await last.db.documents.list("notes", { limit: 2, offset: 10 })).nextOffset).toBeNull();
  });

  test("an empty page with a next offset is refused; an empty last page is not", async () => {
    for (const next of [0, 5, 6]) {
      const { db } = bounded(page([], next));
      (await rejects(db.documents.list("notes", { offset: 5 }))).toBeInstanceOf(ProtocolError);
    }
    const { db } = bounded(page([], null));
    expect(await db.documents.list("notes", { offset: 5 })).toEqual({
      results: [],
      count: 0,
      nextOffset: null,
    });
  });

  test("without an offset the page starts at zero", async () => {
    const { db } = bounded(page(["a"], 0));
    (await rejects(db.documents.list("notes"))).toBeInstanceOf(ProtocolError);
    const valid = bounded(page(["a"], 1));
    expect((await valid.db.documents.list("notes")).nextOffset).toBe(1);
  });

  test("the error carries the status and the page", async () => {
    const reply = page(["a"], 0);
    const { db } = bounded(reply);
    const error = (await db.documents.list("notes").catch((e: unknown) => e)) as ProtocolError;
    expect(error).toBeInstanceOf(ProtocolError);
    expect(error.status).toBe(200);
    expect(error.body).toEqual(reply.json);
    expect(error.retryable).toBe(false);
  });
});

describe("iterate stops at the first page that does not advance", () => {
  test("a repeated offset on a full page stops after one request and yields nothing twice", async () => {
    const { db, calls } = bounded(page(["a"], 0));
    const { keys, error } = await walk(db, { pageSize: 1 });
    expect(error).toBeInstanceOf(ProtocolError);
    expect(keys).toEqual([]);
    expect(calls).toHaveLength(1);
  });

  test("a repeated offset on an empty page stops after one request", async () => {
    const { db, calls } = bounded(page([], 0));
    const { keys, error } = await walk(db);
    expect(error).toBeInstanceOf(ProtocolError);
    expect(keys).toEqual([]);
    expect(calls).toHaveLength(1);
  });

  test("a backward or negative offset on a later page stops there", async () => {
    for (const next of [1, 0, -2]) {
      const { db, calls } = bounded(page(["a", "b"], 2), page(["c", "d"], next));
      const { keys, error } = await walk(db, { pageSize: 2 });
      expect(error).toBeInstanceOf(ProtocolError);
      expect(keys).toEqual(["a", "b"]);
      expect(calls.map((call) => new URL(call.url).searchParams.get("offset"))).toEqual(["0", "2"]);
    }
  });

  test("a walk from an offset accepts only that offset plus the page", async () => {
    const stuck = bounded(page(["x"], 300));
    expect((await walk(stuck.db, { offset: 300 })).error).toBeInstanceOf(ProtocolError);
    expect(stuck.calls).toHaveLength(1);
    const { db, calls } = bounded(page(["x", "y"], 302), page(["z"], null));
    expect(await walk(db, { offset: 300, pageSize: 2 })).toEqual({
      keys: ["x", "y", "z"],
      error: undefined,
    });
    expect(calls).toHaveLength(2);
  });

  test("valid pages are walked to the end, empty last page included", async () => {
    const { db, calls } = bounded(page(["a", "b"], 2), page(["c", "d"], 4), page([], null));
    expect(await walk(db, { pageSize: 2 })).toEqual({
      keys: ["a", "b", "c", "d"],
      error: undefined,
    });
    expect(calls).toHaveLength(3);
  });
});
