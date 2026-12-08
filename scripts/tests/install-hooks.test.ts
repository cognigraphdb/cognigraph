// The hook installer never replaces another hook setup.
import { afterEach, describe, expect, test } from "bun:test";
import { chmodSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { install } from "../install-hooks";

let roots: string[] = [];
afterEach(() => {
  for (const root of roots) rmSync(root, { recursive: true, force: true });
  roots = [];
});

function git(root: string, ...args: string[]): string {
  const result = Bun.spawnSync(["git", ...args], { cwd: root });
  return result.stdout.toString().trim();
}

function repository(hook = true): string {
  const root = mkdtempSync(join(tmpdir(), "cg-hooks-test-"));
  roots.push(root);
  git(root, "init", "-q");
  if (hook) {
    mkdirSync(join(root, ".githooks"));
    writeFileSync(join(root, ".githooks/pre-push"), "#!/bin/sh\n");
    chmodSync(join(root, ".githooks/pre-push"), 0o755);
  }
  return root;
}

describe("install-hooks", () => {
  test("installs the tracked hook and is idempotent", () => {
    const root = repository();
    expect(install(root)).toContain("Installed");
    expect(git(root, "config", "--get", "core.hooksPath")).toBe(".githooks");
    expect(install(root)).toContain("Installed");
  });

  test("another hooks path is not replaced", () => {
    const root = repository();
    git(root, "config", "--local", "core.hooksPath", ".husky");
    expect(() => install(root)).toThrow("core.hooksPath differs");
    expect(git(root, "config", "--get", "core.hooksPath")).toBe(".husky");
  });

  test("active hooks in the default directory are not shadowed; samples are ignored", () => {
    const samples = repository();
    mkdirSync(join(samples, ".git/hooks"), { recursive: true });
    writeFileSync(join(samples, ".git/hooks/pre-commit.sample"), "");
    expect(install(samples)).toContain("Installed");

    const active = repository();
    mkdirSync(join(active, ".git/hooks"), { recursive: true });
    writeFileSync(join(active, ".git/hooks/pre-commit.sample"), "");
    writeFileSync(join(active, ".git/hooks/pre-commit"), "#!/bin/sh\n");
    expect(() => install(active)).toThrow("Existing Git hooks need integration: pre-commit");
    expect(git(active, "config", "--get", "core.hooksPath")).toBe("");
  });

  test("a missing or non-executable tracked hook is refused", () => {
    expect(() => install(repository(false))).toThrow("missing or not executable");
    const root = repository();
    chmodSync(join(root, ".githooks/pre-push"), 0o644);
    expect(() => install(root)).toThrow("missing or not executable");
  });
});
