/** A page is returned or yielded only when every row has a stored document's identity. */
import { describe, expect, test } from "bun:test";
import { CogniGraph, ProtocolError } from "../../src/index.js";
import { fakeFetch, type Reply } from "./fake.js";

const BASE = "http://db.test:3000/";

function client(...replies: Reply[]) {
  const fake = fakeFetch(...replies);
  // Retries on, so a refused page that were retryable would show as a second call.
  const db = new CogniGraph({
    baseUrl: BASE,
    fetch: fake.fetch,
    retry: { attempts: 3, baseMs: 0, maxMs: 0 },
  });
  return { db, calls: fake.calls };
}

const row = (key: string) => ({ _id: `notes/${key}`, _key: key });
const body = (results: unknown[], next: number | null = null) => ({
  results,
  count: results.length,
  next_offset: next,
});

/** Rows no stored document looks like. */
const BAD_ROWS: [string, unknown][] = [
  ["null", null],
  ["a string", "notes/a"],
  ["a number", 1],
  ["an array", ["notes/a", "a"]],
  ["an empty object", {}],
  ["no _id", { _key: "a", title: "x" }],
  ["no _key", { _id: "notes/a", title: "x" }],
  ["a null _id", { _id: null, _key: "a" }],
  ["a null _key", { _id: "notes/a", _key: null }],
  ["a number for _id", { _id: 7, _key: "a" }],
  ["a number for _key", { _id: "notes/7", _key: 7 }],
  ["an object for _id", { _id: {}, _key: "a" }],
];

/** Walks `iterate` to its end or first error, keeping what it yielded. */
async function walk(db: CogniGraph, pageSize = 2) {
  const yielded: unknown[] = [];
  try {
    for await (const doc of db.documents.iterate("notes", { pageSize })) yielded.push(doc);
  } catch (error) {
    return { yielded, error };
  }
  return { yielded, error: undefined };
}

describe("a page with a row that is not a stored document is refused", () => {
  for (const [name, bad] of BAD_ROWS) {
    test(`list: ${name}, alone or at any place among valid rows`, async () => {
      for (const [at, rows] of [
        [0, [bad]],
        [0, [bad, row("b")]],
        [1, [row("a"), bad, row("c")]],
        [2, [row("a"), row("b"), bad]],
      ] as const) {
        const page = body([...rows]);
        const { db, calls } = client({ status: 206, json: page });
        const error = await db.documents.list("notes").then(
          () => undefined,
          (reason: unknown) => reason,
        );
        expect(error).toBeInstanceOf(ProtocolError);
        expect((error as ProtocolError).status).toBe(206);
        expect((error as ProtocolError).retryable).toBe(false);
        expect((error as ProtocolError).body).toEqual(page);
        expect((error as ProtocolError).message).toContain(`row ${at} `);
        expect(calls).toHaveLength(1);
      }
    });

    test(`iterate: ${name} after a valid row yields nothing of that page`, async () => {
      const { db, calls } = client(
        { status: 200, json: body([row("a"), bad], 2) },
        { status: 200, json: body([row("c")]) },
      );
      const { yielded, error } = await walk(db);
      expect(error).toBeInstanceOf(ProtocolError);
      expect(yielded).toEqual([]);
      expect(calls).toHaveLength(1);
    });
  }

  test("iterate keeps the pages before a refused one and asks for no page after it", async () => {
    const { db, calls } = client(
      { status: 200, json: body([row("a"), row("b")], 2) },
      { status: 200, json: body([row("c"), { _key: "d" }], 4) },
      { status: 200, json: body([row("e")]) },
    );
    const { yielded, error } = await walk(db);
    expect(error).toBeInstanceOf(ProtocolError);
    expect(yielded).toEqual([row("a"), row("b")]);
    expect(calls).toHaveLength(2);
  });
});

describe("a valid page is returned as it came", () => {
  const rows = [
    { ...row("a"), title: "x", nested: { _id: 1, _key: null }, list: [null, 2] },
    { ...row("b"), results: "user field", next_offset: "user field", count: -1 },
    { _id: "", _key: "", empty: null },
  ];

  test("list keeps every user field", async () => {
    const { db } = client({ status: 200, json: body(rows) });
    expect((await db.documents.list("notes")) as unknown).toEqual({
      results: rows,
      count: 3,
      nextOffset: null,
    });
  });

  test("iterate yields every user field, in order", async () => {
    const { db, calls } = client(
      { status: 200, json: body(rows.slice(0, 2), 2) },
      { status: 200, json: body(rows.slice(2)) },
    );
    expect(await walk(db)).toEqual({ yielded: rows, error: undefined });
    expect(calls).toHaveLength(2);
  });
});
