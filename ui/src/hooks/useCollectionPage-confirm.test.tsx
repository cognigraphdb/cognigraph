import { afterEach, beforeAll, describe, expect, test } from "bun:test";
import { CogniGraphApi } from "../api/client.ts";
import { CONFIRMATION_WAIT_MS } from "../lib/acknowledged-writes.ts";
import { normalizeDocument } from "../lib/api-documents.ts";
import { reactEnvironment } from "../test/react-env.ts";
import type { GraphDocument } from "../types.ts";

// A page read that disagrees with a read recorded while it was out waits for
// a fresh read of the disputed key. A slow read holds back only that key:
// past a short wait the other rows are shown, and the disputed key shows no
// more than the screen already showed for it until its read lands.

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
let loaded: string[][] = [];
/** The keys each `onLoaded` said were held back. */
let heldBack: string[][] = [];
let observed: string[] = [];
let followed: string | undefined;
let confirmMoved: ((key: string) => Promise<void>) | undefined;
function Probe() {
  seen = useCollectionPage(api, "alpha", {
    page: 1,
    pageSize: 25,
    connected: true,
    searching: false,
    followedKey: () => followed,
    confirmMoved,
    onPage: () => {},
    beginObservation: () => (rows) => {
      observed.push(...rows.map((row) => `${row._key}:${row.title}`));
    },
    onLoaded: (documents, _offPage, unsettled) => {
      loaded.push(documents.map((doc) => doc._key));
      heldBack.push([...(unsettled ?? [])]);
    },
  });
  return null;
}

let store: Record<string, string> = {};
let held: Promise<void> | undefined;
const written = (key: string, title: string) =>
  normalizeDocument({ _key: key, _id: `alpha/${key}`, title }, "alpha");
const rows = () => seen?.documents.map((doc) => `${doc._key}:${doc.title}`);
const wait = (ms: number) => env.React.act(() => Bun.sleep(ms));

async function mount(initial: Record<string, string>, hold = false) {
  followed = undefined;
  confirmMoved = undefined;
  store = initial;
  loaded = [];
  heldBack = [];
  observed = [];
  let release: () => void = () => {};
  held = hold
    ? new Promise<void>((resolve) => {
        release = resolve;
      })
    : undefined;
  globalThis.fetch = (async (input) => {
    const url = new URL(String(input));
    if (url.pathname === "/api/collections") {
      return Response.json({
        collections: [{ name: "alpha", count: Object.keys(store).length }],
      });
    }
    // The rows stored when the read was sent, answered once released.
    const results = Object.entries(store).map(([key, title]) => written(key, title).raw);
    await held;
    return Response.json({ results });
  }) as typeof fetch;
  const { unmount } = await env.mount(env.React.createElement(Probe));
  unmounts.push(unmount);
  return async () => {
    release();
    await wait(20);
  };
}

/** A confirmation read held until `land` records what it read. */
function heldConfirmation() {
  const asked: string[] = [];
  let finish: (stored?: GraphDocument | null) => void = () => {};
  const confirm = (key: string) => {
    asked.push(key);
    return new Promise<void>((resolve) => {
      finish = (stored) => {
        if (stored !== undefined) seen?.applyWrite(key, stored);
        resolve();
      };
    });
  };
  const land = (stored?: GraphDocument | null) =>
    env.React.act(async () => {
      finish(stored);
      await Bun.sleep(20);
    });
  return { asked, confirm, land };
}

describe("a page whose confirmation read is slow", () => {
  test("a first read shows the undisputed rows past the wait and withholds the disputed one", async () => {
    const release = await mount({ a: "one", b: "two" }, true);
    const check = heldConfirmation();
    await env.React.act(async () => seen?.applyWrite("a", written("a", "a read"), check.confirm));
    await release();
    expect(check.asked).toEqual(["a"]);
    expect(seen?.loading).toBe(true);
    await wait(CONFIRMATION_WAIT_MS + 100);
    expect(rows()).toEqual(["b:two"]);
    expect(observed).toEqual(["b:two"]);

    await check.land(written("a", "a confirmed"));
    expect(rows()).toEqual(["a:a confirmed", "b:two"]);
    // Each row is reported once; the confirmed one is a read of its own.
    expect(observed).toEqual(["b:two"]);
    expect(loaded).toEqual([["b"], ["a", "b"]]);
    // The screen keeps a selection of `a` while it is held back.
    expect(heldBack).toEqual([["a"], []]);
  });

  test("a refresh shows the other rows' new versions and keeps the disputed row as shown", async () => {
    await mount({ a: "one", b: "two" });
    await wait(20);
    expect(rows()).toEqual(["a:one", "b:two"]);

    let release: () => void = () => {};
    held = new Promise<void>((resolve) => {
      release = resolve;
    });
    store = { a: "one", b: "two changed" };
    await env.React.act(async () => seen?.refresh());
    const check = heldConfirmation();
    await env.React.act(async () => seen?.applyWrite("a", written("a", "a read"), check.confirm));
    await env.React.act(async () => {
      release();
      await Bun.sleep(20);
    });
    expect(check.asked).toEqual(["a"]);
    expect(rows()).toEqual(["a:a read", "b:two"]);
    await wait(CONFIRMATION_WAIT_MS + 100);
    expect(rows()).toEqual(["a:a read", "b:two changed"]);

    await check.land(null);
    expect(rows()).toEqual(["b:two changed"]);
  });

  test("a confirmation answered within the wait shows one result", async () => {
    const release = await mount({ a: "one", b: "two" }, true);
    const check = heldConfirmation();
    await env.React.act(async () => seen?.applyWrite("a", written("a", "a read"), check.confirm));
    await release();
    await wait(100);
    expect(rows()).toEqual([]);
    await check.land(written("a", "a confirmed"));
    await wait(CONFIRMATION_WAIT_MS + 100);
    expect(rows()).toEqual(["a:a confirmed", "b:two"]);
    expect(loaded).toEqual([["a", "b"]]);
  });
});

for (const outcome of ["missing", "unknown", "changed selection"]) {
  test(`a row followed during another page confirmation moves off-page until verified: ${outcome}`, async () => {
    await mount({ a: "one", b: "two" });
    await wait(20);
    const check = heldConfirmation();
    const moved = heldConfirmation();
    confirmMoved = moved.confirm;
    let release = () => {};
    held = new Promise<void>((resolve) => {
      release = resolve;
    });
    store = { a: "changed", c: "new" };
    await env.React.act(async () => seen?.refresh());
    await env.React.act(async () => seen?.applyWrite("a", written("a", "read"), check.confirm));
    release();
    await wait(30);
    expect(check.asked).toEqual(["a"]);
    followed = "b";
    if (outcome !== "missing") {
      await wait(CONFIRMATION_WAIT_MS + 100);
      expect(rows()).toEqual(["a:read", "c:new"]);
      expect(seen?.offPage?._key).toBe("b");
      if (outcome === "changed selection") followed = "c";
    }
    await check.land(written("a", "verified"));
    expect(rows()).toEqual(["a:verified", "c:new"]);
    expect(seen?.offPage?._key).toBe(outcome === "changed selection" ? undefined : "b");
    expect(moved.asked).toEqual(["b"]);
    expect(observed.filter((row) => row === "b:two")).toHaveLength(1);
    await moved.land(outcome === "missing" ? null : undefined);
    expect(seen?.offPage?._key).toBe(outcome === "unknown" ? "b" : undefined);
  });
}
