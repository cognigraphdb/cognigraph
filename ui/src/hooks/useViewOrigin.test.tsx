import { afterEach, beforeAll, describe, expect, test } from "bun:test";
import { CogniGraphApi } from "../api/client.ts";
import { reactEnvironment } from "../test/react-env.ts";

let env: Awaited<ReturnType<typeof reactEnvironment>>;
let useViewOrigin: typeof import("./useViewOrigin.ts").useViewOrigin;

beforeAll(async () => {
  env = await reactEnvironment();
  ({ useViewOrigin } = await import("./useViewOrigin.ts"));
});

const unmounts: (() => void)[] = [];
afterEach(() => {
  for (const unmount of unmounts.splice(0)) unmount();
});

const first = new CogniGraphApi({ baseUrl: "http://synthetic.invalid", token: "one" });
const second = new CogniGraphApi({ baseUrl: "http://synthetic.invalid", token: "two" });
let begin: ReturnType<typeof useViewOrigin> | undefined;
function Probe({ collection, api }: { collection: string; api: CogniGraphApi }) {
  begin = useViewOrigin(collection, api);
  return null;
}

describe("useViewOrigin", () => {
  test("a write begun in one collection is stale once the view shows another", async () => {
    const { rerender, current } = await stateful("alpha", first);
    expect(current()).toBe(true);
    await rerender("beta", first);
    expect(current()).toBe(false);
    // A write begun now belongs to the new view.
    expect(begin?.("k").onScreen()).toBe(true);
  });

  test("returning to the same collection is another visit", async () => {
    // The view that returned has loaded its rows and count again, before or
    // after the write was stored: its answer cannot be applied on top.
    const { rerender, current } = await stateful("alpha", first);
    await rerender("beta", first);
    expect(current()).toBe(false);
    await rerender("alpha", first);
    expect(current()).toBe(false);
    expect(begin?.("k").onScreen()).toBe(true);
  });

  test("rendering the same view again keeps its writes current", async () => {
    const { rerender, current } = await stateful("alpha", first);
    await rerender("alpha", first);
    expect(current()).toBe(true);
  });

  test("a write begun before the screen was closed is stale", async () => {
    const { current, unmount } = await stateful("alpha", first);
    await unmount();
    expect(current()).toBe(false);
  });

  test("acknowledged writes are counted per visit", async () => {
    const { rerender } = await stateful("alpha", first);
    const left = begin?.("k");
    await rerender("beta", first);
    await rerender("alpha", first);
    const now = begin?.("k");
    left?.acknowledge();
    expect(now?.overtaken()).toBe(false);
    begin?.("k").acknowledge();
    expect(now?.overtaken()).toBe(true);
  });

  test("a new client (a new sign-in) makes an earlier write stale", async () => {
    const { rerender, current } = await stateful("alpha", first);
    await rerender("alpha", second);
    expect(current()).toBe(false);
  });

  test("a write is overtaken once another write of its document is acknowledged", async () => {
    await stateful("alpha", first);
    const older = begin?.("k");
    const newer = begin?.("k");
    const another = begin?.("other");
    expect(older?.overtaken()).toBe(false);
    newer?.acknowledge();
    expect(older?.overtaken()).toBe(true);
    expect(another?.overtaken()).toBe(false);
    // A write begun after that acknowledgment is the newest again.
    expect(begin?.("k").overtaken()).toBe(false);
  });

  test("only an acknowledgment that left the document stored rewrites it", async () => {
    // A refusal or deletion that found the document missing overtakes every
    // other request, but agrees with another one that found it missing.
    await stateful("alpha", first);
    const refused = begin?.("k");
    const sibling = begin?.("k");
    refused?.acknowledge("missing");
    expect(sibling?.overtaken()).toBe(true);
    expect(sibling?.rewritten()).toBe(false);
    begin?.("k").acknowledge("missing");
    expect(sibling?.rewritten()).toBe(false);
    begin?.("other").acknowledge();
    expect(sibling?.rewritten()).toBe(false);
    begin?.("k").acknowledge();
    expect(sibling?.rewritten()).toBe(true);
    expect(refused?.rewritten()).toBe(true);
    // A request begun after that save sees nothing newer yet.
    expect(begin?.("k").rewritten()).toBe(false);
  });

  test("the guard is the same function across renders", async () => {
    const { rerender } = await stateful("alpha", first);
    const before = begin;
    await rerender("beta", first);
    expect(begin).toBe(before);
  });
});

type ProbeProps = { collection: string; api: CogniGraphApi };
let setProps: (value: ProbeProps) => void = () => {};
/** One component instance whose props a test can change. */
function Host({ initial }: { initial: ProbeProps }) {
  const [props, set] = env.React.useState(initial);
  setProps = set;
  return env.React.createElement(Probe, props);
}

async function stateful(collection: string, api: CogniGraphApi) {
  const root = await env.mount(env.React.createElement(Host, { initial: { collection, api } }));
  unmounts.push(root.unmount);
  const current = begin?.("k").onScreen ?? (() => false);
  return {
    current,
    unmount: root.unmount,
    rerender: (nextCollection: string, nextApi: CogniGraphApi) =>
      env.React.act(async () => setProps({ collection: nextCollection, api: nextApi })),
  };
}
