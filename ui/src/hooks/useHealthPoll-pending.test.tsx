import { afterEach, beforeAll, expect, test } from "bun:test";
import { reactEnvironment } from "../test/react-env.ts";
import type { HealthSnapshot } from "../types.ts";

let env: Awaited<ReturnType<typeof reactEnvironment>>;
let useHealthPoll: typeof import("./useHealthPoll.ts").useHealthPoll;

const INTERVAL = 20;

beforeAll(async () => {
  env = await reactEnvironment();
  ({ useHealthPoll } = await import("./useHealthPoll.ts"));
});

const unmounts: (() => void)[] = [];
afterEach(() => {
  for (const unmount of unmounts.splice(0)) unmount();
});

/** A server whose health probes stay pending until the test answers them. */
function stalledServer() {
  const waiting: ((answer: HealthSnapshot) => void)[] = [];
  return {
    waiting,
    calls: () => waiting.length,
    health: () => new Promise<HealthSnapshot>((resolve) => waiting.push(resolve)),
  };
}

type Source = { health(): Promise<HealthSnapshot> };
let seen: HealthSnapshot | undefined;
let switchTo: ((api: Source) => void) | undefined;

function Probe({ initial, interval = INTERVAL }: { initial: Source; interval?: number }) {
  const [api, setApi] = env.React.useState<Source>(initial);
  switchTo = (next) => setApi(() => next);
  seen = useHealthPoll(api, interval).health;
  return null;
}

const wait = (ms: number) => env.React.act(() => Bun.sleep(ms));
const online: HealthSnapshot = { status: "online", database: "connected", latencyMs: 2 };
const offline: HealthSnapshot = { status: "offline", error: "down", latencyMs: 2 };

test("a probe that has not answered is not started again by later polls", async () => {
  const api = stalledServer();
  const { unmount } = await env.mount(env.React.createElement(Probe, { initial: api }));
  unmounts.push(unmount);

  await wait(INTERVAL * 6);
  expect(api.calls()).toBe(1);
  expect(seen?.status).toBe("checking");

  await env.React.act(async () => api.waiting[0]?.(online));
  expect(seen).toEqual(online);
  await wait(INTERVAL * 3);
  expect(api.calls()).toBeGreaterThan(1);
});

test("an answer about a server the console has left is not shown", async () => {
  // One poll per server: no later poll can hide the stale answer.
  const left = stalledServer();
  const { unmount } = await env.mount(
    env.React.createElement(Probe, { initial: left, interval: 60_000 }),
  );
  unmounts.push(unmount);
  await wait(INTERVAL);

  const current = { health: async () => ({ ...online }) };
  await env.React.act(async () => switchTo?.(current));
  await wait(INTERVAL);
  expect(seen).toEqual(online);

  await env.React.act(async () => left.waiting[0]?.(offline));
  expect(left.calls()).toBe(1);
  expect(seen).toEqual(online);
});
