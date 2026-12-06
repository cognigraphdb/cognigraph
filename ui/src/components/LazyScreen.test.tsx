import { afterEach, beforeAll, expect, test } from "bun:test";
import { Component, type ComponentType, type ReactNode } from "react";
import { elements } from "../test/fake-dom.ts";
import { reactEnvironment } from "../test/react-env.ts";

let env: Awaited<ReturnType<typeof reactEnvironment>>;
let lazyScreen: typeof import("./LazyScreen.tsx").lazyScreen;
let OnDemand: typeof import("./LazyScreen.tsx").OnDemand;

beforeAll(async () => {
  env = await reactEnvironment();
  ({ lazyScreen, OnDemand } = await import("./LazyScreen.tsx"));
});

const unmounts: (() => void)[] = [];
const quiet = console.error;
afterEach(() => {
  for (const unmount of unmounts.splice(0)) unmount();
  console.error = quiet;
});

/** A chunk load the test settles. */
function pendingChunk<P>() {
  let settle: { resolve: (screen: ComponentType<P>) => void; reject: (cause: unknown) => void };
  const promise = new Promise<ComponentType<P>>((resolve, reject) => {
    settle = { resolve, reject };
  });
  // biome-ignore lint/style/noNonNullAssertion: assigned by the executor above
  return { load: () => promise, settle: settle! };
}

async function mounted(element: ReactNode) {
  const result = await env.mount(element as import("react").ReactElement);
  unmounts.push(result.unmount);
  return result.container;
}

function Greeting({ name }: { name: string }) {
  return env.React.createElement("p", null, `screen for ${name}`);
}

const caught: unknown[] = [];

/** Stands for the console's own error handling outside a screen. */
class Outer extends Component<{ children: ReactNode }, { failed: boolean }> {
  override state = { failed: false };
  static getDerivedStateFromError() {
    return { failed: true };
  }
  override componentDidCatch(error: unknown) {
    caught.push(error);
  }
  override render() {
    return this.state.failed
      ? env.React.createElement("p", null, "outer boundary")
      : this.props.children;
  }
}

function Broken(): ReactNode {
  throw new RangeError("render bug");
}

/** The screen as App renders it. */
function onDemand<P extends object>(Screen: ComponentType<P>, props: P) {
  return env.React.createElement(OnDemand, null, env.React.createElement(Screen, props));
}

test("while the chunk loads the screen says so, then shows the screen with its props", async () => {
  const chunk = pendingChunk<{ name: string }>();
  const Screen = lazyScreen(chunk.load);
  const container = await mounted(onDemand(Screen, { name: "ada" }));
  expect(container.textContent).toContain("Loading");
  expect(elements(container, "p").some((p) => p.getAttribute("role") === "status")).toBe(true);

  await env.React.act(async () => chunk.settle.resolve(Greeting));
  expect(container.textContent).toBe("screen for ada");
});

test("a chunk that fails to load shows why and offers a reload, not a blank screen", async () => {
  console.error = () => {};
  const chunk = pendingChunk<{ name: string }>();
  const Screen = lazyScreen(chunk.load);
  const container = await mounted(onDemand(Screen, { name: "ada" }));
  await env.React.act(async () => chunk.settle.reject(new TypeError("Failed to fetch")));

  expect(container.textContent).toContain("could not be loaded");
  expect(container.textContent).toContain("updated");
  const buttons = elements(container, "button");
  expect(buttons.map((button) => button.textContent)).toEqual(["Reload the console"]);
  const alert = elements(container, "div").find((div) => div.getAttribute("role") === "alert");
  expect(alert).toBeDefined();
});

test("a loaded screen that fails while rendering is not reported as a failed load", async () => {
  console.error = () => {};
  caught.length = 0;
  const Screen = lazyScreen(async () => Broken);
  const container = await mounted(env.React.createElement(Outer, null, onDemand(Screen, {})));
  await env.React.act(() => Bun.sleep(5));

  expect(container.textContent).toBe("outer boundary");
  expect(caught).toHaveLength(1);
  expect(caught[0]).toBeInstanceOf(RangeError);
});
