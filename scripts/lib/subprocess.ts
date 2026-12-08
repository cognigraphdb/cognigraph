// Python's subprocess as the push gate used it: check_output in text mode
// (strict UTF-8, universal newlines, stderr passed through), run(check=True)
// with every stream passed through, and the same error texts.
import { constants } from "node:os";
import { repr, strip } from "./pystd";

/** subprocess.CalledProcessError, with Python's message. */
export class CalledProcessError extends Error {
  constructor(
    readonly command: string[],
    readonly returncode: number,
    signal?: string,
  ) {
    const shown = `[${command.map(repr).join(", ")}]`;
    const number = signal ? (constants.signals as Record<string, number>)[signal] : undefined;
    super(
      signal
        ? `Command '${shown}' died with <Signals.${signal}: ${number}>.`
        : `Command '${shown}' returned non-zero exit status ${returncode}.`,
    );
  }
}

const strict = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

// Bun hands a child the environment the process started with unless it is
// given one; Python hands over os.environ as it is now. The push gate removes
// its mode variables before the suites run, so the current one is passed, and
// the program is looked up on the current PATH.
function spawn(command: string[], options: Parameters<typeof Bun.spawnSync>[1]) {
  try {
    return Bun.spawnSync(command, { ...options, env: { ...process.env } });
  } catch {
    // Python's FileNotFoundError for a program that is not on PATH.
    throw new Error(`[Errno 2] No such file or directory: ${repr(command[0] ?? "")}`);
  }
}

function check(command: string[], result: ReturnType<typeof Bun.spawnSync>) {
  if (result.signalCode) {
    const signal = String(result.signalCode);
    const number = (constants.signals as Record<string, number>)[signal] ?? 1;
    throw new CalledProcessError(command, -number, signal);
  }
  if (result.exitCode !== 0) throw new CalledProcessError(command, result.exitCode ?? 1);
}

/** subprocess.check_output(command, cwd=cwd, text=True).strip() */
export function output(cwd: string, command: string[]): string {
  const result = spawn(command, { cwd, stdin: "inherit", stdout: "pipe", stderr: "inherit" });
  check(command, result);
  return strip(strict.decode(result.stdout).replace(/\r\n?/g, "\n"));
}

/** subprocess.run(command, cwd=cwd, check=True), streams passed through. */
export function run(cwd: string, command: string[]): void {
  check(command, spawn(command, { cwd, stdin: "inherit", stdout: "inherit", stderr: "inherit" }));
}

/** subprocess.run(command, cwd=cwd, capture_output=True).returncode: minus the signal number when killed. */
export function returncode(cwd: string, command: string[]): number {
  const result = spawn(command, { cwd, stdin: "inherit", stdout: "pipe", stderr: "pipe" });
  if (result.signalCode) {
    return -((constants.signals as Record<string, number>)[String(result.signalCode)] ?? 1);
  }
  return result.exitCode ?? 1;
}
