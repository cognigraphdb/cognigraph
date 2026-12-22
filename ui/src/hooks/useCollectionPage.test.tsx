import { afterEach, beforeAll, describe, expect, test } from "bun:test";
import { CogniGraphApi } from "../api/client.ts";
import { normalizeDocument } from "../lib/api-documents.ts";
import { reactEnvironment } from "../test/react-env.ts";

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
let setProps: (props: { collection: string; searching: boolean }) => void = () => {};
/** The titles of every render, to see what was on screen in between. */
let followed: string | undefined;
let renders: string[] = [];
function Probe() {
  const [props, set] = env.React.useState({ collection: "alpha", searching: false });
  setProps = set;
  seen = useCollectionPage(api, props.collection, {
    page: 1,
    pageSize: 25,
    connected: true,
    searching: props.searching,
    followedKey: () => followed,
    onPage: () => {},
    onLoaded: () => {},
  });
  renders.push(view());
  return null;
}
const view = () =>
  `${seen?.documents.map((doc) => doc.title).join(",")} of ${seen?.total}${seen?.loading ? " loading" : ""}`;

type Store = Record<string, Record<string, string>>;
let store: Store = {};
/** When set, page reads answer with the rows stored when they were sent, once released. */
let held: Promise<void> | undefined;
const stored = (collection: string, key: string) => ({
  _key: key,
  _id: `${collection}/${key}`,
  title: store[collection]?.[key],
});

async function mount(initial: Store) {
  followed = undefined;
  store = initial;
  held = undefined;
  renders = [];
  globalThis.fetch = (async (input) => {
    const url = new URL(String(input));
    if (url.pathname === "/api/collections") {
      return Response.json({
        collections: Object.entries(store).map(([name, rows]) => ({
          name,
          count: Object.keys(rows).length,
        })),
      });
    }
    const collection = url.searchParams.get("collection") ?? "";
    const results = Object.keys(store[collection] ?? {}).map((key) => stored(collection, key));
    await held;
    return Response.json({ results });
  }) as typeof fetch;
  const { unmount } = await env.mount(env.React.createElement(Probe));
  unmounts.push(unmount);
}
const settle = () => env.React.act(() => Bun.sleep(10));
const act = (run: () => void) => env.React.act(async () => run());

function hold() {
  let release: () => void = () => {};
  held = new Promise<void>((resolve) => {
    release = resolve;
  });
  return async () => {
    release();
    await settle();
  };
}
const written = (title: string) => normalizeDocument({ _key: "a", _id: "alpha/a", title }, "alpha");

describe("useCollectionPage", () => {
  test("a refresh reads rows and count again without taking the rows away", async () => {
    await mount({ alpha: { a: "old" } });
    await settle();
    expect(view()).toBe("old of 1");
    store = { alpha: { a: "new", b: "added" } };
    renders = [];
    await act(() => seen?.refresh());
    await settle();
    expect(view()).toBe("new,added of 2");
    expect(
      renders.filter((render) => render.startsWith(" of") || render.includes("loading")),
    ).toEqual([]);
  });

  test("a reload starts from empty", async () => {
    await mount({ alpha: { a: "old" } });
    await settle();
    const release = hold();
    await act(() => seen?.reload());
    expect(view()).toBe(" of 1 loading");
    await release();
    expect(view()).toBe("old of 1");
  });

  test("a refresh during the first read replaces it", async () => {
    await mount({ alpha: { a: "old" } });
    await settle();
    const release = hold();
    await act(() => seen?.reload());
    store = { alpha: { a: "new" } };
    await act(() => seen?.refresh());
    expect(view()).toBe(" of 1 loading");
    await release();
    expect(view()).toBe("new of 1");
  });

  test("a refresh with no rows on screen shows that it is loading", async () => {
    await mount({ alpha: { a: "old" } });
    await settle();
    const answering = globalThis.fetch;
    globalThis.fetch = (async () =>
      Response.json({ error: "unavailable" }, { status: 503 })) as unknown as typeof fetch;
    await act(() => seen?.reload());
    await settle();
    expect(seen?.error).toStartWith("Documents: ");
    expect(seen?.loading).toBe(false);
    globalThis.fetch = answering;
    const release = hold();
    await act(() => seen?.refresh());
    expect(seen?.loading).toBe(true);
    await release();
    expect(view()).toBe("old of 1");
    expect(seen?.error).toBe("");
  });

  test("a write acknowledged while the page is read applies to the rows that arrive", async () => {
    await mount({ alpha: { a: "old", b: "kept" } });
    await settle();
    for (const refresh of [true, false]) {
      const release = hold();
      await act(() => (refresh ? seen?.refresh() : seen?.reload()));
      await act(() => seen?.applyWrite("a", written("saved")));
      await release();
      expect(view()).toBe("saved,kept of 2");
    }
    const release = hold();
    await act(() => seen?.refresh());
    await act(() => seen?.applyWrite("a", null));
    await release();
    expect(view()).toBe("kept of 2");
    // Only that read: the next one shows what the server returns.
    await act(() => seen?.refresh());
    await settle();
    expect(view()).toBe("old,kept of 2");
  });

  test("the count is what the server returns, not a tally", async () => {
    await mount({ alpha: { a: "old" } });
    await settle();
    store = { alpha: { a: "old", b: "added" } };
    await act(() => seen?.recount());
    await act(() => seen?.recount());
    await settle();
    expect(seen?.total).toBe(2);
  });

  test("another collection shows neither the rows, the count nor the writes of the first", async () => {
    await mount({ alpha: { a: "first" }, beta: { a: "second", b: "other" } });
    await settle();
    const write = seen;
    const release = hold();
    renders = [];
    await act(() => setProps({ collection: "beta", searching: false }));
    expect(renders.every((render) => !render.includes("first") && !render.endsWith("of 1"))).toBe(
      true,
    );
    await act(() => write?.applyWrite("a", written("saved")));
    await release();
    expect(view()).toBe("second,other of 2");
    await act(() => write?.applyWrite("a", written("saved")));
    expect(view()).toBe("second,other of 2");
  });

  test("a search on screen pauses the page; leaving it reads the page again", async () => {
    await mount({ alpha: { a: "old" } });
    await settle();
    await act(() => setProps({ collection: "alpha", searching: true }));
    store = { alpha: { a: "new" } };
    await act(() => seen?.refresh());
    await settle();
    expect(seen?.loading).toBe(false);
    const release = hold();
    await act(() => setProps({ collection: "alpha", searching: false }));
    expect(view()).toBe(" of 1 loading");
    await release();
    expect(view()).toBe("new of 1");
  });
});

test("a late off-page miss is checked against an overlapping read-back", async () => {
  await mount({ alpha: { a: "old" } });
  await settle();
  const fetchPage = globalThis.fetch;
  let release = () => {};
  const waiting = new Promise<void>((resolve) => {
    release = resolve;
  });
  let entered = false;
  globalThis.fetch = (async (input, init) => {
    if (new URL(String(input)).pathname.endsWith("/alpha/a")) {
      entered = true;
      await waiting;
      return Response.json({ error: "gone" }, { status: 404 });
    }
    return fetchPage(input, init);
  }) as typeof fetch;
  store.alpha = {};
  followed = "a";
  await act(() => seen?.refresh());
  await settle();
  expect(entered).toBe(true);
  const checked: string[] = [];
  await act(() =>
    seen?.applyWrite("a", written("read back"), async (key) => {
      checked.push(key);
      seen?.applyWrite(key, null);
    }),
  );
  release();
  await settle();
  expect(checked).toEqual(["a"]);
  expect(seen?.offPage).toBeUndefined();
});
