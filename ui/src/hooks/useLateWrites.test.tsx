import { afterEach, beforeAll, describe, expect, test } from "bun:test";
import { CogniGraphApi } from "../api/client.ts";
import { reactEnvironment } from "../test/react-env.ts";

let env: Awaited<ReturnType<typeof reactEnvironment>>;
let hooks: typeof import("./useLateWrites.ts");

beforeAll(async () => {
  env = await reactEnvironment();
  hooks = await import("./useLateWrites.ts");
});

const unmounts: (() => void)[] = [];
afterEach(() => {
  for (const unmount of unmounts.splice(0)) unmount();
});

let heard: string[] = [];
let setLabel: (label: string) => void = () => {};
function Screen({ api }: { api: CogniGraphApi }) {
  const [label, set] = env.React.useState("first");
  setLabel = set;
  hooks.useLateWrites(api, (collection, key) => heard.push(`${label}:${collection}/${key}`));
  return null;
}

const client = () => new CogniGraphApi({ baseUrl: "http://synthetic.invalid", token: "" });

describe("useLateWrites", () => {
  test("a report reaches the screen now shown through the same client, until it closes", async () => {
    const api = client();
    heard = [];
    // Nobody is listening yet.
    hooks.reportLateWrite(api, "alpha", "early");
    const { unmount } = await env.mount(env.React.createElement(Screen, { api }));
    unmounts.push(unmount);
    hooks.reportLateWrite(api, "alpha", "a");
    await env.React.act(async () => setLabel("second"));
    hooks.reportLateWrite(api, "alpha", "b");
    hooks.reportLateWrite(client(), "alpha", "c");
    await unmount();
    hooks.reportLateWrite(api, "alpha", "d");
    expect(heard).toEqual(["first:alpha/a", "second:alpha/b"]);
  });
});
