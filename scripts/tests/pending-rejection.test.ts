// Rejection assertions must not hang the runner. Under Bun 1.4.5,
// `await expect(promise).rejects…` on a promise that never settles ignores
// the per-test timeout and the whole `bun test` run never ends. The Bun
// suites use a `rejects(promise)` helper that awaits the promise directly;
// these tests run each helper under `bun test` and refuse the old form.
import { describe, expect, test } from "bun:test";
import { mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, relative } from "node:path";

const root = join(import.meta.dir, "../..");

const HELPERS = {
  console: join(root, "ui/src/testing/rejects.ts"),
  "TypeScript client": join(root, "clients/typescript/test/rejects.ts"),
  scripts: join(root, "scripts/tests/rejects.ts"),
};

const SUITES = ["ui/src", "clients/typescript/test", "scripts/tests"];

function fixture(helper: string): string {
  return `import { test } from "bun:test";
import { rejects } from ${JSON.stringify(helper)};

test("a promise that never settles", async () => {
  (await rejects(new Promise(() => {}))).toThrow();
});

test("a promise that resolves", async () => {
  (await rejects(Promise.resolve(1))).toThrow();
});

test("a rejection with another message", async () => {
  (await rejects(Promise.reject(new Error("boom")))).toThrow("another");
});

test("a rejection of another class", async () => {
  (await rejects(Promise.reject(new Error("boom")))).toBeInstanceOf(TypeError);
});

test("a promise that rejects", async () => {
  (await rejects(Promise.reject(new Error("boom")))).toThrow("boom");
  (await rejects(Promise.reject(new Error("boom")))).toThrow(/bo+m/);
  (await rejects(Promise.reject(new TypeError("typed")))).toThrow(TypeError);
  (await rejects(Promise.reject(new TypeError("typed")))).toBeInstanceOf(TypeError);
  (await rejects(Promise.reject(Object.assign(new Error("e"), { status: 409 })))).toMatchObject({
    status: 409,
  });
});
`;
}

describe("rejection helper", () => {
  for (const [suite, helper] of Object.entries(HELPERS)) {
    test(`the ${suite} helper fails a pending promise at the test timeout and the run ends`, () => {
      const dir = mkdtempSync(join(tmpdir(), "cg-pending-rejection-"));
      try {
        writeFileSync(join(dir, "pending.test.ts"), fixture(helper));
        const started = Date.now();
        const run = Bun.spawnSync(["bun", "test", "--timeout", "500", "./pending.test.ts"], {
          cwd: dir,
          stdout: "pipe",
          stderr: "pipe",
          timeout: 60_000,
        });
        const output = `${run.stdout.toString()}${run.stderr.toString()}`;
        expect(run.exitedDueToTimeout).toBe(false);
        expect(Date.now() - started).toBeLessThan(30_000);
        expect(run.exitCode).toBe(1);
        expect(output).toContain("(fail) a promise that never settles");
        expect(output).toContain("timed out after 500ms");
        expect(output).toContain("(fail) a promise that resolves");
        expect(output).toContain("expected the promise to reject, but it resolved");
        expect(output).toContain("(fail) a rejection with another message");
        expect(output).toContain("(fail) a rejection of another class");
        expect(output).toContain("1 pass");
        expect(output).toContain("4 fail");
      } finally {
        rmSync(dir, { recursive: true, force: true });
      }
    }, 70_000);
  }
});

function sources(dir: string): string[] {
  const found: string[] = [];
  for (const name of readdirSync(dir)) {
    if (name === "node_modules") continue;
    const path = join(dir, name);
    if (statSync(path).isDirectory()) found.push(...sources(path));
    else if (/\.(ts|tsx)$/.test(name)) found.push(path);
  }
  return found;
}

/** Line numbers (1-based) that use a `.rejects` matcher: `.rejects.` after
 * a closing parenthesis, or opening a line that continues one. */
function rejectsMatcherLines(text: string): number[] {
  const found: number[] = [];
  text.split("\n").forEach((line, index) => {
    if (/^\s*\.rejects\s*\./.test(line) || /\)\s*\.rejects\s*\./.test(line)) found.push(index + 1);
  });
  return found;
}

test("the guard finds a `.rejects` matcher on one line or continuing one", () => {
  const text = [
    'await expect(p).rejects.toThrow("x");',
    "await expect(",
    "  call(),",
    ").rejects.toBeInstanceOf(Error);",
    "await expect(p)",
    "  .rejects.toMatchObject({});",
    "await assert.rejects(p, Error);",
    '(await rejects(p)).toThrow("x");',
    "// Bun's `.rejects` matchers hang",
  ].join("\n");
  expect(rejectsMatcherLines(text)).toEqual([1, 4, 6]);
});

test("no Bun suite asserts with a `.rejects` matcher", () => {
  const offenders: string[] = [];
  const helperUses: Record<string, number> = {};
  for (const suite of SUITES) {
    helperUses[suite] = 0;
    // This file holds the guard's own examples.
    for (const file of sources(join(root, suite)).filter((f) => f !== import.meta.path)) {
      const text = readFileSync(file, "utf8");
      if (text.includes("(await rejects(")) helperUses[suite]++;
      for (const line of rejectsMatcherLines(text)) {
        offenders.push(`${relative(root, file)}:${line}`);
      }
    }
  }
  expect(offenders).toEqual([]);
  // Every suite scanned is one that asserts rejections, and every suite
  // with a helper is scanned.
  for (const suite of SUITES) expect([suite, (helperUses[suite] ?? 0) > 0]).toEqual([suite, true]);
  for (const helper of Object.values(HELPERS)) {
    const scanned = SUITES.some((suite) => !relative(join(root, suite), helper).startsWith(".."));
    expect([relative(root, helper), scanned]).toEqual([relative(root, helper), true]);
  }
});
