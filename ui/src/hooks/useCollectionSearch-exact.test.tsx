import { afterEach, beforeAll, describe, expect, test } from "bun:test";
import { CogniGraphApi } from "../api/client.ts";
import { normalizeDocument } from "../lib/api-documents.ts";
import { reactEnvironment } from "../test/react-env.ts";
import type { GraphDocument } from "../types.ts";

// A search's exact read can miss a key that was deleted and then created
// again. A version of the key recorded while the search was out, and
// confirmed by a fresh read when the two disagree, is newer than that miss.

let env: Awaited<ReturnType<typeof reactEnvironment>>;
let useCollectionSearch: typeof import("./useCollectionSearch.ts").useCollectionSearch;

beforeAll(async () => {
  env = await reactEnvironment();
  ({ useCollectionSearch } = await import("./useCollectionSearch.ts"));
});

const originalFetch = globalThis.fetch;
const unmounts: (() => void)[] = [];
afterEach(() => {
  for (const unmount of unmounts.splice(0)) unmount();
  globalThis.fetch = originalFetch;
});

const api = new CogniGraphApi({ baseUrl: "http://synthetic.invalid", token: "" });
const doc = (title: string) => normalizeDocument({ _key: "a", _id: "qa/a", title }, "qa");
let seen: ReturnType<typeof useCollectionSearch> | undefined;
let editing: string | undefined;
let confirmations = 0;
/** What a fresh read of `a` records: a version, a deletion, or nothing. */
let fresh: GraphDocument | null | undefined;

function Probe() {
  seen = useCollectionSearch(
    api,
    "qa",
    "a",
    "online",
    () => editing,
    undefined,
    async () => {},
  );
  return null;
}

const wait = (ms: number) => env.React.act(() => Bun.sleep(ms));
const keys = () => seen?.result?.documents.map((row) => `${row._key}:${row.title}`);

/** The exact read misses `a` and the text search finds nothing. The exact
 * reply is held until the returned function is called. */
async function searchMissing() {
  let release: () => void = () => {};
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  globalThis.fetch = (async (url) => {
    if (new URL(String(url)).pathname === "/api/search/text") return Response.json({ results: [] });
    await held;
    return Response.json({ error: "not found" }, { status: 404 });
  }) as typeof fetch;
  const { unmount } = await env.mount(env.React.createElement(Probe));
  unmounts.push(unmount);
  await wait(400);
  return async () => {
    release();
    await wait(30);
  };
}

/** A read of `a` lands while the search is out; confirming it reads `fresh`. */
async function readLands(title: string) {
  const confirm = async (key: string) => {
    confirmations += 1;
    if (fresh !== undefined) seen?.applyWrite(key, fresh, confirm);
  };
  await env.React.act(async () => seen?.applyWrite("a", doc(title), confirm));
}

describe("a late exact miss", () => {
  test("keeps a replacement that a fresh read confirms", async () => {
    editing = undefined;
    confirmations = 0;
    fresh = doc("Second");
    const answer = await searchMissing();
    await readLands("Second");
    await answer();
    expect(confirmations).toBe(1);
    expect(keys()).toEqual(["a:Second"]);
    expect(seen?.result?.exactKey).toBe("a");
    expect(seen?.result?.missingKeys).toEqual([]);
  });

  test("removes the row when the fresh read finds it deleted", async () => {
    editing = "a";
    confirmations = 0;
    fresh = null;
    const answer = await searchMissing();
    await readLands("Second");
    await answer();
    expect(confirmations).toBe(1);
    expect(keys()).toEqual([]);
  });

  for (const open of [false, true])
    test(`keeps an unconfirmed replacement only for an open editor: ${open}`, async () => {
      editing = open ? "a" : undefined;
      confirmations = 0;
      fresh = undefined;
      const answer = await searchMissing();
      await readLands("Second");
      await answer();
      expect(confirmations).toBe(1);
      expect(keys()).toEqual(open ? ["a:Second"] : []);
    });

  test("keeps a document saved while the search was out", async () => {
    editing = undefined;
    confirmations = 0;
    const answer = await searchMissing();
    await env.React.act(async () => seen?.applyWrite("a", doc("Saved")));
    await answer();
    expect(confirmations).toBe(0);
    expect(keys()).toEqual(["a:Saved"]);
  });

  test("removes the row when nothing newer was read", async () => {
    editing = "a";
    const answer = await searchMissing();
    await answer();
    expect(keys()).toEqual([]);
    expect(seen?.result?.missingKeys).toEqual(["a"]);
  });
});
