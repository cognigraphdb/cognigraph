/**
 * The live-test launcher leaves nothing behind when a start fails: no
 * process and no `client-live-*` directory, whether the binary cannot be
 * started, the server exits during start-up, or it never becomes ready.
 * Stand-in scripts play the server; no CogniGraph binary is needed.
 */
import { afterEach, beforeEach, expect, test } from "bun:test";
import { chmodSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { startServer } from "../live/server.js";
import { rejects } from "../rejects.js";

let parent: string;
let bin: string;

beforeEach(() => {
  parent = mkdtempSync(join(tmpdir(), "client-launcher-parent-"));
  bin = mkdtempSync(join(tmpdir(), "client-launcher-bin-"));
});

afterEach(() => {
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

test("a server that never becomes ready is stopped and leaves no directory", async () => {
  const pidFile = join(bin, "pid");
  const binary = script("hangs", `echo $$ > "${pidFile}"\nexec sleep 60`);
  (await rejects(startServer({ binary, parent, readyTimeoutMs: 500 }))).toThrow(
    /server did not become ready/,
  );
  const pid = Number(readFileSync(pidFile, "utf8").trim());
  expect(pid).toBeGreaterThan(0);
  expect(alive(pid)).toBe(false);
  expect(readdirSync(parent)).toEqual([]);
});
