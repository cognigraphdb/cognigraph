import { afterEach, beforeAll, describe, expect, test } from "bun:test";
import { CogniGraphApi } from "../api/client.ts";
import { normalizeDocument } from "../lib/api-documents.ts";
import { reactEnvironment } from "../test/react-env.ts";
import type { ConnectionStatus } from "../types.ts";

// Acknowledged documents are kept only for a result that is still to come,
// and only their newest version: editing one row for a whole session must not
// hold a copy per save.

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
type Props = { query: string; connection: ConnectionStatus };
let seen: ReturnType<typeof useCollectionSearch> | undefined;
let setProps: (props: Props) => void = () => {};
function Probe({ initial }: { initial: Props }) {
  const [props, set] = env.React.useState(initial);
  setProps = set;
  seen = useCollectionSearch(api, "qa", props.query, props.connection);
  return null;
}

async function mount(query: string) {
  const root = await env.mount(
    env.React.createElement(Probe, { initial: { query, connection: "online" } }),
  );
  unmounts.push(root.unmount);
  return root;
}
const change = (props: Props) => env.React.act(async () => setProps(props));
const wait = (ms: number) => env.React.act(() => Bun.sleep(ms));

const SAVES = 100;
/** A history holds all of them. The collector scans the stack conservatively
 * and React holds its last renders, so a few survive without one. */
const FEW = SAVES / 4;

/** Saves `key`, or with `distinct` as many documents, keeping weak
 * references only. */
async function saves(key: string, distinct = false) {
  const refs: WeakRef<object>[] = [];
  for (let i = 1; i <= SAVES; i += 1) {
    await env.React.act(async () => {
      const _key = distinct ? `${key}${i}` : key;
      const value = { _key, _id: `qa/${_key}`, title: `save ${i}`, blob: "x".repeat(10_000) };
      const document = normalizeDocument(value, "qa");
      refs.push(new WeakRef(document));
      seen?.applyWrite(_key, document);
    });
  }
  return refs;
}

async function reachable(refs: WeakRef<object>[]) {
  for (let round = 0; round < 3; round += 1) {
    await wait(5);
    Bun.gc(true);
  }
  return refs.filter((ref) => ref.deref() !== undefined).length;
}

const original = { _key: "a", _id: "qa/a", title: "Original" };
const titles = () => seen?.result?.documents.map((doc) => doc.title);

/** The exact key answers at once; the text search answers when told to. */
function heldText() {
  let answer: (response: Response) => void = () => {};
  const text = new Promise<Response>((resolve) => {
    answer = resolve;
  });
  globalThis.fetch = (async (url) =>
    new URL(String(url)).pathname === "/api/search/text"
      ? text
      : Response.json(original)) as typeof fetch;
  return (response: Response) => answer(response);
}

describe("documents kept by useCollectionSearch", () => {
  test("plain browsing keeps none", async () => {
    await mount("");
    expect(await reachable(await saves("a"))).toBeLessThan(FEW);
  });

  test("a pending search keeps the newest version only, and shows it in the late result", async () => {
    const answer = heldText();
    await mount("a");
    await wait(400);
    expect(titles()).toEqual(["Original"]);
    expect(await reachable(await saves("a"))).toBeLessThan(FEW);
    answer(Response.json({ results: [{ document: original }] }));
    await wait(20);
    expect(seen?.searching).toBe(false);
    expect(titles()).toEqual([`save ${SAVES}`]);
  });

  test("a pending search keeps documents it has not shown until its result arrives", async () => {
    const answer = heldText();
    await mount("a");
    await wait(400);
    const refs = await saves("hit", true);
    expect(await reachable(refs)).toBe(SAVES);
    answer(Response.json({ results: [] }));
    await wait(20);
    expect(titles()).toEqual(["Original"]);
    expect(await reachable(refs)).toBeLessThan(FEW);
  });

  test("a settled search keeps what it shows", async () => {
    heldText()(Response.json({ results: [] }));
    await mount("a");
    await wait(400);
    expect(seen?.searching).toBe(false);
    expect(await reachable(await saves("a"))).toBeLessThan(FEW);
    expect(await reachable(await saves("elsewhere", true))).toBeLessThan(FEW);
    expect(titles()).toEqual([`save ${SAVES}`]);
  });

  test("a failed text search releases them", async () => {
    const answer = heldText();
    await mount("a");
    await wait(400);
    const refs = await saves("hit", true);
    answer(Response.json({ error: "index unavailable" }, { status: 500 }));
    await wait(20);
    expect(seen?.result?.errors[0]).toStartWith("Text search failed");
    expect(await reachable(refs)).toBeLessThan(FEW);
  });

  test("an unreadable result releases them", async () => {
    const answer = heldText();
    await mount("a");
    await wait(400);
    const refs = await saves("hit", true);
    answer(Response.json({}));
    await wait(20);
    expect(seen?.searching).toBe(false);
    expect(seen?.result?.errors).toHaveLength(1);
    expect(await reachable(refs)).toBeLessThan(FEW);
  });

  test("a search given up while its request never answers releases them", async () => {
    heldText();
    await mount("a");
    await wait(400);
    const changed = await saves("hit", true);
    await change({ query: "", connection: "online" });
    expect(await reachable(changed)).toBeLessThan(FEW);

    await change({ query: "a", connection: "online" });
    await wait(400);
    const offline = await saves("hit", true);
    await change({ query: "a", connection: "offline" });
    expect(await reachable(offline)).toBeLessThan(FEW);
  });

  test("leaving the screen during a search releases them", async () => {
    heldText();
    const root = await mount("a");
    await wait(400);
    const refs = await saves("hit", true);
    await root.unmount();
    expect(await reachable(refs)).toBeLessThan(FEW);
  });
});
