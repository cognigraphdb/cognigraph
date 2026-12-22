// Test builds are unoptimized, and the server suites hash, sign and serialize
// a great deal: on a four-core runner most of their time went into
// dependencies compiled at opt-level 0. The workspace manifest optimizes those
// few crates in development and test builds. These tests keep that list in
// place, pointing at crates the lockfile really holds, and keep it narrow.
import { describe, expect, test } from "bun:test";
import { resolve } from "node:path";

const root = resolve(import.meta.dir, "../..");

type Override = Record<string, unknown>;
interface Manifest {
  workspace?: { members?: string[] };
  profile?: Record<string, { package?: Record<string, Override> } & Override>;
}

const manifest = Bun.TOML.parse(
  await Bun.file(resolve(root, "Cargo.toml")).text(),
) as unknown as Manifest;
const lock = Bun.TOML.parse(await Bun.file(resolve(root, "Cargo.lock")).text()) as unknown as {
  package: { name: string; source?: string }[];
};
const overrides = manifest.profile?.dev?.package ?? {};

// Where the profile of the Enterprise server tests found the time.
const HOT = [
  "sha2",
  "digest",
  "block-buffer",
  "crypto-common",
  "argon2",
  "blake2",
  "curve25519-dalek",
  "ed25519-dalek",
  "serde_json",
  "serde_core",
];

describe("development and test builds", () => {
  test("optimize the hashing, signature and JSON dependencies", () => {
    for (const name of HOT) expect(overrides[name], name).toEqual({ "opt-level": 3 });
  });

  test("name only third-party crates that the lockfile holds", () => {
    const registry = new Set(lock.package.filter((p) => p.source).map((p) => p.name));
    for (const name of Object.keys(overrides)) expect(registry.has(name), name).toBe(true);
  });

  test("leave the workspace's own crates and every other dependency unoptimized", () => {
    // A wildcard optimizes about 400 crates and adds minutes to a cold build
    // for a few seconds of test time; the workspace crates are rebuilt on
    // every change.
    expect(Object.keys(overrides)).not.toContain("*");
    expect(Object.keys(overrides).length).toBeLessThanOrEqual(HOT.length + 6);
    expect(manifest.profile?.dev?.["opt-level"]).toBeUndefined();
    expect(manifest.profile?.test).toBeUndefined();
  });

  test("keep overflow and debug assertions in the optimized crates", () => {
    for (const [name, override] of Object.entries(overrides)) {
      expect(Object.keys(override), name).toEqual(["opt-level"]);
    }
  });

  test("the release profile is not changed", () => {
    expect(manifest.profile?.release).toBeUndefined();
  });
});
