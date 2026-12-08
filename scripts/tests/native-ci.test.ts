// Native acceptance orchestration must retain failures and reject incomplete reports.
import { describe, expect, test } from "bun:test";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { MODES, run, STARTUP_REJECTIONS, validateReport } from "../native_ci";

function report() {
  return {
    edition: "community",
    binary_sha256: "synthetic",
    runs: MODES.map((mode) => ({ mode, checks: 1 })),
    configuration: Array.from({ length: STARTUP_REJECTIONS.community as number }, () => ({})),
  };
}

function folder(): string {
  return mkdtempSync(join(tmpdir(), "cg-native-ci-test-"));
}

describe("validateReport", () => {
  test("a success exit without every mode or rejection case cannot qualify a binary", () => {
    const dir = folder();
    try {
      const path = join(dir, "report.json");
      type R = ReturnType<typeof report>;
      const mutations: ((r: R) => void)[] = [
        (r) => r.runs.pop(),
        (r) => r.runs.push(r.runs[0] as R["runs"][number]),
        (r) => {
          (r.runs[0] as R["runs"][number]).checks = 0;
        },
        (r) => {
          r.edition = "enterprise";
        },
        (r) => r.configuration.pop(),
        (r) => r.configuration.push({}),
      ];
      for (const mutate of mutations) {
        const value = report();
        mutate(value);
        writeFileSync(path, JSON.stringify(value));
        expect(() => validateReport(path, "community")).toThrow();
      }
      writeFileSync(path, JSON.stringify(report()));
      expect(validateReport(path, "community")).toEqual({
        checks: MODES.length,
        startup_rejections: 19,
        binary_sha256: "synthetic",
      });
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("expects the readiness script's case counts per edition", () => {
    expect(STARTUP_REJECTIONS).toEqual({ community: 19, enterprise: 21 });
  });
});

describe("run", () => {
  test("a failed build is retained and stops the later edition", () => {
    const dir = folder();
    try {
      let builds = 0;
      expect(() =>
        run(dir, {
          build: () => {
            builds++;
            throw new Error("synthetic failed build");
          },
          runtime: () => {},
        }),
      ).toThrow("failed build");
      expect(builds).toBe(1);
      const [capture] = readdirSync(dir).filter((name) => name.startsWith("run-"));
      const summary = JSON.parse(
        readFileSync(join(dir, capture as string, "summary.json"), "utf8"),
      );
      expect(summary.status).toBe("failed");
      expect(summary.error).toContain("synthetic failed build");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a runtime failure is retained without reusing an earlier capture", () => {
    const dir = folder();
    try {
      const steps = {
        build: () => "/synthetic/server",
        runtime: (_binary: string, _edition: string, _report: string, log: string) => {
          writeFileSync(log, "synthetic runtime output\n");
          throw new Error("synthetic runtime failure");
        },
      };
      for (let i = 0; i < 2; i++) expect(() => run(dir, steps)).toThrow("runtime failure");
      const captures = readdirSync(dir).filter((name) => name.startsWith("run-"));
      expect(captures.length).toBe(2);
      for (const capture of captures) {
        expect(existsSync(join(dir, capture, "summary.json"))).toBe(true);
        expect(existsSync(join(dir, capture, "community-runtime.log"))).toBe(true);
      }
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a passing run records both editions", () => {
    const dir = folder();
    try {
      run(dir, {
        build: () => "/synthetic/server",
        runtime: (_binary, edition, path) => {
          writeFileSync(
            path,
            JSON.stringify({
              ...report(),
              edition,
              configuration: Array.from(
                { length: STARTUP_REJECTIONS[edition] as number },
                () => ({}),
              ),
            }),
          );
        },
      });
      const [capture] = readdirSync(dir);
      const summary = JSON.parse(
        readFileSync(join(dir, capture as string, "summary.json"), "utf8"),
      );
      expect(summary.status).toBe("passed");
      expect(Object.keys(summary.editions)).toEqual(["community", "enterprise"]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
