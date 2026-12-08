// Install this checkout's tracked Git hooks without replacing another hook setup.
// Usage: bun scripts/install-hooks.ts
import { existsSync, readdirSync, statSync } from "node:fs";
import { isAbsolute, join, resolve } from "node:path";

function git(root: string, args: string[]) {
  const result = Bun.spawnSync(["git", ...args], { cwd: root });
  return { code: result.exitCode, stdout: result.stdout.toString().trim() };
}

/** Point `core.hooksPath` at `.githooks`, refusing to replace another setup. */
export function install(root: string): string {
  const current = git(root, ["config", "--get", "core.hooksPath"]);
  if (current.code !== 0 && current.code !== 1) {
    throw new Error("Cannot inspect existing Git hook configuration");
  }
  if (current.stdout && current.stdout !== ".githooks") {
    throw new Error("Existing core.hooksPath differs; integrate it before installing");
  }
  if (!current.stdout) {
    const located = git(root, ["rev-parse", "--git-path", "hooks"]);
    if (located.code !== 0) throw new Error("Cannot locate the Git hooks directory");
    const hooks = isAbsolute(located.stdout) ? located.stdout : join(root, located.stdout);
    const active = existsSync(hooks)
      ? readdirSync(hooks).filter(
          (name) => !name.endsWith(".sample") && statSync(join(hooks, name)).isFile(),
        )
      : [];
    if (active.length) throw new Error(`Existing Git hooks need integration: ${active.join(", ")}`);
  }
  const hook = join(root, ".githooks/pre-push");
  if (!existsSync(hook) || !statSync(hook).isFile() || !(statSync(hook).mode & 0o111)) {
    throw new Error("Tracked pre-push hook is missing or not executable");
  }
  if (git(root, ["config", "--local", "core.hooksPath", ".githooks"]).code !== 0) {
    throw new Error("Could not set core.hooksPath");
  }
  return "Installed .githooks/pre-push for this checkout";
}

if (import.meta.main) {
  try {
    console.log(install(resolve(import.meta.dir, "..")));
  } catch (error) {
    console.error((error as Error).message);
    process.exit(1);
  }
}
