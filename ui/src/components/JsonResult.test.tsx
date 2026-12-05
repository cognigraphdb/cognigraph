import { afterEach, beforeAll, describe, expect, test } from "bun:test";
import { elements, type FakeElement } from "../test/fake-dom.ts";
import { reactEnvironment } from "../test/react-env.ts";

let env: Awaited<ReturnType<typeof reactEnvironment>>;
let JsonResult: typeof import("./JsonResult.tsx").JsonResult;
let JsonCode: typeof import("./JsonCode.tsx").JsonCode;
let budget: number;

beforeAll(async () => {
  env = await reactEnvironment();
  ({ JsonResult } = await import("./JsonResult.tsx"));
  ({ JsonCode } = await import("./JsonCode.tsx"));
  ({ JSON_LINE_BUDGET: budget } = await import("../lib/json-view.ts"));
  env.counter.watch(JsonResult);
  env.counter.watch(JsonCode);
});

const unmounts: (() => void)[] = [];
afterEach(() => {
  for (const unmount of unmounts.splice(0)) unmount();
});

let pollShell = () => {};

/** The console's shell in miniature: its own state changes on every health
 * or session poll, and what it renders below keeps the same value. With
 * `label`, the result's placeholder text changes with each poll. */
function Shell({ child, label }: { child: "result" | "code"; label?: boolean }) {
  const [polls, setPolls] = env.React.useState(0);
  pollShell = () => setPolls((count) => count + 1);
  const value = env.React.useContext(ValueContext);
  const body =
    child === "result"
      ? env.React.createElement(JsonResult, label ? { value, empty: `poll ${polls}` } : { value })
      : env.React.createElement(JsonCode, { value: String(value) });
  return env.React.createElement("section", { "data-polls": polls }, body);
}

let ValueContext: import("react").Context<unknown>;

async function mountUnderPollingParent(value: unknown, child: "result" | "code", label = false) {
  ValueContext ??= env.React.createContext<unknown>(undefined);
  const { container, unmount } = await env.mount(
    env.React.createElement(
      ValueContext.Provider,
      { value },
      env.React.createElement(Shell, { child, label }),
    ),
  );
  unmounts.push(unmount);
  return { container, poll: () => env.React.act(async () => pollShell()) };
}

/** A result that counts how often it is formatted for display. */
function countedResult(rows: number) {
  const data = Array.from({ length: rows }, (_, index) => ({ _key: `row-${index}`, n: index }));
  const counter = { formatted: 0, value: {} };
  counter.value = {
    toJSON: () => {
      counter.formatted += 1;
      return data;
    },
  };
  return counter;
}

describe("JsonResult", () => {
  test("a poll that changes nothing for the result does not render it again", async () => {
    const result = countedResult(20);
    const before = env.counter.renders(JsonResult);
    const { container, poll } = await mountUnderPollingParent(result.value, "result");
    const nodes = env.document.created;

    for (let index = 0; index < 4; index += 1) await poll();

    expect((container.childNodes[0] as FakeElement).getAttribute("data-polls")).toBe("4");
    expect(env.counter.renders(JsonResult) - before).toBe(1);
    expect(result.formatted).toBe(1);
    expect(env.document.created).toBe(nodes);
  });

  test("a render with the same value does not format it again", async () => {
    const result = countedResult(20);
    const before = env.counter.renders(JsonResult);
    const { poll } = await mountUnderPollingParent(result.value, "result", true);

    for (let index = 0; index < 3; index += 1) await poll();

    expect(env.counter.renders(JsonResult) - before).toBe(4);
    expect(result.formatted).toBe(1);
  });

  test("a result over the line budget renders the budget and offers the rest", async () => {
    // Each row prints as four lines inside the brackets of the array.
    const rows = 5_000;
    const { container } = await mountUnderPollingParent(countedResult(rows).value, "result");
    const total = rows * 4 + 2;

    expect(elements(container, "li")).toHaveLength(budget);
    expect(container.textContent).toContain(
      `Showing the first ${budget.toLocaleString("en-US")} of ${total.toLocaleString("en-US")} lines`,
    );
    const buttons = elements(container, "button").map((button) => button.textContent);
    expect(buttons).toContain("Download full JSON");
  });

  test("a result within the budget renders every line and no download", async () => {
    const { container } = await mountUnderPollingParent(countedResult(3).value, "result");

    expect(elements(container, "li")).toHaveLength(3 * 4 + 2);
    expect(container.textContent).not.toContain("Showing the first");
    expect(elements(container, "button")).toHaveLength(0);
  });
});

describe("JsonCode", () => {
  test("a poll that leaves the text unchanged does not render it again", async () => {
    const before = env.counter.renders(JsonCode);
    const { poll } = await mountUnderPollingParent('{\n  "a": 1\n}', "code");

    for (let index = 0; index < 3; index += 1) await poll();

    expect(env.counter.renders(JsonCode) - before).toBe(1);
  });
});
