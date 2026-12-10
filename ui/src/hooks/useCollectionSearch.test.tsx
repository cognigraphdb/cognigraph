import { afterEach, beforeAll, describe, expect, test } from "bun:test";
import { CogniGraphApi } from "../api/client.ts";
import { reactEnvironment } from "../test/react-env.ts";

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
function Probe() {
  seen = useCollectionSearch(api, "qa", "wide", "online");
  return null;
}

describe("useCollectionSearch", () => {
  test("shows the exact-key document while the text search runs, still searching", async () => {
    const wide = { _key: "wide", _id: "qa/wide", title: "Wide numbers" };
    const other = { _key: "other", _id: "qa/other", title: "Mentions wide" };
    let release: () => void = () => {};
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    globalThis.fetch = (async (url) => {
      if (new URL(String(url)).pathname === "/api/search/text") {
        await gate;
        return Response.json({ results: [{ document: other }] });
      }
      return Response.json(wide);
    }) as typeof fetch;
    const { unmount } = await env.mount(env.React.createElement(Probe));
    unmounts.push(unmount);

    // Past the 300 ms debounce; the text search is held.
    await env.React.act(() => Bun.sleep(400));
    expect(seen?.result?.documents.map((doc) => doc._key)).toEqual(["wide"]);
    expect(seen?.searching).toBe(true);

    release();
    await env.React.act(() => Bun.sleep(20));
    expect(seen?.result?.documents.map((doc) => doc._key)).toEqual(["wide", "other"]);
    expect(seen?.searching).toBe(false);
  });
});
