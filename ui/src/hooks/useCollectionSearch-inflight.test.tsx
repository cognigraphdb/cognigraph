import { afterEach, beforeAll, describe, expect, test } from "bun:test";
import { CogniGraphApi } from "../api/client.ts";
import { normalizeDocument } from "../lib/api-documents.ts";
import { reactEnvironment } from "../test/react-env.ts";

// A write that is still under way when a search starts is acknowledged into
// that search: the callback belongs to the render the write began in, and the
// search on screen may have read the document before the write.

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

const client = () => new CogniGraphApi({ baseUrl: "http://synthetic.invalid", token: "" });
const api = client();
type Props = { api: CogniGraphApi; collection: string; query: string };
let seen: ReturnType<typeof useCollectionSearch> | undefined;
let setProps: (props: Props) => void = () => {};
function Probe({ initial }: { initial: Props }) {
  const [props, set] = env.React.useState(initial);
  setProps = set;
  seen = useCollectionSearch(props.api, props.collection, props.query, "online");
  return null;
}

/** Mounts the hook and returns the callback a write begun now would hold. */
async function writeBegunIn(query: string) {
  const initial = { api, collection: "qa", query };
  const { unmount } = await env.mount(env.React.createElement(Probe, { initial }));
  unmounts.push(unmount);
  const write = seen;
  return (title: string | null) =>
    env.React.act(async () =>
      write?.applyWrite("a", title === null ? null : normalizeDocument({ ...row, title }, "qa")),
    );
}
const show = (props: Partial<Props>) =>
  env.React.act(async () => setProps({ api, collection: "qa", query: "a", ...props }));
const wait = (ms: number) => env.React.act(() => Bun.sleep(ms));

const row = { _key: "a", _id: "qa/a", title: "Original" };
const other = { _key: "b", _id: "qa/b", title: "Mentions a" };
const titles = () => seen?.result?.documents.map((doc) => doc.title);

function gate() {
  let open: () => void = () => {};
  const opened = new Promise<void>((resolve) => {
    open = resolve;
  });
  return { opened, open };
}

/** The exact key and the text search each answer, with the versions stored
 * before the write, when their gate opens. */
function heldSearches() {
  const exact = gate();
  const text = gate();
  globalThis.fetch = (async (url) => {
    if (new URL(String(url)).pathname === "/api/search/text") {
      await text.opened;
      return Response.json({ results: [{ document: other }, { document: row }] });
    }
    await exact.opened;
    return Response.json(row);
  }) as typeof fetch;
  const answer = async (which: { open: () => void }) => {
    which.open();
    await wait(20);
  };
  return { exact: () => answer(exact), text: () => answer(text) };
}

describe("a write acknowledged into a search that started after it", () => {
  test("changes the exact-key document shown and the text result to come", async () => {
    const search = heldSearches();
    const acknowledge = await writeBegunIn("");
    await show({});
    await wait(400);
    await search.exact();
    expect(titles()).toEqual(["Original"]);
    await acknowledge("Saved");
    expect(titles()).toEqual(["Saved"]);
    await search.text();
    expect(titles()).toEqual(["Saved", "Mentions a"]);
  });

  test("applies when neither response has arrived", async () => {
    const search = heldSearches();
    const acknowledge = await writeBegunIn("");
    await show({});
    await wait(400);
    await acknowledge("Saved");
    await search.exact();
    expect(titles()).toEqual(["Saved"]);
    await search.text();
    expect(titles()).toEqual(["Saved", "Mentions a"]);
  });

  test("applies when the text result arrives first", async () => {
    const search = heldSearches();
    const acknowledge = await writeBegunIn("");
    await show({});
    await wait(400);
    await search.text();
    await acknowledge(null);
    await search.exact();
    expect(titles()).toEqual(["Mentions a"]);
  });

  test("applies to another query and to a settled result", async () => {
    const search = heldSearches();
    const acknowledge = await writeBegunIn("first");
    await show({ query: "second" });
    await wait(400);
    await search.exact();
    await search.text();
    expect(titles()).toEqual(["Original", "Mentions a"]);
    await acknowledge("Saved");
    expect(titles()).toEqual(["Saved", "Mentions a"]);
  });

  test("applies to a retry of the same search", async () => {
    const search = heldSearches();
    const acknowledge = await writeBegunIn("a");
    await wait(400);
    await env.React.act(async () => seen?.retry());
    await wait(400);
    await search.exact();
    await acknowledge("Saved");
    await search.text();
    expect(titles()).toEqual(["Saved", "Mentions a"]);
  });

  test("leaves a search of another collection or client alone", async () => {
    for (const elsewhere of [{ collection: "other" }, { api: client() }]) {
      const search = heldSearches();
      const acknowledge = await writeBegunIn("");
      await show(elsewhere);
      await wait(400);
      await search.exact();
      await acknowledge("Saved");
      expect(titles()).toEqual(["Original"]);
      await search.text();
      expect(titles()).toEqual(["Original", "Mentions a"]);
      await acknowledge("Saved");
      expect(titles()).toEqual(["Original", "Mentions a"]);
    }
  });

  test("is not repeated over a search whose requests start after it", async () => {
    const search = heldSearches();
    const acknowledge = await writeBegunIn("");
    await show({});
    // Within the debounce: the responses are read after the write, and may
    // hold a still newer version.
    await acknowledge("Saved");
    await wait(400);
    await search.exact();
    await search.text();
    expect(titles()).toEqual(["Original", "Mentions a"]);
  });
});
