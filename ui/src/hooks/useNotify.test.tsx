import { afterEach, beforeAll, expect, test } from "bun:test";
import { reactEnvironment } from "../test/react-env.ts";
import type { Notify } from "../types.ts";

let env: Awaited<ReturnType<typeof reactEnvironment>>;
let useNotify: typeof import("./useNotify.tsx").useNotify;

beforeAll(async () => {
  env = await reactEnvironment();
  ({ useNotify } = await import("./useNotify.tsx"));
});

type Opened = {
  content: unknown;
  duration?: number;
  key?: unknown;
  type?: string;
  onClose?: () => void;
};

const unmounts: (() => void)[] = [];
afterEach(() => {
  for (const unmount of unmounts.splice(0)) unmount();
});

let notify: Notify = () => {};
let opened: Opened[] = [];
const api = { open: (config: Opened) => void opened.push(config) };
function Probe() {
  notify = useNotify(api as never);
  return null;
}

async function mounted() {
  opened = [];
  const { unmount } = await env.mount(env.React.createElement(Probe));
  unmounts.push(unmount);
  return opened;
}

test("every notice opens its own message for 2.6 seconds", async () => {
  const opened = await mounted();
  notify("Graph traversal completed");
  notify("No additional neighbors found from this node", "warning");
  expect(opened.map((o) => [o.content, o.type, o.duration])).toEqual([
    ["Graph traversal completed", "success", 2.6],
    ["No additional neighbors found from this node", "warning", 2.6],
  ]);
  // A shared key would make the second replace the first and inherit its close time.
  expect(opened.map((o) => o.key)).toEqual([undefined, undefined]);
});

test("the same notice raised while it is still on screen is not stacked", async () => {
  const opened = await mounted();
  notify("Session expired — please sign in again", "warning");
  notify("Session expired — please sign in again", "warning");
  notify("Session expired — please sign in again", "warning");
  expect(opened).toHaveLength(1);
});

test("once a notice has closed, the same notice opens again", async () => {
  const opened = await mounted();
  notify("Saved");
  opened[0]?.onClose?.();
  notify("Saved");
  expect(opened.map((o) => o.content)).toEqual(["Saved", "Saved"]);
});

test("the same text with another type is a different notice", async () => {
  const opened = await mounted();
  notify("Copy failed", "error");
  notify("Copy failed", "warning");
  expect(opened.map((o) => o.type)).toEqual(["error", "warning"]);
});

test("a closed notice does not release another one that is still open", async () => {
  const opened = await mounted();
  notify("First");
  notify("Second");
  opened[0]?.onClose?.();
  notify("Second");
  notify("First");
  expect(opened.map((o) => o.content)).toEqual(["First", "Second", "First"]);
});
