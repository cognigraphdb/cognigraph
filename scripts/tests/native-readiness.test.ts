// Startup rejection probes: each refused configuration exits with EX_CONFIG,
// names its problem and writes nothing.
import { describe, expect, test } from "bun:test";
import { chmodSync, existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { cases, rejectedConfiguration } from "../check-native-readiness";
import { STARTUP_REJECTIONS } from "../native_ci";

const EDITIONS = ["community", "enterprise"] as const;

function folder(): string {
  return mkdtempSync(join(tmpdir(), "cg-readiness-test-"));
}

type Mode = {
  exit?: number;
  // Exit status for the Enterprise completion, side-view and judge lanes.
  providerExit?: number;
  panic?: boolean;
  write?: boolean;
  tenants?: boolean;
  omit?: string;
  // Exit status for the cases that set a data directory or a CAS source.
  dataDirExit?: number;
  casExit?: number;
};

// A stand-in server that prints every expected message, shaped by mode.json.
function fake(dir: string, edition: (typeof EDITIONS)[number], mode: Mode): string {
  const root = join(dir, "work");
  const messages = cases(edition, root)
    .map((c) => c.message)
    .filter((m) => m !== mode.omit);
  writeFileSync(join(dir, "mode.json"), JSON.stringify({ ...mode, messages }));
  const path = join(dir, "fake-server");
  writeFileSync(
    path,
    `#!/usr/bin/env bun
const mode = await Bun.file(import.meta.dir + "/mode.json").json();
const provider = process.env.COGNIGRAPH_COMPLETION_PROVIDER || process.env.COGNIGRAPH_SIDEVIEWS_PROVIDER || process.env.COGNIGRAPH_JUDGE_MODEL || process.env.COGNIGRAPH_JUDGE_PARTNER_MODEL;
console.error(mode.messages.join("\\n"));
if (mode.panic) console.error("thread 'main' panicked");
if (mode.write) await Bun.write(process.cwd() + "/store.redb", "x");
if (mode.tenants && process.env.COGNIGRAPH_DATA_DIR) await Bun.write(process.env.COGNIGRAPH_DATA_DIR + "/x", "x");
// A real server needs its store path to tell two storage roots apart.
if (!process.env.COGNIGRAPH_NATIVE_PATH?.endsWith("/store.redb")) process.exit(0);
if (mode.dataDirExit !== undefined && process.env.COGNIGRAPH_DATA_DIR) process.exit(mode.dataDirExit);
if (mode.casExit !== undefined && process.env.COGNIGRAPH_ARTIFACT_SOURCE) process.exit(mode.casExit);
process.exit(provider && mode.providerExit !== undefined ? mode.providerExit : (mode.exit ?? 78));
`,
  );
  chmodSync(path, 0o755);
  return path;
}

function attempt(edition: (typeof EDITIONS)[number], mode: Mode) {
  const dir = folder();
  try {
    const binary = fake(dir, edition, mode);
    const root = join(dir, "work");
    Bun.spawnSync(["mkdir", root]);
    return rejectedConfiguration(binary, edition, root, { PATH: process.env.PATH ?? "" });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

describe("cases", () => {
  test("each edition probes as many rejections as the release qualification expects", () => {
    for (const edition of EDITIONS) {
      expect(cases(edition, "/r")).toHaveLength(STARTUP_REJECTIONS[edition] as number);
    }
  });

  test("case names are unique and each sets at least one setting", () => {
    for (const edition of EDITIONS) {
      const list = cases(edition, "/r");
      expect(new Set(list.map((c) => c.name)).size).toBe(list.length);
      for (const c of list) expect(Object.keys(c.config).length).toBeGreaterThan(0);
    }
  });

  test("Community probes its Enterprise-only settings, Enterprise its own refusals", () => {
    const community = cases("community", "/r").map((c) => c.name);
    const enterprise = cases("enterprise", "/r").map((c) => c.name);
    expect(community).toContain("enterprise-directory");
    expect(community).not.toContain("two-storage-roots");
    expect(enterprise).toContain("two-storage-roots");
    expect(enterprise).not.toContain("enterprise-directory");
    for (const lane of [
      "invalid-completion-provider",
      "sideviews-provider-without-key",
      "judge-without-key",
      "partner-judge-without-key",
    ]) {
      expect(enterprise).toContain(lane);
    }
    for (const gemini of [
      "gemini-embeddings-without-credentials",
      "gemini-key-with-vertex",
      "vertex-location-without-project",
      "vertex-unreadable-credentials",
    ]) {
      expect(community).toContain(gemini);
      expect(enterprise).toContain(gemini);
    }
    // The credentials file is named inside the run's own directory, never a real one.
    expect(
      cases("community", "/r").find((c) => c.name === "vertex-unreadable-credentials")?.config,
    ).toEqual({
      COGNIGRAPH_GEMINI_VERTEX_PROJECT: "synthetic-project",
      GOOGLE_APPLICATION_CREDENTIALS: "/r/missing-credentials.json",
    });
    expect(cases("community", "/r").find((c) => c.name === "enterprise-directory")?.config).toEqual(
      {
        COGNIGRAPH_DATA_DIR: "/r/tenants",
      },
    );
  });
});

describe("rejectedConfiguration", () => {
  test("refusals with EX_CONFIG that write nothing are recorded", () => {
    for (const edition of EDITIONS) {
      const records = attempt(edition, {});
      expect(records).toHaveLength(STARTUP_REJECTIONS[edition] as number);
      expect(records[0]).toEqual({
        case: "bootstrap-without-auth",
        exit_nonzero: true,
        expected_error: "COGNIGRAPH_AUTH_ENABLED=true",
        no_storage_created: true,
      });
    }
  });

  test("a start that succeeds or exits without EX_CONFIG fails the probe", () => {
    expect(() => attempt("community", { exit: 0 })).toThrow("bootstrap-without-auth");
    expect(() => attempt("enterprise", { providerExit: 0 })).toThrow("invalid-completion-provider");
    expect(() => attempt("community", { exit: 1 })).toThrow("exit 78");
    // The completion, side-view and judge lanes are settings like any other:
    // a panic (101) or another status is not a refusal.
    expect(() => attempt("enterprise", { providerExit: 101 })).toThrow(
      "invalid-completion-provider: expected exit 78",
    );
    expect(() => attempt("enterprise", { providerExit: 1 })).toThrow("expected exit 78");
  });

  test("only the CAS lanes may stop without EX_CONFIG", () => {
    expect(attempt("enterprise", { casExit: 101 })).toHaveLength(
      STARTUP_REJECTIONS.enterprise as number,
    );
    expect(() => attempt("community", { casExit: 1 })).toThrow("enterprise-cas: expected exit 78");
    expect(() => attempt("community", { dataDirExit: 1 })).toThrow(
      "enterprise-directory: expected exit 78",
    );
    expect(() => attempt("enterprise", { dataDirExit: 1 })).toThrow(
      "two-storage-roots: expected exit 78",
    );
  });

  test("a refusal that panics, writes storage or misses its message fails the probe", () => {
    expect(() => attempt("community", { panic: true })).toThrow("panicked");
    expect(() => attempt("enterprise", { write: true })).toThrow("wrote files");
    expect(() => attempt("community", { tenants: true })).toThrow("tenant storage");
    expect(() => attempt("enterprise", { omit: "must be absolute" })).toThrow("relative-cas-root");
  });

  test("the probe leaves its working folder with only the empty case folders", () => {
    const dir = folder();
    try {
      const binary = fake(dir, "community", {});
      const root = join(dir, "work");
      Bun.spawnSync(["mkdir", root]);
      rejectedConfiguration(binary, "community", root, { PATH: process.env.PATH ?? "" });
      expect(existsSync(join(root, "tenants"))).toBe(false);
      expect(existsSync(join(root, "misspelt-name"))).toBe(true);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
