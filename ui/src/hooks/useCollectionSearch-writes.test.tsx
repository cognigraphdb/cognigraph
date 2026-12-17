import { afterEach, beforeAll, describe, expect, test } from "bun:test";
import { CogniGraphApi } from "../api/client.ts";
import { normalizeDocument } from "../lib/api-documents.ts";
import { reactEnvironment } from "../test/react-env.ts";

// A write acknowledged while the text search is still running must survive
// the search's completion: the late result carries the versions read before
// the write.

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
type State = ReturnType<typeof useCollectionSearch>;
let seen: State | undefined;
function Probe({ query }: { query: string }) {
  seen = useCollectionSearch(api, "qa", query, "online");
  return null;
}

const nebula = { _key: "nebula", _id: "qa/nebula", title: "Nebula original" };
const other = { _key: "other", _id: "qa/other", title: "Mentions nebula" };

/** The exact key answers at once; the text search waits for `release`. Its
 * hits are the versions stored before any write in the test. */
async function heldSearch(query = "nebula") {
  let release: () => void = () => {};
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  globalThis.fetch = (async (url) => {
    if (new URL(String(url)).pathname === "/api/search/text") {
      await gate;
      return Response.json({ results: [{ document: nebula }, { document: other }] });
    }
    return Response.json(nebula);
  }) as typeof fetch;
  const { unmount } = await env.mount(env.React.createElement(Probe, { query }));
  unmounts.push(unmount);
  // Past the 300 ms debounce: the exact-key document alone, still searching.
  await env.React.act(() => Bun.sleep(400));
  expect(seen?.result?.documents.map((doc) => doc._key)).toEqual(["nebula"]);
  expect(seen?.searching).toBe(true);
  return async () => {
    release();
    await env.React.act(() => Bun.sleep(20));
    expect(seen?.searching).toBe(false);
  };
}

const titles = () => seen?.result?.documents.map((doc) => `${doc._key}:${doc.title}`);

describe("useCollectionSearch with writes during the text search", () => {
  test("a save acknowledged before the text result is kept", async () => {
    const finish = await heldSearch();
    const saved = normalizeDocument({ ...nebula, title: "Nebula saved" }, "qa");
    await env.React.act(async () => seen?.applyWrite("nebula", saved));
    expect(titles()).toEqual(["nebula:Nebula saved"]);

    await finish();
    expect(titles()).toEqual(["nebula:Nebula saved", "other:Mentions nebula"]);
  });

  test("a deletion acknowledged before the text result stays deleted", async () => {
    const finish = await heldSearch();
    await env.React.act(async () => seen?.applyWrite("nebula", null));
    expect(titles()).toEqual([]);

    await finish();
    expect(titles()).toEqual(["other:Mentions nebula"]);
  });

  test("writes apply in order, including to a text hit that was not yet shown", async () => {
    const finish = await heldSearch();
    const first = normalizeDocument({ ...nebula, title: "First save" }, "qa");
    const second = normalizeDocument({ ...nebula, title: "Second save" }, "qa");
    const otherSaved = normalizeDocument({ ...other, title: "Other saved" }, "qa");
    await env.React.act(async () => {
      seen?.applyWrite(first._key, first);
      seen?.applyWrite(second._key, second);
      seen?.applyWrite(otherSaved._key, otherSaved);
    });

    await finish();
    expect(titles()).toEqual(["nebula:Second save", "other:Other saved"]);
  });

  test("a new search does not inherit the writes of the previous one", async () => {
    const finish = await heldSearch();
    await env.React.act(async () => seen?.applyWrite("nebula", null));
    await finish();
    expect(titles()).toEqual(["other:Mentions nebula"]);

    // Retrying is a new search: it shows what the server returns now.
    await env.React.act(async () => seen?.retry());
    await env.React.act(() => Bun.sleep(400));
    expect(titles()).toEqual(["nebula:Nebula original", "other:Mentions nebula"]);
  });

  test("a write acknowledged before the requests are sent is not repeated over their answers", async () => {
    globalThis.fetch = (async (url) =>
      new URL(String(url)).pathname === "/api/search/text"
        ? Response.json({ results: [{ document: other }] })
        : Response.json({ ...nebula, title: "Newer still" })) as typeof fetch;
    const { unmount } = await env.mount(env.React.createElement(Probe, { query: "nebula" }));
    unmounts.push(unmount);
    // Within the debounce: what the server returns is read after this save.
    const saved = normalizeDocument({ ...nebula, title: "Nebula saved" }, "qa");
    await env.React.act(async () => seen?.applyWrite("nebula", saved));
    await env.React.act(() => Bun.sleep(400));
    expect(titles()).toEqual(["nebula:Newer still", "other:Mentions nebula"]);
  });

  test("a write acknowledged before the exact-key answer applies to it too", async () => {
    let releaseKey: () => void = () => {};
    const keyGate = new Promise<void>((resolve) => {
      releaseKey = resolve;
    });
    let releaseText: () => void = () => {};
    const textGate = new Promise<void>((resolve) => {
      releaseText = resolve;
    });
    globalThis.fetch = (async (url) => {
      if (new URL(String(url)).pathname === "/api/search/text") {
        await textGate;
        return Response.json({ results: [{ document: nebula }, { document: other }] });
      }
      await keyGate;
      return Response.json(nebula);
    }) as typeof fetch;
    const { unmount } = await env.mount(env.React.createElement(Probe, { query: "nebula" }));
    unmounts.push(unmount);
    await env.React.act(() => Bun.sleep(400));
    // Deleted (from the inspector of a document just created) while both
    // requests of the search were still out.
    await env.React.act(async () => seen?.applyWrite("nebula", null));
    releaseKey();
    await env.React.act(() => Bun.sleep(20));
    expect(titles() ?? []).toEqual([]);
    releaseText();
    await env.React.act(() => Bun.sleep(20));
    expect(titles()).toEqual(["other:Mentions nebula"]);
  });
});
