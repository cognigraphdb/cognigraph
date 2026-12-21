// Allocate and check CogniGraph issue records.
//
// Tickets are internal records. They live in the private records repository,
// checked out at `docs/private/` and ignored by the public one, with its own
// history. Without that checkout (a public clone, CI) `check` has nothing to
// verify and says so; `new` and `next` refuse.
//
// Issue identities are stable. The only sanctioned way to create one is
//
//     bun scripts/issue.ts new "Title" --priority P2 --area "Server / jobs"
//
// which allocates the next unused CG-N from every source that can hold one
// (working tree, index, the history of every local and remote-tracking branch,
// and the registry's "Next available identifier"), creates the file with
// O_EXCL so an existing file is never overwritten, appends the registry row
// and bumps the counter in one step, under an exclusive lock.
//
// The registry lists the tickets still in flight (Open, In progress, Blocked).
// A Resolved or Closed ticket keeps its record in its own file and leaves the
// table: resolving one means setting its status and deleting its row.
//
// An identifier that only an unmerged branch holds is reserved here first:
// `new` copies that ticket's original record and row into this branch, so the
// registry stays contiguous and the two branches agree when they meet. When
// the integration branch (develop or main) holds identifiers this checkout
// lacks, the checkout is behind and `new` refuses until it is brought up to
// date.
//
//     bun scripts/issue.ts next      # print the next identifier only
//     bun scripts/issue.ts check     # registry/file consistency; used by CI
//
// `check` fails when an issue file's title differs from the committed one (an
// identity was reused), when any branch holds the same identifier under
// another title, when a file and its registry row disagree, when a ticket in
// flight has no row or a finished one still has one, when a row has no file,
// when identifiers are not contiguous, when the counter is stale, or when a
// name in issues/ is a ticket name only when case is ignored (cg-9.md). `new`
// refuses on that last finding before it allocates: on a case-insensitive file
// system such a file holds the ticket's name.
//
// Apart from that finding, messages, the report and exit status are those of
// the earlier Python tool; the text is read as Python read it (see
// lib/pystd.ts).

import { dlopen, FFIType, read } from "bun:ffi";
import {
  chmodSync,
  closeSync,
  fsyncSync,
  openSync,
  readdirSync,
  realpathSync,
  renameSync,
  statSync,
  unlinkSync,
  writeSync,
} from "node:fs";
import { join, resolve } from "node:path";
import { type NewArgs, parseArgs, UsageError } from "./lib/issue-args";
import { byCodePoint, dumps, splitlines } from "./lib/pyjson";
import { pathName, pyInt, readText, realpath, SPACE, split, strip } from "./lib/pystd";

const ROOT = process.env.COGNIGRAPH_ROOT || realpathSync(resolve(import.meta.dir, ".."));
const RECORDS = join(ROOT, "docs", "private"); // the private records repository
const ISSUES = join(RECORDS, "issues");
const REGISTRY = join(ISSUES, "README.md");

// Python's patterns: \d is any decimal digit, \s its whitespace, "." anything
// but a newline, and with re.M "^"/"$" stand at newlines only.
const S = `[${SPACE}]*`;
const AT_LINE = "(?<=^|\\n)";
const LINE_END = "(?=\\n|$)";
const FILE_RE = /^CG-(\p{Nd}+)\.md\n?$/u;
// A ticket name with case ignored: on a case-insensitive file system it is that file.
const FILE_ANY_CASE_RE = /^CG-(\p{Nd}+)\.md\n?$/iu;
const H1_RE = new RegExp(`^# CG-(\\p{Nd}+): ([^\\n]+?)${S}\\n?$`, "u");
const ROW_RE = new RegExp(
  `^\\| \\[CG-(\\p{Nd}+)\\]\\(CG-(\\p{Nd}+)\\.md\\) \\| (P[0-3]) \\| ([^|]+?) \\| ([^\\n]+?) \\|${S}\\n?$`,
  "u",
);
const NEXT_RE = new RegExp(
  `${AT_LINE}Next available identifier: \\*\\*CG-(\\p{Nd}+)\\*\\*\\.${S}${LINE_END}`,
  "u",
);
const STATUS_RE = new RegExp(`${AT_LINE}- Status: ([^\\n]+?)${S}${LINE_END}`, "u");
const PRIORITY_RE = new RegExp(`${AT_LINE}- Priority: (P[0-3])${S}${LINE_END}`, "u");
const STATUSES = new Set(["Open", "In progress", "Blocked", "Resolved", "Closed without change"]);
// Finished tickets keep their file but leave the registry table.
const FINISHED = new Set(["Resolved", "Closed without change"]);
const SEPARATOR_RE = new RegExp(`^\\|(?:-+\\|){4}${S}\\n?$`, "u");
// Where an identifier can be held: this checkout (also when detached, as in
// CI) and every local and remote-tracking branch.
const ALL_BRANCHES = ["HEAD", "--branches", "--remotes"];
// The permanent branches. A checkout that lacks their identifiers is behind.
const INTEGRATION_RE = /^refs\/(heads|remotes\/[^/]+)\/(develop|main)\n?$/;

const TEMPLATE = (n: number, title: string, priority: string, area: string, today: string) =>
  `# CG-${n}: ${title}

- Status: Open
- Priority: ${priority}
- Area: ${area}
- Found: ${today}
- Verification: Pending

## Problem and evidence

Describe the affected behavior, the source or live evidence, and the
reproduction or failure sequence. Source-confirmed findings are distinct from
live reproductions.

## Acceptance

- [ ] State the observable behavior that closes this issue.
- [ ] Name the gate that proves it (tests, real-runtime regression, or link/example verification for documentation).
`;

/** A refusal: its message goes to standard error and the exit status is 1. */
class Refusal extends Error {}

const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

/** Git's output as Python's text mode reads it: strict UTF-8, universal newlines. */
function gitRun(args: string[]) {
  const result = Bun.spawnSync(["git", ...args], { cwd: RECORDS, stdin: "inherit" });
  return {
    code: result.exitCode,
    out: () => decoder.decode(result.stdout).replace(/\r\n?/g, "\n"),
  };
}

function git(...args: string[]): string {
  const result = gitRun(args);
  if (result.code) throw new Refusal(`git ${args[0]} failed; issue history could not be verified`);
  return result.out();
}

function hasCommits(): boolean {
  return gitRun(["rev-parse", "--quiet", "--verify", "HEAD"]).code === 0;
}

/** The identifier a name gives, if it is an issue file name. */
function fileId(name: string): number | undefined {
  const match = FILE_RE.exec(name);
  return match ? pyInt(match[1] as string) : undefined;
}

/**
 * Names in issues/ that are a ticket name only when case is ignored. On a
 * case-insensitive file system such a file holds the ticket's name, so writing
 * that ticket fails; every file system reports it.
 */
function caseVariants(): string[] {
  const found: string[] = [];
  for (const name of readdirSync(ISSUES).sort()) {
    const match = FILE_ANY_CASE_RE.exec(name);
    if (!match || FILE_RE.test(name)) continue;
    found.push(
      `${name}: matches a ticket file name only when case is ignored; rename or remove it ` +
        `(on a case-insensitive file system it is CG-${match[1]}.md)`,
    );
  }
  return found;
}

function idsInWorkingTree(): Set<number> {
  const found = new Set<number>();
  for (const name of readdirSync(ISSUES)) {
    const n = fileId(name);
    if (n !== undefined) found.add(n);
  }
  return found;
}

type Addition = [commit: string, n: number];

/** (commit, n) for every commit in `scope` that added a CG-n.md, newest first. */
function additions(...scope: string[]): Addition[] {
  if (strip(git("rev-parse", "--is-shallow-repository")) === "true") {
    throw new Refusal("issue checks require full history; run git fetch --unshallow");
  }
  const found: Addition[] = [];
  if (!hasCommits()) return found; // a records repository before its first commit
  let commit = "";
  const log = git(
    "log",
    ...scope,
    "--no-renames",
    "--diff-filter=A",
    "--format=commit %H",
    "--name-only",
    "--",
    "issues/",
  );
  for (const line of splitlines(log)) {
    if (line.startsWith("commit ")) {
      commit = line.slice("commit ".length);
      continue;
    }
    const n = fileId(pathName(line));
    if (n !== undefined) found.push([commit, n]);
  }
  return found;
}

/** Identifiers in this checkout's history, the index, and untracked files. */
function idsInGit(): Set<number> {
  const found = new Set(additions("HEAD").map(([, n]) => n));
  const listed = git("ls-files", "--cached", "--others", "--exclude-standard", "issues/");
  for (const line of splitlines(listed)) {
    const n = fileId(pathName(line));
    if (n !== undefined) found.add(n);
  }
  return found;
}

function firstLine(text: string): string {
  return splitlines(text)[0] ?? "";
}

function recordedTitle(commit: string, n: number): string {
  const first = firstLine(git("show", `${commit}:issues/CG-${n}.md`));
  return H1_RE.exec(first)?.[2] ?? first;
}

function refsHolding(commit: string): string[] {
  return split(
    git("for-each-ref", "--contains", commit, "--format=%(refname)", "refs/heads", "refs/remotes"),
  );
}

function branchesHolding(commit: string): string {
  const names = refsHolding(commit)
    .filter((ref) => !ref.endsWith("/HEAD"))
    .map((ref) => ref.replace(/^refs\/(heads|remotes)\//, ""));
  return names.join(", ") || commit.slice(0, 12);
}

type Held = Map<number, [commit: string, title: string][]>;

/** n -> (commit, title), oldest first, for records this checkout's history lacks. */
function heldElsewhere(): Held {
  const here = new Set(additions("HEAD").map(([commit]) => commit));
  const held: Held = new Map();
  for (const [commit, n] of additions(...ALL_BRANCHES).reverse()) {
    if (here.has(commit)) continue;
    const records = held.get(n) ?? [];
    records.push([commit, recordedTitle(commit, n)]);
    held.set(n, records);
  }
  return held;
}

const registryText = () => readText(REGISTRY);

type Row = [priority: string, status: string, title: string];

function registryRows(text: string): Map<number, Row> {
  const rows = new Map<number, Row>();
  for (const line of splitlines(text)) {
    const match = ROW_RE.exec(line);
    if (match) {
      const n = pyInt(match[1] as string);
      if (n !== pyInt(match[2] as string)) {
        throw new Refusal(`registry link for CG-${n} points to another issue`);
      }
      if (rows.has(n)) throw new Refusal(`registry lists CG-${n} twice`);
      rows.set(n, [match[3] as string, strip(match[4] as string), strip(match[5] as string)]);
    } else if (line.startsWith("| [CG-")) {
      throw new Refusal("registry contains a malformed issue row");
    }
  }
  return rows;
}

function registryNext(text: string): number {
  const match = NEXT_RE.exec(text);
  if (!match) throw new Refusal("registry has no 'Next available identifier' line");
  return pyInt(match[1] as string);
}

const sorted = (numbers: Iterable<number>) => [...numbers].sort((a, b) => a - b);

function nextIdentifier(): number {
  const text = registryText();
  const candidates = new Set([...idsInWorkingTree(), ...idsInGit()]);
  for (const n of heldElsewhere().keys()) candidates.add(n);
  for (const n of registryRows(text).keys()) candidates.add(n);
  return Math.max((sorted(candidates).at(-1) ?? 0) + 1, registryNext(text));
}

/** The title each identifier was first committed with in this checkout's history. */
function originalTitles(): Map<number, string> {
  const oldest = new Map<number, string>();
  for (const [commit, n] of additions("HEAD")) oldest.set(n, commit); // newest first
  return new Map([...oldest].map(([n, commit]) => [n, recordedTitle(commit, n)]));
}

type Reservation = [n: number, record: string, row: string, branch: string];

/** (n, original record, row, branch) for identifiers only another branch holds. */
function reservations(): Reservation[] {
  const here = new Set([...idsInWorkingTree(), ...idsInGit()]);
  const held = heldElsewhere();
  const missing = sorted(held.keys())
    .filter((n) => !here.has(n))
    .map((n) => [n, held.get(n) ?? []] as const);
  const behind = missing
    .filter(([, records]) =>
      records.some(([commit]) => refsHolding(commit).some((ref) => INTEGRATION_RE.test(ref))),
    )
    .map(([n]) => n);
  if (behind.length) {
    const span = behind.length === 1 ? `CG-${behind[0]}` : `CG-${behind[0]} to CG-${behind.at(-1)}`;
    throw new Refusal(
      `this checkout is behind the integration branch, which already holds ${span} ` +
        `(${behind.length} issue${behind.length !== 1 ? "s" : ""}); merge or rebase onto it ` +
        "before creating an issue here",
    );
  }
  const found: Reservation[] = [];
  for (const [n, records] of missing) {
    const titles = [...new Set(records.map(([, title]) => title))].sort(byCodePoint);
    if (titles.length > 1) {
      throw new Refusal(
        `CG-${n} is held under different titles on other branches (${titles.join(" / ")}); ` +
          "re-allocate one of them before creating another issue here",
      );
    }
    const [commit, title] = records[0] as [string, string];
    const body = git("show", `${commit}:issues/CG-${n}.md`);
    const priority = PRIORITY_RE.exec(body);
    const status = STATUS_RE.exec(body);
    if (
      !H1_RE.test(body ? firstLine(body) : "") ||
      !priority ||
      !status ||
      !STATUSES.has(status[1] as string) ||
      title.includes("|")
    ) {
      throw new Refusal(
        `CG-${n} on ${branchesHolding(commit)} is not a well-formed issue record; ` +
          "it cannot be reserved here",
      );
    }
    const row = FINISHED.has(status[1] as string)
      ? ""
      : `| [CG-${n}](CG-${n}.md) | ${priority[1]} | ${status[1]} | ${title} |\n`;
    found.push([n, body, row, branchesHolding(commit)]);
  }
  return found;
}

type Parsed = [n: number | undefined, title: string, status: string | undefined, errors: string[]];

function parseFile(path: string, name: string): Parsed {
  const errors: string[] = [];
  const text = readText(path);
  const first = strip(text) ? firstLine(text) : "";
  const match = H1_RE.exec(first);
  const n = match ? pyInt(match[1] as string) : undefined;
  const title = match ? (match[2] as string) : first;
  if (!match) errors.push(`${name}: first line must be '# CG-N: Title'`);
  const status = STATUS_RE.exec(text)?.[1];
  if (status === undefined) errors.push(`${name}: missing '- Status:' line`);
  else if (!STATUSES.has(status)) errors.push(`${name}: unknown status '${status}'`);
  return [n, title, status, errors];
}

function cmdCheck(): number {
  const errors: string[] = [];
  const text = registryText();
  const rows = registryRows(text);
  const files = new Map<number, string>();
  for (const name of readdirSync(ISSUES)) {
    const n = fileId(name);
    if (n !== undefined) files.set(n, name);
  }
  for (const n of sorted(idsInGit())) {
    if (!files.has(n)) errors.push(`CG-${n}: recorded issue is missing from the working tree`);
  }
  errors.push(...caseVariants());
  const committedTitles = originalTitles();
  const elsewhere = heldElsewhere();

  for (const n of sorted(files.keys())) {
    const name = files.get(n) as string;
    const path = join(ISSUES, name);
    const [fid, title, status, found] = parseFile(path, name);
    errors.push(...found);
    if (fid !== undefined && fid !== n) errors.push(`${name}: heading says CG-${fid}`);
    const row = rows.get(n);
    if (status !== undefined && FINISHED.has(status)) {
      if (row) {
        errors.push(`CG-${n}: ${status} tickets are not listed in the registry; remove its row`);
      }
    } else if (!row) {
      errors.push(`${name}: no registry row in issues/README.md`);
    } else {
      const [rowPriority, rowStatus, rowTitle] = row;
      const priority = PRIORITY_RE.exec(readText(path));
      if (!priority || priority[1] !== rowPriority) {
        errors.push(`CG-${n}: file priority is missing or differs from registry`);
      }
      if (status && rowStatus !== status) {
        errors.push(`CG-${n}: file status '${status}' but registry says '${rowStatus}'`);
      }
      if (rowTitle !== title) errors.push(`CG-${n}: registry title differs from file title`);
    }
    const committed = committedTitles.get(n);
    if (committed !== undefined && committed !== title) {
      errors.push(
        `CG-${n}: title changed from the committed record ('${committed}' -> '${title}'). ` +
          "Issue identities are stable; allocate a new one with scripts/issue.ts new.",
      );
    }
  }

  // The same identifier under another title on any branch means two tickets
  // share one identity, and one of them has to move before they meet.
  for (const n of sorted(elsewhere.keys())) {
    const records = elsewhere.get(n) ?? [];
    const name = files.get(n);
    const mine =
      name === undefined ? (records[0]?.[1] as string) : parseFile(join(ISSUES, name), name)[1];
    for (const [commit, title] of records) {
      if (title !== mine) {
        errors.push(
          `CG-${n}: ${branchesHolding(commit)} holds this identifier under another title ` +
            `('${title}' there, '${mine}' here). Re-allocate one of them with scripts/issue.ts new.`,
        );
      }
    }
  }

  for (const n of sorted(rows.keys())) {
    if (!files.has(n)) errors.push(`registry row CG-${n} has no issues/CG-${n}.md`);
  }

  if (files.size) {
    const highest = sorted(files.keys()).at(-1) as number;
    for (let gap = 1; gap <= highest; gap++) {
      if (!files.has(gap)) errors.push(`CG-${gap} is missing; identifiers must be contiguous`);
    }
    const have = registryNext(text);
    if (have !== highest + 1) {
      errors.push(
        `registry says next is CG-${have}; highest existing is CG-${highest} so it must be CG-${highest + 1}`,
      );
    }
  }

  const reserved = new Map<string, string>();
  for (const n of sorted(elsewhere.keys())) {
    const first = elsewhere.get(n)?.[0];
    if (!files.has(n) && first) reserved.set(`CG-${n}`, branchesHolding(first[0]));
  }
  const report = new Map<string, unknown>([
    ["issues", files.size],
    ["registry_rows", rows.size],
    ["held_on_other_branches", reserved],
    ["errors", errors],
  ]);
  console.log(dumps(report, { indent: 2, ensureAscii: true }));
  return errors.length ? 1 : 0;
}

function cmdNext(): number {
  console.log(`CG-${nextIdentifier()}`);
  return 0;
}

function cmdNew(args: NewArgs): number {
  for (const [label, value] of [
    ["title", args.title],
    ["area", args.area],
  ] as const) {
    if (
      !strip(value) ||
      value.includes("|") ||
      [...value].some((c) => (c.codePointAt(0) as number) < 32 || c === "\x7f")
    ) {
      throw new Refusal(
        `${label} must be nonempty single-line text without control characters or pipes`,
      );
    }
  }
  // Keep a stable lock inode: replacing or unlinking it permits parallel writers.
  const lock = openSync(join(ISSUES, ".registry.lock"), "a");
  try {
    lockExclusive(lock);
    return createIssue(args);
  } finally {
    closeSync(lock);
  }
}

/** flock(fd, LOCK_EX) from the C library: Bun has no file locks of its own. */
function lockExclusive(fd: number) {
  const darwin = process.platform === "darwin";
  const errno = darwin ? "__error" : "__errno_location";
  const libc = dlopen(darwin ? "libSystem.B.dylib" : "libc.so.6", {
    flock: { args: [FFIType.i32, FFIType.i32], returns: FFIType.i32 },
    [errno]: { args: [], returns: FFIType.ptr },
  });
  const LOCK_EX = 2;
  const EINTR = 4;
  try {
    for (;;) {
      if (libc.symbols.flock(fd, LOCK_EX) === 0) return;
      const pointer = libc.symbols[errno]?.();
      const code = pointer ? read.i32(pointer) : 0;
      if (code !== EINTR) throw new Error(`flock failed with errno ${code}`);
    }
  } finally {
    libc.close();
  }
}

function localDate(): string {
  const now = new Date();
  const pad = (value: number) => String(value).padStart(2, "0");
  return `${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}`;
}

function createIssue(args: NewArgs): number {
  const variants = caseVariants();
  if (variants.length) {
    throw new Refusal(["refusing to allocate an identifier:", ...variants].join("\n"));
  }
  const n = nextIdentifier();
  const title = strip(args.title);
  const body = TEMPLATE(n, title, args.priority, args.area, localDate());
  const row = `| [CG-${n}](CG-${n}.md) | ${args.priority} | Open | ${title} |\n`;
  // Identifiers only another branch holds come first, so the rows stay in order.
  const reserved = reservations();
  const records: [number, string, string][] = [
    ...reserved.map(
      ([number, record, recordRow]) => [number, record, recordRow] as [number, string, string],
    ),
    [n, body, row],
  ];
  const lines = splitlines(registryText(), true);
  // New rows go after the last row, or under the header of an empty table.
  const rowAnchors = lines.flatMap((line, i) => (ROW_RE.test(line) ? [i] : []));
  const anchors = rowAnchors.length
    ? rowAnchors
    : lines.flatMap((line, i) => (SEPARATOR_RE.test(line) ? [i] : []));
  const anchor = anchors.at(-1);
  if (anchor === undefined) throw new Refusal("registry has no issue table to add the row to");
  lines.splice(anchor + 1, 0, ...records.map(([, , recordRow]) => recordRow).filter(Boolean));
  const text = lines.join("").replace(NEXT_RE, () => `Next available identifier: **CG-${n + 1}**.`);
  const created: string[] = [];
  let temporary: string | undefined;
  try {
    for (const [number, record] of records) {
      const target = join(ISSUES, `CG-${number}.md`);
      const fd = openSync(target, "wx", 0o644); // never overwrite
      created.push(target);
      try {
        writeSync(fd, record);
      } finally {
        closeSync(fd);
      }
    }
    temporary = join(ISSUES, `.registry-${crypto.randomUUID().slice(0, 8)}.tmp`);
    const fd = openSync(temporary, "wx", 0o600);
    try {
      writeSync(fd, text);
      fsyncSync(fd);
    } finally {
      closeSync(fd);
    }
    chmodSync(temporary, statSync(REGISTRY).mode & 0o777);
    renameSync(temporary, REGISTRY);
    temporary = undefined;
  } catch (error) {
    for (const target of created) unlinkSync(target); // only files this run created
    throw error;
  } finally {
    if (temporary !== undefined) {
      try {
        unlinkSync(temporary);
      } catch {
        // It was never written.
      }
    }
  }
  for (const [number, , , branch] of reserved) {
    console.log(`reserved CG-${number} from ${branch}, which is not merged here`);
  }
  console.log(`created docs/private/issues/CG-${n}.md and registry row; next is CG-${n + 1}`);
  return 0;
}

function main(argv: string[]): number {
  const command = parseArgs(argv);
  if (statSync(REGISTRY, { throwIfNoEntry: false })?.isFile() !== true) {
    if (command.cmd !== "check") {
      throw new Refusal(
        "issue records live in the private records repository; check it out at docs/private/ first",
      );
    }
    const skipped = new Map<string, unknown>([
      ["skipped", "the private records repository is not checked out at docs/private/"],
      ["errors", []],
    ]);
    console.log(dumps(skipped, { indent: 2, ensureAscii: true }));
    return 0;
  }
  const top = gitRun(["rev-parse", "--show-toplevel"]);
  if (top.code || realpath(strip(top.out())) !== realpath(RECORDS)) {
    // Inside the public checkout Git would answer for the wrong repository.
    throw new Refusal(
      "docs/private/ is not its own git repository; issue history could not be verified",
    );
  }
  if (command.cmd !== "new") return command.cmd === "check" ? cmdCheck() : cmdNext();
  return cmdNew(command);
}

if (import.meta.main) {
  try {
    process.exit(main(process.argv.slice(2)));
  } catch (error) {
    if (error instanceof UsageError) {
      process.stderr.write(`${error.usage}\n${error.prog}: error: ${error.message}\n`);
      process.exit(2);
    }
    if (error instanceof Refusal) {
      process.stderr.write(`${error.message}\n`);
      process.exit(1);
    }
    throw error;
  }
}
