// Shared helpers for the packaged-image checks: commands, readiness, process
// status and packaged files. Every external call goes through `docker` so the
// tests can replace it.
import { resolve } from "node:path";
import { http } from "./probe";

export const ROOT = resolve(import.meta.dir, "../..");
export const RUNTIME_USER = "10001:10001";
// The runtime has no shell or coreutils; checks that need `cat`, `stat`
// or `sh` run in this pinned helper beside the container instead.
export const HELPER =
  "busybox:1.37@sha256:bdf57e528e45e4433820e045b29b4597825a1c9e38353532d90a01445013f82e";

export function require(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

/** A command that failed; the message names the command, never its output or environment. */
export class CommandError extends Error {
  constructor(
    readonly command: string[],
    readonly code: number | null,
  ) {
    super(`${command.join(" ")} exited ${code ?? "on a signal or timeout"}`);
  }
}

type Options = { cwd?: string; env?: Record<string, string | undefined>; timeout?: number };

function spawn(args: string[], options: Options, stdout: "pipe" | "inherit" | "ignore") {
  const result = Bun.spawnSync(args, {
    cwd: options.cwd ?? ROOT,
    env: options.env ?? process.env,
    stdout,
    stderr: "inherit",
    timeout: options.timeout,
  });
  if (result.exitCode !== 0) throw new CommandError(args, result.exitCode);
  return result;
}

export const docker = {
  /** Trimmed standard output; standard error stays on the console. */
  output(...args: string[]): string {
    return spawn(args, {}, "pipe").stdout?.toString().trim() ?? "";
  },
  /** As `output`, with a working directory, environment or timeout. */
  command(args: string[], options: Options & { inherit?: boolean } = {}): string {
    if (options.inherit) {
      spawn(args, options, "inherit");
      return "";
    }
    return spawn(args, options, "pipe").stdout?.toString().trim() ?? "";
  },
  /** Both streams as captured, for binary output and logs. */
  raw(args: string[]): { stdout: Uint8Array; stderr: string } {
    const result = Bun.spawnSync(args, { cwd: ROOT, stdout: "pipe", stderr: "pipe" });
    if (result.exitCode !== 0) throw new CommandError(args, result.exitCode);
    return { stdout: new Uint8Array(result.stdout), stderr: result.stderr.toString() };
  },
  /** Runs for its effect only; output is discarded. */
  quiet(args: string[]): void {
    spawn(args, {}, "ignore");
  },
  sleep(milliseconds: number): Promise<void> {
    return Bun.sleep(milliseconds);
  },
};

/** Waits for the packaged server's database readiness. */
export async function ready(base: string, attempts = 60): Promise<void> {
  for (let attempt = 0; attempt < attempts; attempt++) {
    try {
      await http(base, "/health/database");
      return;
    } catch {
      await docker.sleep(500);
    }
  }
  throw new Error("Packaged server did not become ready");
}

/** The loopback origin a running container publishes for its port 3000. */
export function origin(container: string, containerPort = 3000): string {
  const port = Number.parseInt(
    docker.output("docker", "port", container, `${containerPort}/tcp`).split(":").at(-1) ?? "",
    10,
  );
  require(Number.isInteger(port) && port > 0, `${container}: no published port`);
  return `http://127.0.0.1:${port}`;
}

/** `/proc/1/status` of a running container, read from a helper sharing its PID namespace. */
export function pid1Status(container: string): string {
  return docker.output(
    "docker",
    "run",
    "--rm",
    `--pid=container:${container}`,
    HELPER,
    "cat",
    "/proc/1/status",
  );
}

export function statusField(status: string, name: string): string[] {
  // [ \t]*, not \s*: an empty field must not swallow the newline and read the next line.
  const match = status.match(new RegExp(`^${name}:[ \\t]*(.*)$`, "m"));
  require(match, `/proc/1/status has no ${name} line`);
  return (match[1] as string).split(/\s+/).filter(Boolean);
}

type Member = { name: string; type: string; size: number; mode: number };

function text(bytes: Uint8Array, at: number, length: number): string {
  const field = bytes.subarray(at, at + length);
  const end = field.indexOf(0);
  return new TextDecoder().decode(end < 0 ? field : field.subarray(0, end));
}

/** pax records: "<length> <key>=<value>\n", repeated. */
function paxRecords(bytes: Uint8Array): Record<string, string> {
  const records: Record<string, string> = {};
  const source = new TextDecoder().decode(bytes);
  let at = 0;
  while (at < source.length) {
    const space = source.indexOf(" ", at);
    const length = Number.parseInt(source.slice(at, space), 10);
    require(space > at && length > 0, "Malformed pax header in packaged archive");
    const record = source.slice(space + 1, at + length - 1);
    const equals = record.indexOf("=");
    if (equals > 0) records[record.slice(0, equals)] = record.slice(equals + 1);
    at += length;
  }
  return records;
}

/** Members of a tar stream; pax headers are applied to the entry they describe, not listed. */
export function tarMembers(bytes: Uint8Array): Member[] {
  const members: Member[] = [];
  let pending: Record<string, string> = {};
  let at = 0;
  while (at + 512 <= bytes.length) {
    const header = bytes.subarray(at, at + 512);
    if (header.every((byte) => byte === 0)) break;
    const field = text(header, 124, 12).trim();
    let size = /^[0-7]+$/.test(field) ? Number.parseInt(field, 8) : Number.NaN;
    require(Number.isSafeInteger(size), "Unreadable entry size in packaged archive");
    const flag = header[156] ?? 0;
    const type = flag === 0 ? "0" : String.fromCharCode(flag);
    const data = at + 512;
    if (type !== "x" && type !== "g" && pending.size !== undefined) {
      size = Number.parseInt(pending.size, 10);
      require(Number.isSafeInteger(size), "Unreadable pax size in packaged archive");
    }
    const end = data + Math.ceil(size / 512) * 512;
    require(end <= bytes.length, "Packaged archive is truncated");
    if (type === "x") {
      pending = { ...pending, ...paxRecords(bytes.subarray(data, data + size)) };
    } else if (type !== "g") {
      const prefix = text(header, 345, 155);
      const name =
        pending.path ?? (prefix ? `${prefix}/${text(header, 0, 100)}` : text(header, 0, 100));
      const mode = Number.parseInt(text(header, 100, 8).trim(), 8);
      members.push({ name, type, size, mode });
      pending = {};
    }
    at = end;
  }
  return members;
}

/** Files and folders of an archive that users other than their owner cannot
 * read. `docker cp` itself reads as root and does not notice. */
export function closedToOthers(archive: Uint8Array): string[] {
  const members = tarMembers(archive);
  require(members.length > 0, "The packaged archive is empty");
  return members
    .filter(({ type, mode }) => {
      const needed = type === "5" ? 0o005 : 0o004;
      return (mode & needed) !== needed;
    })
    .map(({ name }) => name);
}

/** `docker cp` streams a tar archive; a present regular file yields one member with data. */
export function packagedFileNonempty(archive: Uint8Array): boolean {
  const members = tarMembers(archive);
  const [member] = members;
  return members.length === 1 && ["0", "7"].includes(member?.type ?? "") && (member?.size ?? 0) > 0;
}
