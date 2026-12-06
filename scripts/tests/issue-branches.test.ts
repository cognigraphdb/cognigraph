// Issue identifiers are allocated and checked across branches: an identifier
// another branch holds is reserved, never allocated twice.
import { afterEach, beforeEach, expect, setDefaultTimeout, test } from "bun:test";
import { existsSync, readdirSync } from "node:fs";
import { join } from "node:path";
import {
  git,
  gitStatus,
  parallel,
  read,
  records,
  report,
  run,
  scratch,
  write,
} from "./issue-helpers";

setDefaultTimeout(60_000);

let folder: string;
let cleanup: () => void;
let root: string;
let issues: string;

beforeEach(() => {
  [folder, cleanup] = scratch();
  // As in the real repository: the allocator's lock file is not tracked.
  root = records(folder, { branch: "main", ignoreLock: true });
  issues = join(root, "issues");
});
afterEach(() => cleanup());

function commit(message: string) {
  git(root, "add", "-A");
  git(root, "commit", "-qm", message);
}

function allocate(title: string, ...extra: string[]): string {
  const { code, out, err } = run(root, "new", title, ...extra);
  expect(code, out + err).toBe(0);
  return out;
}

function check() {
  const { code, out, err } = run(root, "check");
  const found = report(out);
  expect(code, err).toBe(found.errors.length ? 1 : 0);
  return found;
}

const registry = () => read(join(issues, "README.md"));
const tickets = () =>
  readdirSync(issues)
    .filter((name) => name.startsWith("CG-"))
    .sort();

/** Allocate one issue on a new branch cut from `base`, then return to main. */
function branchWithIssue(branch: string, title: string, extra: string[] = [], base = "main") {
  git(root, "checkout", "-q", "-b", branch, base);
  allocate(title, ...extra);
  commit(`${branch}: ${title}`);
  git(root, "checkout", "-q", "main");
}

/** What an allocator that ignores other branches would produce. */
function handWritten(branch: string, n: number, title: string) {
  git(root, "checkout", "-q", "-b", branch, "main");
  write(join(issues, `CG-${n}.md`), `# CG-${n}: ${title}\n\n- Status: Open\n- Priority: P2\n`);
  const text = registry().replace(
    "\nNext available",
    `| [CG-${n}](CG-${n}.md) | P2 | Open | ${title} |\n\nNext available`,
  );
  write(
    join(issues, "README.md"),
    text.replace(`**CG-${n}**`, `**CG-${n + 1}**`).replace("|\n\n| [CG", "|\n| [CG"),
  );
  commit(`${branch}: hand-written CG-${n}`);
  git(root, "checkout", "-q", "main");
}

test("an identifier held by another branch is not allocated again", () => {
  branchWithIssue("a", "Found on a", ["--priority", "P1", "--area", "Server"]);
  expect(existsSync(join(issues, "CG-2.md"))).toBe(false);
  let found = check();
  expect(found.errors).toEqual([]);
  expect(found.held_on_other_branches).toEqual({ "CG-2": "a" });
  expect(run(root, "next").out.trim()).toBe("CG-3");

  git(root, "checkout", "-q", "-b", "b");
  const out = allocate("Found on b");
  expect(out).toBe(
    "reserved CG-2 from a, which is not merged here\n" +
      "created docs/private/issues/CG-3.md and registry row; next is CG-4\n",
  );
  // The reservation is a's own record and row, so both branches agree.
  expect(read(join(issues, "CG-2.md"))).toBe(git(root, "show", "a:issues/CG-2.md"));
  expect(read(join(issues, "CG-3.md")).startsWith("# CG-3: Found on b\n")).toBe(true);
  const text = registry();
  expect(text.indexOf("| [CG-2](CG-2.md) | P1 | Open | Found on a |")).toBeGreaterThan(-1);
  expect(text.indexOf("| [CG-2](CG-2.md) | P1 | Open | Found on a |")).toBeLessThan(
    text.indexOf("| [CG-3](CG-3.md) | P2 | Open | Found on b |"),
  );
  expect(text).toContain("Next available identifier: **CG-4**.");
  found = check();
  expect(found.errors).toEqual([]);
  expect(found.held_on_other_branches).toEqual({});
  // A second issue on b does not reserve anything twice.
  expect(allocate("Also on b")).not.toContain("reserved");
  expect(check().issues).toBe(4);
});

test("the reservation is the original record even after the branch moved on", () => {
  branchWithIssue("a", "Found on a");
  git(root, "checkout", "-q", "a");
  const issue = join(issues, "CG-2.md");
  const original = read(issue);
  write(
    issue,
    `${original.replace("- Status: Open", "- Status: Resolved")}\n## Resolution\n\nFixed.\n`,
  );
  // Resolving a ticket takes it out of the registry.
  write(
    join(issues, "README.md"),
    registry().replace("| [CG-2](CG-2.md) | P2 | Open | Found on a |\n", ""),
  );
  commit("a: resolve");
  expect(check().errors).toEqual([]);
  git(root, "checkout", "-q", "main");
  allocate("Found on main");
  // The fix lives on a; here the ticket is still open.
  expect(read(issue)).toBe(original);
  expect(registry()).toContain("| [CG-2](CG-2.md) | P2 | Open | Found on a |");
  expect(check().errors).toEqual([]);
  // Merging a conflicts on the ticket both sides added. The branch that owns
  // the ticket wins the file, this side keeps its rows, and check names what
  // is left to reconcile.
  commit("main: CG-3");
  expect(gitStatus(root, "merge", "-q", "a", "-m", "merge a")).not.toBe(0);
  git(root, "checkout", "--theirs", "issues/CG-2.md");
  git(root, "checkout", "--ours", "issues/README.md");
  expect(read(issue)).toBe(git(root, "show", "a:issues/CG-2.md"));
  expect(check().errors).toEqual([
    "CG-2: Resolved tickets are not listed in the registry; remove its row",
  ]);
  write(
    join(issues, "README.md"),
    registry().replace("| [CG-2](CG-2.md) | P2 | Open | Found on a |\n", ""),
  );
  commit("merge a");
  const found = check();
  expect([found.errors, found.held_on_other_branches, found.issues]).toEqual([[], {}, 3]);
});

test("merging the other branch ends the reservation", () => {
  branchWithIssue("a", "Found on a");
  git(root, "merge", "-q", "--no-ff", "a", "-m", "merge a");
  const found = check();
  expect([found.errors, found.held_on_other_branches]).toEqual([[], {}]);
  expect(run(root, "next").out.trim()).toBe("CG-3");
  expect(allocate("After the merge")).toContain("created docs/private/issues/CG-3.md");
  expect(check().errors).toEqual([]);
});

test("remote-tracking branches and a detached HEAD count", () => {
  branchWithIssue("a", "Found on a");
  const clone = join(folder, "clone/docs/private");
  git(folder, "clone", "-q", "--branch", "main", `file://${root}`, clone);
  expect(git(clone, "branch", "--list").split(/\s+/).filter(Boolean)).toEqual(["*", "main"]);
  expect(run(clone, "next").out.trim()).toBe("CG-3");
  let result = run(clone, "check");
  expect([result.code, report(result.out).held_on_other_branches]).toEqual([
    0,
    { "CG-2": "origin/a" },
  ]);
  // CI checks out a commit, not a branch.
  git(clone, "checkout", "-q", "--detach", "origin/main");
  expect(run(clone, "next").out.trim()).toBe("CG-3");
  expect(run(clone, "check").code).toBe(0);
  git(clone, "checkout", "-q", "--detach", "origin/a");
  result = run(clone, "check");
  expect([result.code, report(result.out).held_on_other_branches]).toEqual([0, {}]);
  // A branch that is gone no longer holds anything.
  git(clone, "checkout", "-q", "main");
  git(clone, "update-ref", "-d", "refs/remotes/origin/a");
  expect(run(clone, "next").out.trim()).toBe("CG-2");
});

test("one identifier under two titles fails on both branches", () => {
  handWritten("a", 2, "Alpha");
  handWritten("b", 2, "Beta");
  for (const [here, there, mine, theirs] of [
    ["a", "b", "Alpha", "Beta"],
    ["b", "a", "Beta", "Alpha"],
  ]) {
    git(root, "checkout", "-q", here as string);
    expect(check().errors).toEqual([
      `CG-2: ${there} holds this identifier under another title ` +
        `('${theirs}' there, '${mine}' here). Re-allocate one of them with scripts/issue.ts new.`,
    ]);
  }
  // A branch that holds neither is told as well, and cannot allocate.
  git(root, "checkout", "-q", "main");
  // Which record counts as the original here depends on commit order, and both
  // were committed within the same second.
  const errors: string[] = check().errors;
  expect(errors).toHaveLength(1);
  expect([
    "CG-2: b holds this identifier under another title ('Beta' there, 'Alpha' here). " +
      "Re-allocate one of them with scripts/issue.ts new.",
    "CG-2: a holds this identifier under another title ('Alpha' there, 'Beta' here). " +
      "Re-allocate one of them with scripts/issue.ts new.",
  ]).toContain(errors[0] as string);
  const before = registry();
  const { code, err } = run(root, "new", "Blocked");
  expect(code).toBe(1);
  expect(err).toBe(
    "CG-2 is held under different titles on other branches (Alpha / Beta); " +
      "re-allocate one of them before creating another issue here\n",
  );
  expect(registry()).toBe(before);
  expect(tickets()).toEqual(["CG-1.md"]);
  expect(run(root, "next").out.trim()).toBe("CG-3");
});

test("two titles are listed in code point order", () => {
  // U+FF5E sorts before U+1F600 by code point, after it by UTF-16 unit.
  handWritten("a", 2, "\u{1f600}");
  handWritten("b", 2, "\uff5e");
  git(root, "checkout", "-q", "main");
  const { code, err } = run(root, "new", "Blocked");
  expect(code).toBe(1);
  expect(err).toBe(
    "CG-2 is held under different titles on other branches (\uff5e / \u{1f600}); " +
      "re-allocate one of them before creating another issue here\n",
  );
});

test("the same record on two branches is one reservation", () => {
  branchWithIssue("a", "Found on a");
  git(root, "branch", "copy-of-a", "a");
  branchWithIssue("c", "Found on c", [], "a");
  // c holds CG-2 through a's history and CG-3 on its own.
  expect(check().held_on_other_branches).toEqual({ "CG-2": "a, c, copy-of-a", "CG-3": "c" });
  const out = allocate("Found on main");
  expect(out).toBe(
    "reserved CG-2 from a, c, copy-of-a, which is not merged here\n" +
      "reserved CG-3 from c, which is not merged here\n" +
      "created docs/private/issues/CG-4.md and registry row; next is CG-5\n",
  );
  const rows = registry()
    .split("\n")
    .filter((line) => line.startsWith("| [CG-"));
  expect(rows.map((row) => row.split("]")[0])).toEqual([
    "| [CG-1",
    "| [CG-2",
    "| [CG-3",
    "| [CG-4",
  ]);
  expect(check().errors).toEqual([]);
});

test("a malformed record on another branch is not copied", () => {
  git(root, "checkout", "-q", "-b", "a");
  write(join(issues, "CG-2.md"), "# CG-2: No priority line\n\n- Status: Open\n");
  commit("a: malformed");
  git(root, "checkout", "-q", "main");
  const before = registry();
  const { code, err } = run(root, "new", "Blocked");
  expect(code).toBe(1);
  expect(err).toBe("CG-2 on a is not a well-formed issue record; it cannot be reserved here\n");
  expect(registry()).toBe(before);
  expect(existsSync(join(issues, "CG-2.md"))).toBe(false);
});

test("an untracked copy of a held identifier is left alone", () => {
  branchWithIssue("a", "Found on a");
  branchWithIssue("c", "Found on c", [], "a");
  // CG-3 exists here untracked, so only CG-2 is missing; the allocator takes
  // CG-4 and must not touch the file it did not create.
  const copy = "# CG-3: Found on c\n\n- Status: Open\n- Priority: P2\n";
  write(join(issues, "CG-3.md"), copy);
  const out = allocate("Found on main");
  expect(out).toContain("reserved CG-2 from a");
  expect(out).not.toContain("reserved CG-3");
  expect(read(join(issues, "CG-3.md"))).toBe(copy);
  expect(existsSync(join(issues, "CG-4.md"))).toBe(true);
});

test("a checkout behind the integration branch must catch up first", () => {
  git(root, "branch", "old");
  branchWithIssue("a", "Found on a");
  // main reserves a's CG-2 and takes CG-3, so main now holds both.
  allocate("Found on main");
  commit("main: CG-3");
  git(root, "checkout", "-q", "old");
  expect(run(root, "next").out.trim()).toBe("CG-4");
  const found = check();
  expect(found.errors).toEqual([]);
  expect(Object.keys(found.held_on_other_branches).sort()).toEqual(["CG-2", "CG-3"]);
  const before = registry();
  const { code, out, err } = run(root, "new", "Found on old");
  expect(code).toBe(1);
  expect(err).toBe(
    "this checkout is behind the integration branch, which already holds CG-2 to CG-3 " +
      "(2 issues); merge or rebase onto it before creating an issue here\n",
  );
  expect(out).toBe("");
  expect(registry()).toBe(before);
  expect(tickets()).toEqual(["CG-1.md"]);
  // Up to date, it allocates with nothing left to reserve.
  git(root, "merge", "-q", "main", "-m", "catch up");
  const caught = allocate("Found on old");
  expect(caught).not.toContain("reserved");
  expect(caught).toContain("created docs/private/issues/CG-4.md");
  expect(check().errors).toEqual([]);
});

test("a remote integration branch counts and a lookalike name does not", () => {
  git(root, "branch", "old");
  allocate("Found on main");
  commit("main: CG-2");
  const clone = join(folder, "clone/docs/private");
  git(folder, "clone", "-q", "--branch", "old", `file://${root}`, clone);
  expect(git(clone, "branch", "--list").split(/\s+/).filter(Boolean)).toEqual(["*", "old"]);
  // origin/HEAD names the same branch again and is left out.
  expect(report(run(clone, "check").out).held_on_other_branches).toEqual({ "CG-2": "origin/main" });
  const { code, err } = run(clone, "new", "Found in the clone");
  expect(code).toBe(1);
  expect(err).toContain("already holds CG-2 (1 issue);");
  expect(existsSync(join(clone, "issues/CG-2.md"))).toBe(false);
  // `feature/main` is an ordinary branch whatever its last component.
  git(root, "checkout", "-q", "old");
  git(root, "branch", "-m", "main", "feature/main");
  const out = allocate("Found on old");
  expect(out).toContain("reserved CG-2 from feature/main");
  expect(out).toContain("created docs/private/issues/CG-3.md");
});

test("parallel allocators reserve once", async () => {
  branchWithIssue("a", "Found on a");
  const results = await parallel(
    root,
    Array.from({ length: 6 }, (_, i) => `Parallel ${i}`),
  );
  for (const result of results) expect(result.code, result.out + result.err).toBe(0);
  expect(results.reduce((sum, r) => sum + r.out.split("reserved CG-2").length - 1, 0)).toBe(1);
  const found = check();
  expect([found.errors, found.issues]).toEqual([[], 8]);
});

test("develop is an integration branch too", () => {
  git(root, "branch", "old");
  branchWithIssue("develop", "Found on develop");
  git(root, "checkout", "-q", "old");
  const { code, err } = run(root, "new", "Found on old");
  expect(code).toBe(1);
  expect(err).toContain("which already holds CG-2 (1 issue);");
});

test("another branch changing a ticket's text is not another identity", () => {
  git(root, "checkout", "-q", "-b", "a");
  write(join(issues, "CG-1.md"), "# CG-1: Retitled on a\n\n- Status: Open\n- Priority: P2\n");
  commit("a: retitle");
  git(root, "checkout", "-q", "main");
  expect(check()).toEqual({ issues: 1, registry_rows: 1, held_on_other_branches: {}, errors: [] });
});

test("the reservation copies the oldest record that added the identifier", () => {
  git(root, "checkout", "-q", "-b", "a");
  const first = "# CG-2: Found on a\n\n- Status: Open\n- Priority: P2\n\nFirst text.\n";
  write(join(issues, "CG-2.md"), first);
  commit("a: add");
  git(root, "rm", "-q", "issues/CG-2.md");
  commit("a: remove");
  write(join(issues, "CG-2.md"), first.replace("First text.", "Second text."));
  commit("a: add again");
  git(root, "checkout", "-q", "main");
  allocate("Found on main");
  expect(read(join(issues, "CG-2.md"))).toBe(first);
});

test("records another branch holds that are not well formed are not reserved", () => {
  const variants: [string, string][] = [
    ["unknown-status", "# CG-2: Unknown status\n\n- Status: Done\n- Priority: P2\n"],
    ["pipe", "# CG-2: A | B\n\n- Status: Open\n- Priority: P2\n"],
    ["heading", "CG-2: No heading\n\n- Status: Open\n- Priority: P2\n"],
    ["no-status", "# CG-2: No status\n\n- Priority: P2\n"],
  ];
  for (const [branch, text] of variants) {
    git(root, "checkout", "-q", "-b", branch, "main");
    write(join(issues, "CG-2.md"), text);
    commit(`${branch}: malformed`);
    git(root, "checkout", "-q", "main");
    expect(run(root, "new", "Blocked")).toEqual({
      code: 1,
      out: "",
      err: `CG-2 on ${branch} is not a well-formed issue record; it cannot be reserved here\n`,
    });
    git(root, "branch", "-q", "-D", branch);
  }
  expect(tickets()).toEqual(["CG-1.md"]);
});

test("a finished record is reserved without a registry row", () => {
  git(root, "checkout", "-q", "-b", "a");
  const done = "# CG-2: Finished on a\n\n- Status: Closed without change\n- Priority: P3\n";
  write(join(issues, "CG-2.md"), done);
  commit("a: closed");
  git(root, "checkout", "-q", "main");
  expect(allocate("Found on main")).toBe(
    "reserved CG-2 from a, which is not merged here\n" +
      "created docs/private/issues/CG-3.md and registry row; next is CG-4\n",
  );
  expect(read(join(issues, "CG-2.md"))).toBe(done);
  expect(registry()).not.toContain("[CG-2]");
  expect(check().errors).toEqual([]);
});

test("a record committed with Windows line ends is reserved with newlines", () => {
  git(root, "checkout", "-q", "-b", "a");
  const text = "# CG-2: Found on a\n\n- Status: Open\n- Priority: P2\n";
  write(join(issues, "CG-2.md"), text.replaceAll("\n", "\r\n"));
  commit("a: windows");
  git(root, "checkout", "-q", "main");
  allocate("Found on main");
  expect(read(join(issues, "CG-2.md"))).toBe(text);
  expect(registry()).toContain("| [CG-2](CG-2.md) | P2 | Open | Found on a |\n| [CG-3]");
});
