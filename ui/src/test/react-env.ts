// One React environment for every component test in the run: the fake
// document and the render counter must exist before `react-dom` loads, and
// test files share one module cache.

import { type FakeDocument, type FakeElement, installFakeDom } from "./fake-dom.ts";
import { installRenderCounter } from "./render-counter.ts";

async function load() {
  const document = installFakeDom();
  const counter = installRenderCounter();
  const React = await import("react");
  const { createRoot } = await import("react-dom/client");

  /** Mount `element` in a fresh container; returns the container and an
   * unmount function. */
  async function mount(element: import("react").ReactElement) {
    const container = document.body.appendChild(document.createElement("div")) as FakeElement;
    const root = createRoot(container as unknown as Element);
    await React.act(async () => root.render(element));
    return { container, unmount: () => React.act(() => root.unmount()) };
  }

  return { document: document as FakeDocument, counter, React, mount };
}

let environment: ReturnType<typeof load> | undefined;

export function reactEnvironment() {
  environment ??= load();
  return environment;
}
