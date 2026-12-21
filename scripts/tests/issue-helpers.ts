// Shared setup for the ticket tool's tests: a records repository in a
// temporary checkout, the tool run against it, and Git.
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";

export const SCRIPT = resolve(import.meta.dir, "../issue.ts");

export const REGISTRY = `## Issues

| Issue | Priority | Status | Finding |
|---|---|---|---|
| [CG-1](CG-1.md) | P2 | Open | Original defect |

Next available identifier: **CG-2**.
`;
export const ROW = "| [CG-1](CG-1.md) | P2 | Open | Original defect |\n";
export const CG1 = "# CG-1: Original defect\n\n- Status: Open\n- Priority: P2\n";

export type Result = { code: number; out: string; err: string };

/** The tool run in `root`, the records repository at docs/private/ of a checkout. */
export function run(root: string, ...args: string[]): Result {
  return runWith(root, {}, ...args);
}

/** `run` with more environment variables, such as the tool's time zone. */
export function runWith(root: string, env: Record<string, string>, ...args: string[]): Result {
  const result = Bun.spawnSync(["bun", SCRIPT, ...args], {
    cwd: root,
    env: { ...process.env, COGNIGRAPH_ROOT: dirname(dirname(root)), ...env },
  });
  // A run ended by a signal has no exit code; no caller expects -1.
  return {
    code: result.exitCode ?? -1,
    out: result.stdout.toString(),
    err: result.stderr.toString(),
  };
}

/** Several allocators started at once; resolves when all have exited. */
export async function parallel(root: string, titles: string[]): Promise<Result[]> {
  const env = { ...process.env, COGNIGRAPH_ROOT: dirname(dirname(root)) };
  const jobs = titles.map((title) =>
    Bun.spawn(["bun", SCRIPT, "new", title], { cwd: root, env, stdout: "pipe", stderr: "pipe" }),
  );
  return Promise.all(
    jobs.map(async (job) => ({
      code: await job.exited,
      out: await new Response(job.stdout).text(),
      err: await new Response(job.stderr).text(),
    })),
  );
}

export function git(root: string, ...args: string[]): string {
  const result = Bun.spawnSync(["git", ...args], { cwd: root });
  if (result.exitCode !== 0) {
    throw new Error(`git ${args.join(" ")}: ${result.stderr.toString()}`);
  }
  return result.stdout.toString();
}

/** git without the success check, for a merge expected to conflict. */
export function gitStatus(root: string, ...args: string[]): number {
  return Bun.spawnSync(["git", ...args], { cwd: root }).exitCode ?? -1;
}

export function report(out: string) {
  return JSON.parse(out);
}

export const read = (path: string) => readFileSync(path, "utf8");

export function write(path: string, text: string | Uint8Array) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text);
}

/** A temporary folder, removed by the returned function. */
export function scratch(): [string, () => void] {
  const folder = mkdtempSync(join(tmpdir(), "issue-"));
  return [folder, () => rmSync(folder, { recursive: true, force: true })];
}

/** A records repository with CG-1 committed, at <tmp>/code/docs/private. */
export function records(folder: string, options: { branch?: string; ignoreLock?: boolean } = {}) {
  const root = join(folder, "code/docs/private");
  write(join(root, "issues/CG-1.md"), CG1);
  write(join(root, "issues/README.md"), REGISTRY);
  if (options.ignoreLock) write(join(root, ".gitignore"), "/issues/.registry.lock\n");
  git(root, "init", "-q", ...(options.branch ? ["-b", options.branch] : []));
  git(root, "config", "user.email", "t@t");
  git(root, "config", "user.name", "t");
  // Records are committed byte for byte, whatever the user's global Git settings.
  git(root, "config", "core.autocrlf", "false");
  git(root, "add", "-A");
  git(root, "commit", "-qm", "init");
  return root;
}
