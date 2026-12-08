// The upgrade check compares two distinct builds and never overwrites evidence.
import { describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { MODES, prepare } from "../check-dependency-upgrade";
import { MODES as QUALIFIED } from "../native_ci";

describe("prepare", () => {
  test("two identical builds or an existing output are refused", () => {
    const dir = mkdtempSync(join(tmpdir(), "cg-upgrade-test-"));
    try {
      const [a, b, c] = ["a", "b", "c"].map((name) => join(dir, name)) as [string, string, string];
      writeFileSync(a, "previous build");
      writeFileSync(b, "candidate build");
      writeFileSync(c, "previous build");
      const hashes = prepare(a, b, join(dir, "new.json"));
      expect(hashes.previous).not.toBe(hashes.candidate);
      expect(hashes.previous).toMatch(/^[0-9a-f]{64}$/);
      expect(() => prepare(a, c, join(dir, "new.json"))).toThrow("Supply distinct builds");
      expect(() => prepare(a, b, b)).toThrow("new evidence output");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("every persistent storage mode the release qualification runs is upgraded", () => {
    expect(MODES).toEqual(QUALIFIED.filter((mode) => mode !== "memory"));
  });
});
