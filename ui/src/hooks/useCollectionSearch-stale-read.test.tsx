import { afterEach, beforeAll, expect, test } from "bun:test";
import { CogniGraphApi } from "../api/client.ts";
import { normalizeDocument } from "../lib/api-documents.ts";
import { reactEnvironment } from "../test/react-env.ts";

// A hit that a repeat search lost stays gated until a read made for the
// current search settles it. A read that began under an earlier search can
// land when no search is pending: it shows what it read, but settles nothing.
// Neither does a read of the current search that began before its answer.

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
const stored = (key: string, title: string) => ({ _key: key, _id: `qa/${key}`, title });
const doc = (key: string, title: string) => normalizeDocument(stored(key, title), "qa");
let seen: ReturnType<typeof useCollectionSearch> | undefined;
let editing: string | undefined;
const asked: string[] = [];
/** The editor's confirmation never answers: its key stays unverified. */
const confirm = (key: string) => {
  asked.push(key);
  return new Promise<void>(() => {});
};

function Probe() {
  seen = useCollectionSearch(api, "qa", "nebula", "online", () => editing, undefined, confirm);
  return null;
}

const wait = (ms: number) => env.React.act(() => Bun.sleep(ms));
const rows = () => seen?.result?.documents.map((row) => `${row._key}:${row.title}`);
/** No document has the searched key; the text search answers as given. */
const serve = (text: () => Response) => {
  globalThis.fetch = (async (url) =>
    new URL(String(url)).pathname === "/api/search/text"
      ? text()
      : Response.json({ error: "not found" }, { status: 404 })) as typeof fetch;
};
const hits = (...keys: string[]) =>
  Response.json({ results: keys.map((key) => ({ document: stored(key, `Mentions ${key}`) })) });

/** Two text hits, both lost by a repeat whose editor confirmation hangs,
 * then a repeat that fails: no search is pending and both stay gated. */
async function lostHitsAfterAFailedRepeat() {
  editing = undefined;
  asked.length = 0;
  serve(() => hits("alpha", "beta"));
  const { unmount } = await env.mount(env.React.createElement(Probe));
  unmounts.push(unmount);
  await wait(400);
  expect(rows()).toEqual(["alpha:Mentions alpha", "beta:Mentions beta"]);
  // A read-back of beta starts under this search and is still out.
  const early = seen?.readObservation();
  editing = "alpha";
  serve(() => hits());
  await env.React.act(async () => seen?.retry());
  await wait(400);
  expect(asked).toEqual(["alpha"]);
  expect(seen?.unsettled?.has("beta")).toBe(true);
  serve(() => Response.json({ error: "unavailable" }, { status: 503 }));
  await env.React.act(async () => seen?.retry());
  await wait(400);
  expect(seen?.searching).toBe(false);
  expect(seen?.unsettled?.has("beta")).toBe(true);
  expect(rows()).toContain("beta:Mentions beta");
  return early;
}

test("a read begun under an earlier search does not settle a lost hit", async () => {
  const early = await lostHitsAfterAFailedRepeat();
  expect(early?.cancelled()).toBe(true);
  await env.React.act(async () =>
    seen?.applyWrite("beta", doc("beta", "Earlier beta"), confirm, early?.answered, true),
  );
  // It is shown, and Generate still reads beta first.
  expect(rows()).toContain("beta:Earlier beta");
  expect(seen?.unsettled?.has("beta")).toBe(true);
});

test("a read made for the current search settles a lost hit", async () => {
  await lostHitsAfterAFailedRepeat();
  const current = seen?.readObservation();
  expect(current?.cancelled()).toBe(false);
  await env.React.act(async () =>
    seen?.applyWrite("beta", doc("beta", "Renamed"), confirm, current?.answered, false),
  );
  expect(rows()).toContain("beta:Renamed");
  expect(seen?.unsettled?.has("beta") ?? false).toBe(false);
  editing = undefined;
});

test("a read begun before a pending repeat answered does not settle its lost hit", async () => {
  editing = undefined;
  asked.length = 0;
  serve(() => hits("alpha", "beta"));
  const { unmount } = await env.mount(env.React.createElement(Probe));
  unmounts.push(unmount);
  await wait(400);
  editing = "alpha";
  let release: () => void = () => {};
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  globalThis.fetch = (async (url) => {
    if (new URL(String(url)).pathname !== "/api/search/text")
      return Response.json({ error: "not found" }, { status: 404 });
    await gate;
    return hits();
  }) as typeof fetch;
  await env.React.act(async () => seen?.retry());
  // The same search, read before and after its text answer.
  const before = seen?.readObservation();
  release();
  await wait(400);
  expect(asked).toEqual(["alpha"]);
  expect(seen?.searching).toBe(true);
  expect(before?.cancelled()).toBe(false);
  const after = seen?.readObservation();
  expect(after?.answered).not.toBe(before?.answered);

  await env.React.act(async () =>
    seen?.applyWrite("beta", doc("beta", "Read early"), confirm, before?.answered),
  );
  expect(seen?.unsettled?.has("beta")).toBe(true);
  await env.React.act(async () =>
    seen?.applyWrite("beta", doc("beta", "Read late"), confirm, after?.answered),
  );
  expect(seen?.unsettled?.has("beta") ?? false).toBe(false);
  editing = undefined;
});
