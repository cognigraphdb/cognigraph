// The server module families stay under the line cap unless an exception says why.
import { afterEach, describe, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { check, FAMILIES, lineCount, SOFT_CAP } from "../check-server-modularity";

let roots: string[] = [];
afterEach(() => {
  for (const root of roots) rmSync(root, { recursive: true, force: true });
  roots = [];
});

function tree(extra: Record<string, number> = {}, exceptions: Record<string, unknown> = {}) {
  const root = mkdtempSync(join(tmpdir(), "cg-modularity-test-"));
  roots.push(root);
  const write = (path: string, lines: number) => {
    const full = join(root, path);
    mkdirSync(dirname(full), { recursive: true });
    writeFileSync(full, "x\n".repeat(lines));
  };
  for (const family of FAMILIES) {
    write(`crates/cognigraph-server/src/${family}/mod.rs`, 10);
    write(`crates/cognigraph-server/src/${family}/tests/mod.rs`, 10);
  }
  for (const [path, lines] of Object.entries(extra)) write(path, lines);
  const policy = join(root, "scripts/policies/server-modularity-exceptions.json");
  mkdirSync(dirname(policy), { recursive: true });
  writeFileSync(policy, JSON.stringify(exceptions));
  return root;
}

const JOB = "crates/cognigraph-server/src/jobs/worker.rs";

describe("check-server-modularity", () => {
  test("lines are counted as Python's splitlines counts them", () => {
    expect(lineCount("")).toBe(0);
    expect(lineCount("a")).toBe(1);
    expect(lineCount("a\n")).toBe(1);
    expect(lineCount("a\nb")).toBe(2);
    expect(lineCount("a\r\nb\r\n")).toBe(2);
    expect(lineCount("\n\n")).toBe(2);
  });

  test("a tree within the cap passes and is inventoried", () => {
    const result = check(tree({ [JOB]: SOFT_CAP }));
    expect(result.errors).toEqual([]);
    expect(result.files).toBe(FAMILIES.length * 2 + 1);
    expect(result.largest_file_lines).toBe(SOFT_CAP);
  });

  test("a file over the cap needs an exception with a reason and room", () => {
    expect(check(tree({ [JOB]: SOFT_CAP + 1 })).errors).toEqual([
      `${JOB}: ${SOFT_CAP + 1} lines exceeds ${SOFT_CAP}; split at a coherent seam`,
    ]);
    const ok = { [JOB]: { max_lines: 500, reason: "synthetic" } };
    expect(check(tree({ [JOB]: 500 }, ok)).errors).toEqual([]);
    for (const exception of [{ max_lines: 499, reason: "synthetic" }, { max_lines: 500 }]) {
      expect(check(tree({ [JOB]: 500 }, { [JOB]: exception })).errors).toEqual([
        `${JOB}: exceeds or lacks its documented exception`,
      ]);
    }
  });

  test("stale or misplaced exceptions are refused", () => {
    const exception = { max_lines: 500, reason: "synthetic" };
    expect(check(tree({ [JOB]: 100 }, { [JOB]: exception })).errors).toEqual([
      `${JOB}: remove the no-longer-needed exception`,
    ]);
    const outside = "crates/cognigraph-server/src/state.rs";
    expect(check(tree({}, { [outside]: exception })).errors).toEqual([
      `exception does not identify an in-scope source file: ${outside}`,
    ]);
  });

  test("an unsplit module or a missing entry point is refused", () => {
    const root = tree({ "crates/cognigraph-server/src/jobs.rs": 10 });
    rmSync(join(root, "crates/cognigraph-server/src/governance/tests/mod.rs"));
    expect(check(root).errors).toEqual([
      "unsplit legacy module: jobs.rs",
      "missing module/test entry point: governance",
    ]);
  });
});
