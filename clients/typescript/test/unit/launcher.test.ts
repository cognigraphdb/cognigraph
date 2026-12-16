/**
 * The live-test launcher leaves nothing behind when a start fails: no
 * process and no `client-live-*` directory, whether the binary cannot be
 * started, the server exits during start-up, or it never becomes ready. The
 * ready timeout bounds the whole wait, whatever the health request does.
 * Stand-in scripts play the server; no CogniGraph binary is needed.
 */
import { afterEach, beforeEach, expect, test } from "bun:test";
import {
  chmodSync,
  existsSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { startServer } from "../live/server.js";
import { rejects } from "../rejects.js";

let parent: string;
let bin: string;
const networkFetch = globalThis.fetch;

beforeEach(() => {
  parent = mkdtempSync(join(tmpdir(), "client-launcher-parent-"));
  bin = mkdtempSync(join(tmpdir(), "client-launcher-bin-"));
});

afterEach(() => {
  globalThis.fetch = networkFetch;
  rmSync(parent, { recursive: true, force: true });
  rmSync(bin, { recursive: true, force: true });
});

function script(name: string, body: string): string {
  const path = join(bin, name);
  writeFileSync(path, `#!/bin/sh\n${body}\n`);
  chmodSync(path, 0o755);
  return path;
}

function alive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

test("a binary that cannot be started leaves no directory", async () => {
  (await rejects(startServer({ binary: join(bin, "absent"), parent }))).toThrow();
  expect(readdirSync(parent)).toEqual([]);
});

test("a server that exits during start-up leaves no directory or store", async () => {
  const binary = script("exits", 'echo data > store.redb\necho "refused to start" >&2\nexit 3');
  (await rejects(startServer({ binary, parent }))).toThrow(/server exited: refused to start/);
  expect(readdirSync(parent)).toEqual([]);
});

/** Answers the launcher's health requests with `reply`; returns the signals they carried. */
function health(reply: (signal: AbortSignal | undefined, call: number) => Promise<Response>) {
  const signals: (AbortSignal | undefined)[] = [];
  globalThis.fetch = ((_: unknown, init?: RequestInit) => {
    const signal = init?.signal ?? undefined;
    signals.push(signal);
    return reply(signal, signals.length);
  }) as typeof globalThis.fetch;
  return signals;
}

const ready = () => new Response("{}", { status: 200 });

/**
 * A start that must time out and leave neither the child nor its directory;
 * returns how long it took. The process ID comes from the launcher, not from
 * the child, which may be stopped before it has run its first instruction.
 */
async function timesOut(readyTimeoutMs: number, body = "exec sleep 5") {
  const binary = script("stand-in", body);
  let pid = 0;
  const started = performance.now();
  const error = await rejects(
    startServer({
      binary,
      parent,
      readyTimeoutMs,
      onSpawn: (child) => {
        pid = child;
      },
    }),
  );
  error.toThrow(/server did not become ready/);
  const elapsed = performance.now() - started;
  expect(pid).toBeGreaterThan(0);
  expect(alive(pid)).toBe(false);
  expect(readdirSync(parent)).toEqual([]);
  return elapsed;
}

test("a server that never becomes ready is stopped and leaves no directory", async () => {
  await timesOut(500);
});

test("a server stopped before its first instruction has ended leaves nothing either", async () => {
  const marker = join(bin, "started");
  await timesOut(100, `sleep 2\necho started > "${marker}"\nexec sleep 5`);
  expect(existsSync(marker)).toBe(false);
});

test("a health request that never settles ends at the deadline, its signal ignored", async () => {
  const signals = health(() => new Promise(() => {}));
  expect(await timesOut(100)).toBeLessThan(3_000);
  expect(signals).toHaveLength(1);
  expect(signals[0]?.aborted).toBe(true);
});

test("a health request that fails when aborted is a timeout, not its abort error", async () => {
  health(
    (signal) =>
      new Promise((_, reject) => {
        signal?.addEventListener("abort", () => reject(signal.reason));
      }),
  );
  expect(await timesOut(100)).toBeLessThan(3_000);
});

test("a success that arrives after the deadline is refused", async () => {
  health(async () => {
    await Bun.sleep(400);
    return ready();
  });
  await timesOut(50);
});

test("a success that arrives before an overdue timer could run is refused", async () => {
  health(async () => {
    Bun.sleepSync(120);
    return ready();
  });
  await timesOut(50);
});

test("an unready answer is asked again until the deadline", async () => {
  const signals = health(async () => new Response("{}", { status: 503 }));
  expect(await timesOut(1_000)).toBeGreaterThanOrEqual(990);
  expect(signals.length).toBeGreaterThan(1);
});

test("a server that becomes ready in time is returned running, and stop removes it", async () => {
  health(async (_, call) => {
    if (call === 1) throw new TypeError("connection refused");
    return call === 2 ? new Response("{}", { status: 503 }) : ready();
  });
  let pid = 0;
  const server = await startServer({
    binary: script("sleeps", "exec sleep 60"),
    parent,
    onSpawn: (child) => {
      pid = child;
    },
  });
  expect(alive(pid)).toBe(true);
  expect(readdirSync(parent)).toHaveLength(1);
  await server.stop();
  expect(alive(pid)).toBe(false);
  expect(readdirSync(parent)).toEqual([]);
});

test("a server that exits while a process it started holds its error output is reported", async () => {
  const holder = join(bin, "holder");
  const binary = script("forks", `sleep 60 &\necho $! > "${holder}"\necho refused >&2\nexit 3`);
  (await rejects(startServer({ binary, parent }))).toThrow(/server exited/);
  // Written before the exit that was just reported, so it is there to read.
  const pid = Number(readFileSync(holder, "utf8").trim());
  expect(alive(pid)).toBe(true);
  process.kill(pid, "SIGKILL");
  expect(readdirSync(parent)).toEqual([]);
});
