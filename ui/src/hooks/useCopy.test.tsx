import { afterEach, beforeAll, expect, test } from "bun:test";
import { reactEnvironment } from "../test/react-env.ts";

let env: Awaited<ReturnType<typeof reactEnvironment>>;
let useCopy: typeof import("./useCopy.ts").useCopy;

beforeAll(async () => {
  env = await reactEnvironment();
  ({ useCopy } = await import("./useCopy.ts"));
});

const unmounts: (() => void)[] = [];
const original = Object.getOwnPropertyDescriptor(globalThis.navigator, "clipboard");
afterEach(() => {
  for (const unmount of unmounts.splice(0)) unmount();
  if (original) Object.defineProperty(globalThis.navigator, "clipboard", original);
  else Reflect.deleteProperty(globalThis.navigator, "clipboard");
});

function setClipboard(value: unknown) {
  Object.defineProperty(globalThis.navigator, "clipboard", { value, configurable: true });
}

let current: ReturnType<typeof useCopy> | undefined;
function Probe({ resetMs }: { resetMs: number }) {
  current = useCopy(resetMs);
  return null;
}

async function mounted(resetMs = 30) {
  const { unmount } = await env.mount(env.React.createElement(Probe, { resetMs }));
  unmounts.push(unmount);
}

async function copy(text: string, select: () => void) {
  await env.React.act(async () => {
    await current?.copy(text, select);
  });
}

test("a copy the browser accepts shows Copied, then returns to idle", async () => {
  const written: string[] = [];
  setClipboard({ writeText: async (text: string) => void written.push(text) });
  await mounted();
  let selected = 0;
  await copy("tok", () => selected++);
  expect(current?.state).toBe("copied");
  expect(written).toEqual(["tok"]);
  expect(selected).toBe(0);
  await env.React.act(() => Bun.sleep(60));
  expect(current?.state).toBe("idle");
});

test("without a clipboard interface the value is selected and no copy is reported", async () => {
  setClipboard(undefined);
  await mounted();
  let selected = 0;
  await copy("tok", () => selected++);
  expect(current?.state).toBe("unavailable");
  expect(selected).toBe(1);
});

test("a rejected write selects the value and reports the failure, not a copy", async () => {
  setClipboard({ writeText: () => Promise.reject(new DOMException("denied", "NotAllowedError")) });
  await mounted();
  let selected = 0;
  await copy("tok", () => selected++);
  expect(current?.state).toBe("failed");
  expect(selected).toBe(1);
  await env.React.act(() => Bun.sleep(60));
  expect(current?.state).toBe("failed");
});

test("a copy that works after a failure clears the failure", async () => {
  setClipboard(undefined);
  await mounted();
  await copy("tok", () => {});
  expect(current?.state).toBe("unavailable");
  setClipboard({ writeText: async () => {} });
  await copy("tok", () => {});
  expect(current?.state).toBe("copied");
});

test("clear forgets a failure, as when the inspector moves to another key", async () => {
  setClipboard(undefined);
  await mounted();
  await copy("tok", () => {});
  expect(current?.state).toBe("unavailable");
  await env.React.act(async () => current?.clear());
  expect(current?.state).toBe("idle");
});
