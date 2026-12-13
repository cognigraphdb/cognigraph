// The changelog tests remove every temporary checkout they create, including
// in tests that build more than one.
import { afterEach, expect, test } from "bun:test";
import { mkdtempSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

let isolated: string | undefined;
afterEach(() => {
  if (isolated) rmSync(isolated, { recursive: true, force: true });
  isolated = undefined;
});

test("a run of the changelog tests leaves its temporary directory empty", () => {
  isolated = mkdtempSync(join(tmpdir(), "changelog-cleanup-"));
  const run = Bun.spawnSync({
    cmd: [process.execPath, "test", "tests/changelog.test.ts"],
    cwd: join(import.meta.dir, ".."),
    env: { ...process.env, TMPDIR: isolated },
    stdout: "pipe",
    stderr: "pipe",
  });
  expect(run.exitCode).toBe(0);
  expect(readdirSync(isolated)).toEqual([]);
});
