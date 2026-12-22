import { afterEach, beforeAll, describe, expect, test } from "bun:test";
import { CogniGraphApi } from "../api/client.ts";
import { reactEnvironment } from "../test/react-env.ts";

// A search above the collection total asks for a count tagged with its
// observation, and rechecks or warns only once that count has settled. A
// later recount without a tag (a confirmation, a create) reads the catalog
// after the search was observed, so it still answers for that search.

let env: Awaited<ReturnType<typeof reactEnvironment>>;
let useCollectionPage: typeof import("./useCollectionPage.ts").useCollectionPage;

beforeAll(async () => {
  env = await reactEnvironment();
  ({ useCollectionPage } = await import("./useCollectionPage.ts"));
});

const originalFetch = globalThis.fetch;
const unmounts: (() => void)[] = [];
afterEach(() => {
  for (const unmount of unmounts.splice(0)) unmount();
  globalThis.fetch = originalFetch;
});

const api = new CogniGraphApi({ baseUrl: "http://synthetic.invalid", token: "" });
let seen: ReturnType<typeof useCollectionPage> | undefined;
function Probe() {
  seen = useCollectionPage(api, "alpha", {
    page: 1,
    pageSize: 25,
    connected: true,
    searching: true,
    followedKey: () => undefined,
    onPage: () => {},
    onLoaded: () => {},
  });
  return null;
}

/** Catalog reads held until released, in the order they were sent. */
let pending: (() => void)[] = [];
let count = 2;
async function mount() {
  pending = [];
  count = 2;
  globalThis.fetch = (async (input) => {
    const url = new URL(String(input));
    if (url.pathname !== "/api/collections") return Response.json({ results: [] });
    const answered = count;
    await new Promise<void>((resolve) => pending.push(resolve));
    return Response.json({ collections: [{ name: "alpha", count: answered }] });
  }) as typeof fetch;
  const { unmount } = await env.mount(env.React.createElement(Probe));
  unmounts.push(unmount);
  await releaseAll();
}
const settle = () => env.React.act(() => Bun.sleep(5));
async function releaseAll() {
  await settle();
  for (const release of pending.splice(0)) release();
  await settle();
}
const readCount = (search?: symbol) => env.React.act(() => seen?.readCount(search));

describe("count tagged by a search", () => {
  test("an untagged recount sent before the tagged count settles keeps the tag", async () => {
    await mount();
    const search = Symbol("search");
    await readCount(search);
    await readCount();
    await releaseAll();
    expect(seen?.countSettled).toBe(true);
    expect(seen?.countedSearch).toBe(search);
  });

  test("an untagged recount after the tagged count settled keeps the tag", async () => {
    await mount();
    const search = Symbol("search");
    await readCount(search);
    await releaseAll();
    expect(seen?.countedSearch).toBe(search);
    count = 1;
    await readCount();
    await releaseAll();
    expect(seen?.total).toBe(1);
    expect(seen?.countedSearch).toBe(search);
  });

  test("a later search's tag replaces the earlier one", async () => {
    await mount();
    const first = Symbol("first");
    const second = Symbol("second");
    await readCount(first);
    await readCount(second);
    await readCount();
    await releaseAll();
    expect(seen?.countedSearch).toBe(second);
  });

  test("an untagged count with no search before it answers no search", async () => {
    await mount();
    await readCount();
    await releaseAll();
    expect(seen?.countSettled).toBe(true);
    expect(seen?.countedSearch).toBeUndefined();
  });
});
