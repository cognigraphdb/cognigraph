// Current releases, compatible resolutions and narrowly reviewed pins.
import { describe, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import {
  assess,
  BUN_PROJECTS,
  type Changes,
  cargoDirect,
  cargoResolution,
  exceptions,
  latest,
  npmDirect,
  resolutions,
} from "../dependency_freshness";
import { rejects } from "./rejects";

const EMPTY: Changes = { cargo: { added: [], removed: [] }, npm: { added: [], removed: [] } };

function folder(): string {
  return mkdtempSync(join(tmpdir(), "cg-dependencies-test-"));
}

function answer(body: unknown, status = 200): typeof fetch {
  return (async () => new Response(JSON.stringify(body), { status })) as unknown as typeof fetch;
}

describe("assess", () => {
  test("a new major direct release and compatible transitive drift both block", () => {
    const direct: [string, string, string][] = [["cargo", "synthetic", "1.0.0"]];
    expect(assess(direct, { "cargo:synthetic": "2.0.0" }, EMPTY, []).passed).toBe(false);
    const changed: Changes = {
      ...EMPTY,
      cargo: { removed: [["indirect", "1.0.0", "x"]], added: [["indirect", "1.0.1", "x"]] },
    };
    expect(assess(direct, { "cargo:synthetic": "1.0.0" }, changed, []).passed).toBe(false);
    // Drift in either direction alone blocks too.
    const added: Changes = { ...EMPTY, npm: { removed: [], added: [["ui", "new", "1"]] } };
    expect(assess(direct, { "cargo:synthetic": "1.0.0" }, added, []).passed).toBe(false);
    const current = assess(direct, { "cargo:synthetic": "1.0.0" }, EMPTY, []);
    expect(current.passed).toBe(true);
    expect(current.direct_updates).toEqual([]);
  });

  test("a pending update is reported with its current and latest versions", () => {
    const result = assess(
      [["npm", "@scope/name", "1.0.0"]],
      { "npm:@scope/name": "1.1.0" },
      EMPTY,
      [],
    );
    expect(result.direct_updates).toEqual([
      { ecosystem: "npm", package: "@scope/name", current: "1.0.0", latest: "1.1.0" },
    ]);
  });

  test("an exact reviewed pin does not cover a newer release", () => {
    const record = {
      ecosystem: "cargo",
      package: "synthetic",
      current: "1.0.0",
      latest: "2.0.0",
      reason: "r",
      decision: "d",
      expires: "2099-01-01",
    };
    const direct: [string, string, string][] = [["cargo", "synthetic", "1.0.0"]];
    const covered = assess(direct, { "cargo:synthetic": "2.0.0" }, EMPTY, [record]);
    expect(covered.passed).toBe(true);
    expect(covered.reviewed_pins).toHaveLength(1);
    expect(() => assess(direct, { "cargo:synthetic": "2.0.1" }, EMPTY, [record])).toThrow("stale");
    // A pin for a package that is already current is stale as well.
    expect(() => assess(direct, { "cargo:synthetic": "1.0.0" }, EMPTY, [record])).toThrow("stale");
  });
});

describe("exceptions", () => {
  const record = {
    ecosystem: "cargo",
    package: "synthetic",
    current: "1",
    latest: "2",
    reason: "Synthetic migration review",
    // The decision is a statement: its record is kept outside the public tree.
    decision: "Owner accepted the pin until the migration lands.",
    expires: "2026-09-15",
  };

  function load(content: unknown, today: string) {
    const dir = folder();
    try {
      const path = join(dir, "exceptions.json");
      writeFileSync(path, JSON.stringify(content));
      return exceptions(path, today);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  }

  test("a pin holds through its expiry day and blocks the day after", () => {
    expect(load([record], "2026-09-14")).toEqual([record]);
    expect(load([record], "2026-09-15")).toEqual([record]);
    expect(() => load([record], "2026-09-16")).toThrow("Expired");
  });

  test("an unexplained, malformed or repeated pin blocks", () => {
    expect(() => load([{ ...record, decision: " " }], "2026-09-14")).toThrow("Incomplete");
    expect(() => load([{ ...record, reason: "" }], "2026-09-14")).toThrow("Incomplete");
    expect(() => load([{ ...record, reason: 1 }], "2026-09-14")).toThrow("Incomplete");
    const { decision: _, ...partial } = record;
    expect(() => load([partial], "2026-09-14")).toThrow("Invalid dependency exception fields");
    expect(() => load([{ ...record, extra: "x" }], "2026-09-14")).toThrow(
      "Invalid dependency exception fields",
    );
    expect(() => load([record, record], "2026-09-14")).toThrow("Duplicate");
    expect(() => load([{ ...record, ecosystem: "pip" }], "2026-09-14")).toThrow("Unknown");
    expect(() => load([{ ...record, expires: "15/09/2026" }], "2026-09-14")).toThrow("expiry");
    expect(() => load([{ ...record, expires: "2026-02-30" }], "2026-02-01")).toThrow("expiry");
    expect(() => load(record, "2026-09-14")).toThrow("must be a list");
  });
});

describe("inventory", () => {
  test("direct dependencies include optional, dev and patched ones but not members", () => {
    const metadata = {
      workspace_members: ["app", "core"],
      packages: [
        { id: "app", name: "app", version: "1" },
        { id: "core", name: "core", version: "1" },
        {
          id: "optional",
          name: "optional",
          version: "2",
          source: "registry+https://github.com/rust-lang/crates.io-index",
        },
        { id: "patched", name: "patched", version: "3", source: null },
        { id: "deep", name: "deep", version: "4", source: null },
      ],
      resolve: {
        nodes: [
          { id: "app", deps: [{ pkg: "core" }, { pkg: "optional" }] },
          { id: "core", deps: [{ pkg: "patched" }, { pkg: "optional" }] },
          { id: "optional", deps: [{ pkg: "deep" }] },
        ],
      },
    };
    expect(cargoDirect(metadata)).toEqual([
      ["cargo", "optional", "2"],
      ["cargo", "patched", "3"],
    ]);
  });

  test("a dependency from another registry or git is refused", () => {
    const metadata = {
      workspace_members: ["app"],
      packages: [
        { id: "app", name: "app", version: "1" },
        { id: "g", name: "g", version: "1", source: "git+https://example.invalid/g" },
      ],
      resolve: { nodes: [{ id: "app", deps: [{ pkg: "g" }] }] },
    };
    expect(() => cargoDirect(metadata)).toThrow("Unsupported dependency registry/source for g");
  });

  test("npm direct dependencies are read from the lock, scoped names included", () => {
    const manifest = {
      dependencies: { prod: "^1" },
      devDependencies: { "@scope/dev": "^2" },
      optionalDependencies: { opt: "^3" },
    };
    const lock = {
      packages: {
        prod: ["prod@1.1.0"],
        "@scope/dev": ["@scope/dev@2.1.0"],
        opt: ["opt@3.0.1"],
        other: ["other@3.0.0"],
      },
    };
    expect(npmDirect(manifest, lock)).toEqual([
      ["npm", "@scope/dev", "2.1.0"],
      ["npm", "opt", "3.0.1"],
      ["npm", "prod", "1.1.0"],
    ]);
    expect(() =>
      npmDirect({ dependencies: { prod: "^1" } }, { packages: { prod: ["other@1"] } }),
    ).toThrow("Unsupported npm lock entry: prod");
    expect(() => npmDirect({ dependencies: { gone: "^1" } }, { packages: {} })).toThrow(
      "Unsupported npm lock entry: gone",
    );
  });

  test("lockfile identities keep their source, workspace and patched ones named as such", () => {
    const dir = folder();
    try {
      const path = join(dir, "Cargo.lock");
      writeFileSync(
        path,
        '[[package]]\nname = "a"\nversion = "1"\nsource = "registry+x"\n\n[[package]]\nname = "b"\nversion = "2"\n',
      );
      expect(cargoResolution(path)).toEqual(
        new Set([
          JSON.stringify(["a", "1", "registry+x"]),
          JSON.stringify(["b", "2", "workspace-or-patch"]),
        ]),
      );
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("resolutions", () => {
  test("resolving updates works on a copy and never changes the candidate's lockfiles", () => {
    const root = folder();
    try {
      for (const name of ["crates/one/target", "vendor", "reports", ...BUN_PROJECTS]) {
        mkdirSync(join(root, name), { recursive: true });
      }
      writeFileSync(join(root, "crates/one/Cargo.toml"), "[package]");
      writeFileSync(join(root, "crates/one/target/huge"), "build output");
      writeFileSync(join(root, "Cargo.toml"), "[workspace]");
      const old = '[[package]]\nname="synthetic"\nversion="1.0.0"\n';
      writeFileSync(join(root, "Cargo.lock"), old);
      for (const project of BUN_PROJECTS) {
        writeFileSync(join(root, project, "package.json"), '{"dependencies":{"synthetic":"^1"}}');
        writeFileSync(join(root, project, "bun.lock"), "candidate bytes");
      }
      const resolved: string[] = [];
      const copied: string[] = [];
      const run = (command: string[], cwd: string) => {
        if (command[0] === "cargo" && command[1] === "metadata") {
          expect(command).toContain("--locked");
          return JSON.stringify({ workspace_members: [], packages: [], resolve: { nodes: [] } });
        }
        expect(cwd.startsWith(root)).toBe(false);
        if (command[0] === "cargo" && command[1] === "update") {
          copied.push(readFileSync(join(cwd, "crates/one/Cargo.toml"), "utf8"));
          expect(() => readFileSync(join(cwd, "crates/one/target/huge"))).toThrow();
          writeFileSync(join(cwd, "Cargo.lock"), old.replace("1.0.0", "1.0.1"));
        }
        if (command[0] === "bun" && command[1] === "update") {
          resolved.push(cwd);
          expect(command).toContain("--ignore-scripts");
          expect(command).toContain("--no-cache");
          expect(command).toContain("--lockfile-only");
          writeFileSync(join(cwd, "bun.lock"), "temporary update");
        }
        return "";
      };
      const bunLock = () => ({ packages: { synthetic: ["synthetic@1.0.0"] } });
      const { changes, direct } = resolutions(join(root, "reports"), { root, run, bunLock });
      expect(changes.cargo.added).toEqual([["synthetic", "1.0.1", "workspace-or-patch"]]);
      expect(changes.cargo.removed).toEqual([["synthetic", "1.0.0", "workspace-or-patch"]]);
      expect(direct).toEqual([["npm", "synthetic", "1.0.0"]]);
      expect(copied).toEqual(["[package]"]);
      expect(readFileSync(join(root, "Cargo.lock"), "utf8")).toBe(old);
      for (const project of BUN_PROJECTS) {
        expect(readFileSync(join(root, project, "bun.lock"), "utf8")).toBe("candidate bytes");
      }
      expect(resolved.map((p) => basename(p)).sort()).toEqual(
        BUN_PROJECTS.map((p) => basename(p)).sort(),
      );
      expect(BUN_PROJECTS).toContain("clients/typescript");
      expect(BUN_PROJECTS).toContain("ui");
      expect(BUN_PROJECTS).toContain("scripts");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

describe("latest", () => {
  test("registry errors are not read as no updates", async () => {
    const offline = (async () => {
      throw new Error("network unavailable");
    }) as unknown as typeof fetch;
    (await rejects(latest("cargo", "synthetic", offline))).toThrow("network unavailable");
    (await rejects(latest("cargo", "synthetic", answer({}, 503)))).toThrow("503");
    (
      await rejects(
        latest(
          "cargo",
          "synthetic",
          answer({ crate: { max_stable_version: null, max_version: "" } }),
        ),
      )
    ).toThrow("No published release for synthetic");
  });

  test("a crate with only prereleases reports its newest prerelease", async () => {
    const fetcher = answer({ crate: { max_stable_version: null, max_version: "2.0.0-rc.1" } });
    expect(await latest("cargo", "synthetic", fetcher)).toBe("2.0.0-rc.1");
    const stable = answer({ crate: { max_stable_version: "1.9.0", max_version: "2.0.0-rc.1" } });
    expect(await latest("cargo", "synthetic", stable)).toBe("1.9.0");
  });

  test("npm releases come from the latest tag, scoped names encoded", async () => {
    let asked = "";
    const fetcher = (async (url: string) => {
      asked = url;
      return new Response(JSON.stringify({ version: "3.1.0" }));
    }) as unknown as typeof fetch;
    expect(await latest("npm", "@scope/name", fetcher)).toBe("3.1.0");
    expect(asked).toBe("https://registry.npmjs.org/%40scope%2Fname/latest");
  });
});
