// Incoming check: account for open pull requests before and after CI without
// merging or changing source files. `task incoming` runs it in CI and the push
// gate runs it around qualification; `--mode compare` refuses when the
// candidate, develop or any PR head or target moved since the snapshot. The
// command line is read as Python 3.13's argparse read it.
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { openPrs, verify } from "./lib/incoming";
import { dumps, get, item, type Json, parseTyped, pyEqual } from "./lib/pyjson";
import { onPath, purePath, readText, repr } from "./lib/pystd";
import { output, returncode } from "./lib/subprocess";

const GITHUB =
  /^(?:git@github\.com:|https:\/\/github\.com\/|ssh:\/\/git@github\.com\/)([^/]+\/[^/]+?)(?:\.git)?$/;
const ROOT = resolve(import.meta.dir, "..");

interface IncomingGate {
  ROOT: string;
  DEFAULT_SNAPSHOT: string;
  output(...args: string[]): string;
  require(condition: unknown, message: string): void;
  ancestor(base: string, tip: string): boolean;
  included(sha: string, tip: string): boolean;
  repository(): string;
  inspect(): Json;
  compare(previous: Json, current: Json): void;
  main(mode: string, path?: string): void;
}

export const gate: IncomingGate = {
  ROOT,
  DEFAULT_SNAPSHOT: join(ROOT, "target/ci/incoming.json"),

  output(...args: string[]): string {
    return output(gate.ROOT, args);
  },

  require(condition: unknown, message: string): void {
    if (!condition) throw new Error(message);
  },

  ancestor(base: string, tip: string): boolean {
    const code = returncode(gate.ROOT, ["git", "merge-base", "--is-ancestor", base, tip]);
    gate.require(code === 0 || code === 1, "Missing Git history for incoming-work check");
    return code === 0;
  },

  /** merge-base --is-ancestor without the history check: a missing object is not included. */
  included(sha: string, tip: string): boolean {
    return returncode(gate.ROOT, ["git", "merge-base", "--is-ancestor", sha, tip]) === 0;
  },

  repository(): string {
    const match = GITHUB.exec(gate.output("git", "remote", "get-url", "origin"));
    gate.require(
      match !== null,
      "Incoming gate requires a GitHub origin without embedded credentials",
    );
    return (match as RegExpExecArray)[1] as string;
  },

  inspect(): Json {
    const repo = gate.repository();
    const head = gate.output("git", "rev-parse", "HEAD");
    // Fetch only the integration base. Candidate history comes from fetch-depth: 0.
    gate.output("git", "fetch", "--quiet", "--no-tags", "origin", "refs/heads/develop");
    const base = gate.output("git", "rev-parse", "FETCH_HEAD");
    gate.require(
      gate.ancestor(base, head),
      "Candidate does not include current develop; integrate and requalify",
    );
    const list = (...args: string[]) => gate.output(...args);
    const prs = openPrs(repo, list);
    const details: Json[] = [];
    for (const [number, sha, target] of prs) {
      const detail = parseTyped(
        gate.output(
          "gh",
          "pr",
          "view",
          String(number),
          "--repo",
          repo,
          "--json",
          "number,url,title,isDraft,headRefOid,baseRefName,reviewDecision,statusCheckRollup",
        ),
      );
      const now = [item(detail, "headRefOid"), item(detail, "baseRefName")];
      gate.require(pyEqual(now, [sha, target]), `PR #${number} changed while being inspected`);
      details.push(detail);
    }
    gate.require(pyEqual(openPrs(repo, list), prs), "Incoming PRs changed during inspection");
    return {
      repository: repo,
      candidate: head,
      develop: base,
      prs: prs.map((pr) => [...pr]),
      details,
    };
  },

  /** Check states change during our own CI; identities and targets must not. */
  compare(previous: Json, current: Json): void {
    for (const key of ["repository", "candidate", "develop", "prs"]) {
      gate.require(
        pyEqual(get(previous, key), item(current, key)),
        `Incoming gate snapshot changed (${key}); review and rerun qualification`,
      );
    }
  },

  main(mode: string, path: string = gate.DEFAULT_SNAPSHOT): void {
    const current = gate.inspect();
    const file = purePath(path);
    if (mode === "compare") gate.compare(parseTyped(onPath(file, () => readText(file))), current);
    const folder = dirname(file);
    onPath(folder, () => mkdirSync(folder, { recursive: true }));
    onPath(file, () =>
      writeFileSync(file, `${dumps(current, { indent: 2, ensureAscii: true })}\n`),
    );
    // Save review/check details even when an unprocessed PR blocks qualification.
    // Missing objects for unintegrated PRs require a disposition, not automatic inclusion.
    const candidate = item(current, "candidate");
    verify(item(current, "prs"), candidate, gate.ROOT, (sha, tip) => gate.included(sha, tip));
    for (const detail of item(current, "details")) {
      if (gate.included(item(detail, "headRefOid"), candidate)) {
        gate.require(
          !pyEqual(item(detail, "reviewDecision"), "CHANGES_REQUESTED"),
          `PR #${item(detail, "number")} has unresolved requested changes`,
        );
      }
    }
    console.log(
      `PASS incoming: ${item(current, "prs").length} open PRs accounted for; ` +
        `develop ${item(current, "develop")}; details: ${file}`,
    );
  },
};

// The command line, as argparse's HelpFormatter lays it out.
const PROG = "check-incoming.ts";
const DESCRIPTION = "Check incoming PRs before/after CI without merging or changing source files.";
const CHOICES = ["snapshot", "compare"];
const PARTS = ["[-h]", "[--mode {snapshot,compare}]", "[--snapshot SNAPSHOT]"];

/** shutil.get_terminal_size().columns - 2 */
function width(): number {
  const columns = Number.parseInt(process.env.COLUMNS ?? "", 10);
  const usable =
    Number.isInteger(columns) && columns > 0 && /^\s*[+-]?\d+\s*$/.test(process.env.COLUMNS ?? "")
      ? columns
      : process.stdout.isTTY && process.stdout.columns
        ? process.stdout.columns
        : 80;
  return usable - 2;
}

/** textwrap.wrap without hyphen breaks: words longer than the width are cut. */
function wrap(text: string, size: number): string[] {
  const lines: string[] = [];
  let line = "";
  for (let word of text.split(/\s+/).filter(Boolean)) {
    while (word.length > size) {
      const room = line ? size - line.length - 1 : size;
      if (room <= 0) {
        lines.push(line);
        line = "";
        continue;
      }
      lines.push(line ? `${line} ${word.slice(0, room)}` : word.slice(0, room));
      line = "";
      word = word.slice(room);
    }
    if (!line) line = word;
    else if (line.length + 1 + word.length <= size) line += ` ${word}`;
    else {
      lines.push(line);
      line = word;
    }
  }
  if (line) lines.push(line);
  return lines;
}

export function usage(): string {
  const textWidth = Math.max(width(), 11);
  const prefix = "usage: ";
  const all = [PROG, ...PARTS].join(" ");
  if (prefix.length + all.length <= textWidth) return `${prefix}${all}\n`;
  const lines = (parts: string[], indent: string, first?: string) => {
    const out: string[] = [];
    let line: string[] = [];
    let length = (first ?? indent).length - 1;
    for (const part of parts) {
      if (length + 1 + part.length > textWidth && line.length) {
        out.push(indent + line.join(" "));
        line = [];
        length = indent.length - 1;
      }
      line.push(part);
      length += part.length + 1;
    }
    if (line.length) out.push(indent + line.join(" "));
    if (first !== undefined) out[0] = (out[0] as string).slice(indent.length);
    return out;
  };
  let body: string[];
  if (prefix.length + PROG.length <= 0.75 * textWidth) {
    const indent = " ".repeat(prefix.length + PROG.length + 1);
    body = lines([PROG, ...PARTS], indent, prefix);
  } else {
    body = [PROG, ...lines(PARTS, " ".repeat(prefix.length))];
  }
  return `${prefix}${body.join("\n")}\n`;
}

export function help(): string {
  const size = width();
  const position = Math.min(27 + 2, Math.min(24, Math.max(size - 20, 4)));
  const helpWidth = Math.max(size - position, 11);
  const actionWidth = position - 2 - 2;
  const invocation = (name: string, text?: string) => {
    if (!text) return [`  ${name}`];
    const lines = wrap(text, helpWidth);
    const first =
      name.length <= actionWidth
        ? [`  ${name.padEnd(actionWidth)}  ${lines[0]}`]
        : [`  ${name}`, `${" ".repeat(position)}${lines[0]}`];
    return [...first, ...lines.slice(1).map((line) => `${" ".repeat(position)}${line}`)];
  };
  return [
    usage().trimEnd(),
    "",
    ...wrap(DESCRIPTION, Math.max(size, 11)),
    "",
    "options:",
    ...invocation("-h, --help", "show this help message and exit"),
    ...invocation("--mode {snapshot,compare}"),
    ...invocation("--snapshot SNAPSHOT"),
    "",
  ].join("\n");
}

export class UsageError extends Error {}
export class HelpRequested extends Error {}

/** looks like an option to argparse: not a negative number and no space. */
function optional(arg: string): boolean {
  if (!arg.startsWith("-") || arg.length === 1) return false;
  // -h followed by anything is the short option with an attached argument.
  if (arg.startsWith("-h")) return true;
  if (["--help", "--mode", "--snapshot"].includes(arg)) return true;
  if (
    arg.includes("=") &&
    ["-h", "--help", "--mode", "--snapshot"].includes(arg.split("=")[0] as string)
  ) {
    return true;
  }
  if (/^-\d+$|^-\d*\.\d+$/.test(arg)) return false;
  return !arg.includes(" ");
}

export function parseArgs(argv: string[]): { mode: string; snapshot: string } {
  let mode = "snapshot";
  let snapshot = gate.DEFAULT_SNAPSHOT;
  const extras: string[] = [];
  const dash = argv.indexOf("--");
  const kind = argv.map((arg, i) =>
    dash >= 0 && i > dash ? "A" : i === dash ? "-" : optional(arg) ? "O" : "A",
  );
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i] as string;
    if (kind[i] !== "O") {
      extras.push(arg);
      continue;
    }
    // "--" before "=" is a prefix of every long option.
    if (arg.startsWith("--=")) {
      throw new UsageError(`ambiguous option: ${arg} could match --help, --mode, --snapshot`);
    }
    if (arg.startsWith("-h") && arg !== "-h") {
      // Attached to -h: "=value" or a dash is refused; other characters are
      // further short options, and help is taken first.
      const rest = arg.slice(2);
      if (rest.startsWith("=")) {
        throw new UsageError(
          `argument -h/--help: ignored explicit argument ${repr(rest.slice(1))}`,
        );
      }
      if (rest.startsWith("-")) {
        throw new UsageError(`argument -h/--help: ignored explicit argument ${repr(rest)}`);
      }
      throw new HelpRequested();
    }
    const eq = arg.indexOf("=");
    const name =
      eq >= 0 && !["-h", "--help", "--mode", "--snapshot"].includes(arg) ? arg.slice(0, eq) : arg;
    const explicit = name === arg ? undefined : arg.slice(eq + 1);
    if (name === "-h" || name === "--help") {
      if (explicit !== undefined) {
        throw new UsageError(`argument -h/--help: ignored explicit argument ${repr(explicit)}`);
      }
      throw new HelpRequested();
    }
    if (name !== "--mode" && name !== "--snapshot") {
      extras.push(arg);
      continue;
    }
    let value = explicit;
    if (value === undefined) {
      if (kind[i + 1] !== "A") throw new UsageError(`argument ${name}: expected one argument`);
      value = argv[++i] as string;
    }
    if (name === "--mode") {
      if (!CHOICES.includes(value)) {
        throw new UsageError(
          `argument --mode: invalid choice: ${repr(value)} (choose from 'snapshot', 'compare')`,
        );
      }
      mode = value;
    } else {
      snapshot = value;
    }
  }
  if (extras.length) throw new UsageError(`unrecognized arguments: ${extras.join(" ")}`);
  return { mode, snapshot: snapshot === "" ? "." : snapshot };
}

if (import.meta.main) {
  let args: { mode: string; snapshot: string };
  try {
    args = parseArgs(process.argv.slice(2));
  } catch (error) {
    if (error instanceof HelpRequested) {
      await Bun.write(Bun.stdout, help());
      process.exit(0);
    }
    await Bun.write(Bun.stderr, `${usage()}${PROG}: error: ${(error as Error).message}\n`);
    process.exit(2);
  }
  try {
    gate.main(args.mode, args.snapshot);
  } catch (error) {
    await Bun.write(
      Bun.stderr,
      `Incoming gate failed: ${error instanceof Error ? error.message : error}\n`,
    );
    process.exit(1);
  }
}
