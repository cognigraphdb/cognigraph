// Build and qualify both Native release editions; keep each run's diagnostics.
// Usage: bun scripts/native_ci.ts [--output DIR]
import {
  closeSync,
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";
import { serverBuild, serverExecutable } from "./lib/cargo";

const root = resolve(import.meta.dir, "..");
export const MODES = ["memory", "resident-embedded", "resident-sidecar", "paged-sidecar"];
// Keep in step with rejected_configuration in check-native-readiness.py.
export const STARTUP_REJECTIONS: Record<string, number> = { community: 19, enterprise: 21 };

type Report = {
  edition?: string;
  binary_sha256?: string;
  runs?: { mode?: string; checks?: number }[];
  configuration?: unknown[];
};

export function validateReport(path: string, edition: string) {
  const report = JSON.parse(readFileSync(path, "utf8")) as Report;
  const runs = report.runs ?? [];
  const modes = new Set(runs.map((run) => run.mode));
  if (
    report.edition !== edition ||
    modes.size !== MODES.length ||
    !MODES.every((mode) => modes.has(mode)) ||
    runs.length !== MODES.length ||
    !runs.every((run) => (run.checks ?? 0) > 0)
  ) {
    throw new Error("Native report is missing edition or storage-mode coverage");
  }
  const expected = STARTUP_REJECTIONS[edition];
  if ((report.configuration ?? []).length !== expected) {
    throw new Error("Native report is missing startup rejection coverage");
  }
  return {
    checks: runs.reduce((sum, run) => sum + (run.checks ?? 0), 0),
    startup_rejections: expected,
    binary_sha256: report.binary_sha256,
  };
}

function exec(command: string[], log: string, stdout?: string) {
  // One descriptor per file, so stdout and stderr sharing the log interleave.
  const logFd = openSync(log, "w");
  const outFd = stdout ? openSync(stdout, "w") : logFd;
  try {
    const result = Bun.spawnSync(command, { cwd: root, stdout: outFd, stderr: logFd });
    if (result.exitCode !== 0) {
      throw new Error(`${basename(command[0] ?? "")} exited ${result.exitCode}; see ${log}`);
    }
  } finally {
    if (outFd !== logFd) closeSync(outFd);
    closeSync(logFd);
  }
}

export function build(edition: string, directory: string, logs: string): string {
  const messages = join(logs, `${edition}-build.jsonl`);
  exec(serverBuild(edition, true), join(logs, `${edition}-build.log`), messages);
  const binary = join(directory, "cognigraph-server");
  copyFileSync(serverExecutable(readFileSync(messages, "utf8")), binary);
  return binary;
}

export function runtime(binary: string, edition: string, report: string, log: string): void {
  // -I keeps PYTHONOPTIMIZE/PYTHONPATH from changing assertion coverage.
  exec(
    [
      "python3",
      "-I",
      join(root, "scripts/check-native-readiness.py"),
      "--binary",
      binary,
      "--edition",
      edition,
      "--output",
      report,
    ],
    log,
  );
}

export function run(output: string, steps = { build, runtime }): void {
  mkdirSync(output, { recursive: true });
  const captures = mkdtempSync(join(output, "run-"));
  const summary: Record<string, unknown> = {
    status: "running",
    editions: {} as Record<string, unknown>,
    capture_directory: basename(captures),
  };
  console.log(`Native release verification: ${captures}`);
  try {
    for (const edition of ["community", "enterprise"]) {
      console.log(`BUILD + VERIFY Native ${edition}`);
      const temporary = mkdtempSync(join(tmpdir(), `cg-native-ci-${edition}-`));
      try {
        const binary = steps.build(edition, temporary, captures);
        const report = join(captures, `${edition}.json`);
        steps.runtime(binary, edition, report, join(captures, `${edition}-runtime.log`));
        const result = validateReport(report, edition);
        (summary.editions as Record<string, unknown>)[edition] = result;
        console.log(`PASS Native ${edition}: ${JSON.stringify(result)}`);
      } finally {
        rmSync(temporary, { recursive: true, force: true });
      }
    }
    summary.status = "passed";
  } catch (error) {
    summary.status = "failed";
    summary.error = (error as Error).message;
    throw error;
  } finally {
    writeFileSync(join(captures, "summary.json"), `${JSON.stringify(summary, null, 2)}\n`);
    console.log(`Native diagnostics retained in ${captures}`);
  }
}

if (import.meta.main) {
  const at = Bun.argv.indexOf("--output");
  const output = resolve(
    at > 0 && Bun.argv[at + 1] ? (Bun.argv[at + 1] as string) : join(root, "target/ci/native"),
  );
  try {
    run(output);
  } catch (error) {
    console.error((error as Error).message);
    process.exit(1);
  }
}
