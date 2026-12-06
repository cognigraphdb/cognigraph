// Issue identifier allocation and the overwrite guard, against a real records
// repository in a temporary checkout.
import { afterEach, beforeEach, describe, expect, setDefaultTimeout, test } from "bun:test";
import { existsSync, mkdirSync, readdirSync, unlinkSync } from "node:fs";
import { join } from "node:path";
import {
  CG1,
  git,
  parallel,
  REGISTRY,
  ROW,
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
const errors = (out: string): string[] => report(out).errors;
const setStatus = (status: string) =>
  write(
    join(issues, "CG-1.md"),
    `# CG-1: Original defect\n\n- Status: ${status}\n- Priority: P2\n`,
  );

beforeEach(() => {
  [folder, cleanup] = scratch();
  root = records(folder);
  issues = join(root, "issues");
});
afterEach(() => cleanup());

describe("check", () => {
  test("a clean tree passes", () => {
    const { code, out, err } = run(root, "check");
    expect(code, err).toBe(0);
    expect(report(out)).toEqual({
      issues: 1,
      registry_rows: 1,
      held_on_other_branches: {},
      errors: [],
    });
    expect(out).toBe(
      '{\n  "issues": 1,\n  "registry_rows": 1,\n  "held_on_other_branches": {},\n  "errors": []\n}\n',
    );
  });

  test("overwriting a committed issue fails", () => {
    write(join(issues, "CG-1.md"), "# CG-1: Something new\n\n- Status: Open\n");
    const { code, out } = run(root, "check");
    expect(code).toBe(1);
    expect(errors(out).some((e) => e.includes("title changed from the committed record"))).toBe(
      true,
    );
  });

  test("a hand-written file without a row fails", () => {
    write(join(issues, "CG-2.md"), "# CG-2: Hand written\n\n- Status: Open\n");
    const { code, out } = run(root, "check");
    expect(code).toBe(1);
    expect(errors(out).some((e) => e.includes("no registry row"))).toBe(true);
  });

  test("a finished ticket is flagged until its row is removed", () => {
    const registry = join(issues, "README.md");
    for (const status of ["Resolved", "Closed without change"]) {
      write(registry, REGISTRY);
      setStatus(status);
      let result = run(root, "check");
      expect(result.code).toBe(1);
      expect(errors(result.out)).toEqual([
        `CG-1: ${status} tickets are not listed in the registry; remove its row`,
      ]);
      write(registry, REGISTRY.replace(ROW, ""));
      result = run(root, "check");
      expect(result.code, result.out + result.err).toBe(0);
      const found = report(result.out);
      expect([found.errors, found.issues, found.registry_rows]).toEqual([[], 1, 0]);
      // Leaving the registry frees neither the identifier nor the title.
      expect(run(root, "next").out.trim()).toBe("CG-2");
    }
  });

  test("a finished ticket keeps its committed title without a row", () => {
    setStatus("Resolved");
    write(join(issues, "README.md"), REGISTRY.replace(ROW, ""));
    git(root, "commit", "-qam", "resolve");
    const issue = join(issues, "CG-1.md");
    write(issue, read(issue).replace("Original defect", "Reused identity"));
    const { code, out } = run(root, "check");
    expect(code).toBe(1);
    expect(errors(out).some((e) => e.includes("title changed from the committed record"))).toBe(
      true,
    );
  });

  test("tickets still in flight keep their rows", () => {
    const registry = join(issues, "README.md");
    for (const status of ["In progress", "Blocked"]) {
      setStatus(status);
      write(registry, REGISTRY.replace("| Open |", `| ${status} |`));
      let result = run(root, "check");
      expect(result.code, result.out + result.err).toBe(0);
      write(registry, REGISTRY.replace(ROW, ""));
      result = run(root, "check");
      expect(result.code).toBe(1);
      expect(errors(result.out)).toEqual(["CG-1.md: no registry row in issues/README.md"]);
    }
  });

  test("a committed retitle and a deleted identity fail", () => {
    const issue = join(issues, "CG-1.md");
    const registry = join(issues, "README.md");
    write(issue, read(issue).replace("Original defect", "Reused identity"));
    write(registry, read(registry).replace("Original defect", "Reused identity"));
    git(root, "add", "-A");
    git(root, "commit", "-qm", "reuse");
    const { code, out } = run(root, "check");
    expect(code).toBe(1);
    expect(out).toContain("title changed from the committed record");
    expect(errors(out)).toEqual([
      "CG-1: title changed from the committed record ('Original defect' -> 'Reused identity'). " +
        "Issue identities are stable; allocate a new one with scripts/issue.ts new.",
    ]);
    unlinkSync(issue);
    write(registry, REGISTRY.replace(ROW, "").replace("**CG-2**", "**CG-1**"));
    git(root, "add", "-A");
    git(root, "commit", "-qm", "delete");
    const deleted = run(root, "check");
    expect(deleted.code).toBe(1);
    expect(errors(deleted.out)).toEqual(["CG-1: recorded issue is missing from the working tree"]);
    expect(run(root, "next").out.trim()).toBe("CG-2");
  });

  test("a bad link and a differing priority fail", () => {
    const registry = join(issues, "README.md");
    write(registry, REGISTRY.replace("(CG-1.md)", "(CG-2.md)"));
    const link = run(root, "check");
    expect(link.code).toBe(1);
    expect([link.out, link.err]).toEqual(["", "registry link for CG-1 points to another issue\n"]);
    write(registry, REGISTRY.replace("| P2 |", "| P3 |"));
    const priority = run(root, "check");
    expect(priority.code).toBe(1);
    expect(errors(priority.out)).toEqual([
      "CG-1: file priority is missing or differs from registry",
    ]);
  });

  test("dated records may sit beside the tickets", () => {
    for (const name of [
      "fixes-2026-09-08.md",
      "notes.txt",
      "batch-2026-12-04/README.md",
      "CG-1.md.orig",
      "cg-9.md",
    ]) {
      write(join(issues, name), "dated record\n");
    }
    const { code, out, err } = run(root, "check");
    expect(code, out + err).toBe(0);
    expect(report(out).issues).toBe(1);
  });
});

describe("next and new", () => {
  test("new works once every ticket is finished", () => {
    setStatus("Resolved");
    write(join(issues, "README.md"), REGISTRY.replace(ROW, ""));
    let result = run(root, "new", "After the last fix");
    expect(result.code, result.out + result.err).toBe(0);
    const registry = read(join(issues, "README.md"));
    expect(registry).toContain(
      "|---|---|---|---|\n| [CG-2](CG-2.md) | P2 | Open | After the last fix |\n\nNext",
    );
    expect(registry).toContain("Next available identifier: **CG-3**.");
    result = run(root, "check");
    expect(result.code, result.out + result.err).toBe(0);
    expect(errors(result.out)).toEqual([]);
  });

  test("a registry without a table is refused, not corrupted", () => {
    const registry = join(issues, "README.md");
    const text = "Next available identifier: **CG-2**.\n";
    write(registry, text);
    const { code, out, err } = run(root, "new", "Nowhere to go");
    expect(code, out).not.toBe(0);
    expect(err).toBe("registry has no issue table to add the row to\n");
    expect(read(registry)).toBe(text);
    expect(existsSync(join(issues, "CG-2.md"))).toBe(false);
  });

  test("next honours the registry counter and untracked files", () => {
    const readme = join(issues, "README.md");
    write(readme, read(readme).replace("**CG-2**", "**CG-4**"));
    expect(run(root, "next").out).toBe("CG-4\n");
    write(join(issues, "CG-6.md"), "# CG-6: Someone else\n\n- Status: Open\n");
    expect(run(root, "next").out).toBe("CG-7\n");
  });

  test("new allocates the file and the row", () => {
    let result = run(root, "new", "Guard test issue", "--priority", "P3", "--area", "Docs");
    expect(result.code, result.err).toBe(0);
    expect(result.out).toBe("created docs/private/issues/CG-2.md and registry row; next is CG-3\n");
    const created = join(issues, "CG-2.md");
    expect(read(created).startsWith("# CG-2: Guard test issue\n")).toBe(true);
    const registry = read(join(issues, "README.md"));
    expect(registry).toContain("| [CG-2](CG-2.md) | P3 | Open | Guard test issue |");
    expect(registry).toContain("Next available identifier: **CG-3**.");
    result = run(root, "check");
    expect(result.code, result.err).toBe(0);
    expect(errors(result.out)).toEqual([]);
  });

  test("new never overwrites", () => {
    write(join(issues, "CG-2.md"), "# CG-2: Pre-existing\n\n- Status: Open\n");
    const { code } = run(root, "new", "Another");
    expect(code).toBe(0);
    expect(existsSync(join(issues, "CG-3.md"))).toBe(true);
    expect(read(join(issues, "CG-2.md"))).toBe("# CG-2: Pre-existing\n\n- Status: Open\n");
  });

  test("invalid input leaves the registry unchanged", () => {
    for (const title of ["", "a|b", "a\nb"]) {
      const { code, err } = run(root, "new", title);
      expect(code).toBe(1);
      expect(err).toBe(
        "title must be nonempty single-line text without control characters or pipes\n",
      );
    }
    expect(read(join(issues, "README.md"))).toBe(REGISTRY);
    expect(existsSync(join(issues, "CG-2.md"))).toBe(false);
  });

  test("parallel allocators preserve every row", async () => {
    const results = await parallel(
      root,
      Array.from({ length: 8 }, (_, i) => `Parallel ${i}`),
    );
    for (const result of results) expect(result.code, result.out + result.err).toBe(0);
    const { code, out, err } = run(root, "check");
    expect(code, out + err).toBe(0);
    expect(report(out).issues).toBe(9);
    const created = results.map((r) => r.out.match(/CG-(\d+)\.md/)?.[1]).sort();
    expect(new Set(created).size).toBe(8);
  });
});

describe("where the records live", () => {
  test("a checkout without the records has nothing to check and cannot allocate", () => {
    for (const layout of ["public/code/docs/private", "empty/docs/private/issues"]) {
      const made = join(folder, layout);
      mkdirSync(made, { recursive: true });
      const where = made.endsWith("private") ? made : join(made, "..");
      const checked = run(where, "check");
      expect(checked.code, checked.out + checked.err).toBe(0);
      expect(report(checked.out)).toEqual({
        skipped: "the private records repository is not checked out at docs/private/",
        errors: [],
      });
      for (const command of [["next"], ["new", "Found without records"]]) {
        const { code, out, err } = run(where, ...command);
        expect(code, out).toBe(1);
        expect(err).toBe(
          "issue records live in the private records repository; check it out at docs/private/ first\n",
        );
      }
      expect(readdirSync(made, { recursive: true }).length).toBe(0);
    }
  });

  test("records that are not their own repository fail closed", () => {
    // Copied into a public checkout without their history, Git would answer
    // for the enclosing repository, where the folder is ignored.
    const checkout = join(folder, "copy/code");
    const copied = join(checkout, "docs/private/issues");
    write(join(copied, "CG-1.md"), CG1);
    write(join(copied, "README.md"), REGISTRY);
    write(join(checkout, ".gitignore"), "/docs/private/\n");
    git(checkout, "init", "-q");
    for (const command of [["check"], ["next"], ["new", "Found in a copy"]]) {
      const { code, out, err } = run(join(copied, ".."), ...command);
      expect(code, out).toBe(1);
      expect(err).toBe(
        "docs/private/ is not its own git repository; issue history could not be verified\n",
      );
    }
    expect(existsSync(join(copied, "CG-2.md"))).toBe(false);
  });

  test("a records repository without a commit allocates and checks", () => {
    const fresh = join(folder, "fresh/code/docs/private");
    write(join(fresh, "issues/README.md"), REGISTRY.replace(ROW, "").replace("CG-2", "CG-1"));
    git(fresh, "init", "-q");
    let result = run(fresh, "check");
    expect(result.code, result.out + result.err).toBe(0);
    // An empty table takes its first row under the header.
    for (const [n, title] of [
      [1, "First finding"],
      [2, "Second finding"],
    ] as const) {
      result = run(fresh, "new", title);
      expect(result.code, result.out + result.err).toBe(0);
      expect(result.out).toContain(`created docs/private/issues/CG-${n}.md`);
    }
    expect(read(join(fresh, "issues/README.md"))).toContain(
      "|---|---|---|---|\n| [CG-1](CG-1.md) | P2 | Open | First finding |\n" +
        "| [CG-2](CG-2.md) | P2 | Open | Second finding |\n\nNext",
    );
    result = run(fresh, "check");
    expect(result.code, result.out + result.err).toBe(0);
    expect(report(result.out).issues).toBe(2);
  });

  test("shallow history fails closed", () => {
    const clone = join(folder, "clone/docs/private");
    git(folder, "clone", "-q", "--depth=1", `file://${root}`, clone);
    for (const command of [["check"], ["next"], ["new", "Shallow"]]) {
      const { code, out, err } = run(clone, ...command);
      expect([code, out, err]).toEqual([
        1,
        "",
        "issue checks require full history; run git fetch --unshallow\n",
      ]);
    }
  });
});
