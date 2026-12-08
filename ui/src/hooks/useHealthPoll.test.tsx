import { afterEach, beforeAll, describe, expect, test } from "bun:test";
import { reactEnvironment } from "../test/react-env.ts";
import type { HealthSnapshot } from "../types.ts";

let env: Awaited<ReturnType<typeof reactEnvironment>>;
let useHealthPoll: typeof import("./useHealthPoll.ts").useHealthPoll;

const INTERVAL = 20;

beforeAll(async () => {
  env = await reactEnvironment();
  ({ useHealthPoll } = await import("./useHealthPoll.ts"));
  env.counter.watch(Probe);
});

const unmounts: (() => void)[] = [];
afterEach(() => {
  for (const unmount of unmounts.splice(0)) unmount();
});

/** A server whose health answers come from `answers`, the last repeated. */
function server(...answers: HealthSnapshot[]) {
  const api = {
    polls: 0,
    async health() {
      const answer = answers[Math.min(api.polls, answers.length - 1)] as HealthSnapshot;
      api.polls += 1;
      return { ...answer };
    },
  };
  return api;
}

let seen: HealthSnapshot | undefined;

function Probe({ api }: { api: { health(): Promise<HealthSnapshot> } }) {
  seen = useHealthPoll(api, INTERVAL).health;
  return null;
}

async function pollsFor(api: { polls: number }, count: number) {
  await env.React.act(async () => {
    const target = api.polls + count;
    while (api.polls < target) await Bun.sleep(INTERVAL / 2);
    await Bun.sleep(5);
  });
}

const online: HealthSnapshot = { status: "online", service: "cognigraph", latencyMs: 3 };

describe("useHealthPoll", () => {
  test("polls that read the same health do not render again", async () => {
    const api = server(online);
    const { unmount } = await env.mount(env.React.createElement(Probe, { api }));
    unmounts.push(unmount);
    await pollsFor(api, 1);
    const settled = env.counter.renders(Probe);
    expect(seen).toEqual(online);

    await pollsFor(api, 5);

    expect(env.counter.renders(Probe)).toBe(settled);
  });

  test("a poll that reads a change renders it", async () => {
    const offline: HealthSnapshot = { status: "offline", error: "down", latencyMs: 1 };
    const api = server(online, online, offline);
    const { unmount } = await env.mount(env.React.createElement(Probe, { api }));
    unmounts.push(unmount);

    await pollsFor(api, 4);

    expect(seen).toEqual(offline);
  });
});
