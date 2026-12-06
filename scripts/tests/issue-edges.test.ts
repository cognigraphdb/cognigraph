// The ticket tool's command line, every check finding, registry formats, the
// lock and file modes, and where it finds the records.
import { afterEach, beforeEach, describe, expect, setDefaultTimeout, test } from "bun:test";
import { chmodSync, cpSync, existsSync, readdirSync, statSync } from "node:fs";
import { join, resolve } from "node:path";
import {
  git,
  REGISTRY,
  ROW,
  read,
  records,
  report,
  run,
  runWith,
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
  root = records(folder);
  issues = join(root, "issues");
});
afterEach(() => cleanup());

const TOP = "usage: issue.ts [-h] {check,next,new} ...\n";
const NEW = "usage: issue.ts new [-h] [--priority {P0,P1,P2,P3}] [--area AREA] title\n";

const rows = () =>
  read(join(issues, "README.md"))
    .split("\n")
    .filter((line) => line.startsWith("| [CG-"));

describe("command line, as argparse reads it", () => {
  test("usage errors exit 2 with the parser's usage line", () => {
    const cases: [string[], string][] = [
      [[], `${TOP}issue.ts: error: the following arguments are required: cmd\n`],
      [["--x"], `${TOP}issue.ts: error: the following arguments are required: cmd\n`],
      [["--"], `${TOP}issue.ts: error: the following arguments are required: cmd\n`],
      [
        ["bogus"],
        `${TOP}issue.ts: error: argument cmd: invalid choice: 'bogus' (choose from 'check', 'next', 'new')\n`,
      ],
      [
        // Bun itself takes a first "--" after the script, so this reaches the
        // parser as `-- -- check`.
        ["--", "--", "--", "check"],
        `${TOP}issue.ts: error: argument cmd: invalid choice: '--' (choose from 'check', 'next', 'new')\n`,
      ],
      [["check", "extra"], `${TOP}issue.ts: error: unrecognized arguments: extra\n`],
      [["check", "--area", "x"], `${TOP}issue.ts: error: unrecognized arguments: --area x\n`],
      [["--x", "check", "-y"], `${TOP}issue.ts: error: unrecognized arguments: --x -y\n`],
      [["check", "--"], `${TOP}issue.ts: error: unrecognized arguments: --\n`],
      [["next", "--"], `${TOP}issue.ts: error: unrecognized arguments: --\n`],
      [["new"], `${NEW}issue.ts new: error: the following arguments are required: title\n`],
      [["new", "--"], `${NEW}issue.ts new: error: the following arguments are required: title\n`],
      [["new", "-x"], `${NEW}issue.ts new: error: the following arguments are required: title\n`],
      [
        ["new", "-1.5x"],
        `${NEW}issue.ts new: error: the following arguments are required: title\n`,
      ],
      [
        ["new", "x", "--priority", "P9"],
        `${NEW}issue.ts new: error: argument --priority: invalid choice: 'P9' (choose from 'P0', 'P1', 'P2', 'P3')\n`,
      ],
      [
        ["new", "--priority=P1=x", "y"],
        `${NEW}issue.ts new: error: argument --priority: invalid choice: 'P1=x' (choose from 'P0', 'P1', 'P2', 'P3')\n`,
      ],
      [
        ["new", "x", "--priority"],
        `${NEW}issue.ts new: error: argument --priority: expected one argument\n`,
      ],
      [
        ["new", "x", "--area"],
        `${NEW}issue.ts new: error: argument --area: expected one argument\n`,
      ],
      [
        ["new", "--priority", "--area", "x"],
        `${NEW}issue.ts new: error: argument --priority: expected one argument\n`,
      ],
      [
        ["new", "--area", "-x", "y"],
        `${NEW}issue.ts new: error: argument --area: expected one argument\n`,
      ],
      [["--help=1"], `${TOP}issue.ts: error: argument -h/--help: ignored explicit argument '1'\n`],
      [
        ["new", "x", "--help=2"],
        `${NEW}issue.ts new: error: argument -h/--help: ignored explicit argument '2'\n`,
      ],
      [["new", "x", "y"], `${TOP}issue.ts: error: unrecognized arguments: y\n`],
      [["new", "x", "-x"], `${TOP}issue.ts: error: unrecognized arguments: -x\n`],
      [["new", "-x", "x"], `${TOP}issue.ts: error: unrecognized arguments: -x\n`],
      [["new", "x", "--zz=1", "y"], `${TOP}issue.ts: error: unrecognized arguments: --zz=1 y\n`],
      [
        ["new", "x", "--", "--area", "a"],
        `${TOP}issue.ts: error: unrecognized arguments: --area a\n`,
      ],
      [["new", "x", "--", "--"], `${TOP}issue.ts: error: unrecognized arguments: --\n`],
      [["new", "--", "--", "x"], `${TOP}issue.ts: error: unrecognized arguments: x\n`],
      // Abbreviations are refused rather than expanded.
      [["new", "--prio", "P1", "x"], `${TOP}issue.ts: error: unrecognized arguments: --prio x\n`],
    ];
    for (const [args, err] of cases) {
      expect([args, run(root, ...args)]).toEqual([args, { code: 2, out: "", err }]);
    }
    expect(rows()).toEqual([ROW.trimEnd()]);
    // The command line is read before the records are looked for.
    expect(run(folder, "new").code).toBe(2);
  });

  test("a -- before the command is dropped", () => {
    // Bun takes the first "--" itself, so the parser sees `-- check`.
    const plain = run(root, "check");
    expect(plain.code).toBe(0);
    expect(run(root, "--", "--", "check")).toEqual(plain);
    expect(run(root, "--", "--", "next")).toEqual({ code: 0, out: "CG-2\n", err: "" });
  });

  test("help goes to standard output and wins over what follows it", () => {
    for (const args of [["-h"], ["--help"], ["-h", "check"], ["-h", "bogus"]]) {
      const { code, out, err } = run(root, ...args);
      expect([code, err, out.startsWith(TOP)]).toEqual([0, "", true]);
      expect(out).toContain("  {check,next,new}\n");
    }
    for (const args of [
      ["check", "-h"],
      ["next", "--help"],
    ]) {
      const { code, out } = run(root, ...args);
      expect([code, out]).toEqual([
        0,
        `usage: issue.ts ${args[0]} [-h]\n\noptions:\n  -h, --help  show this help message and exit\n`,
      ]);
    }
    const { code, out } = run(root, "new", "x", "--area", "a", "-h");
    expect([code, out]).toEqual([
      0,
      `${NEW}\npositional arguments:\n  title\n\noptions:\n  -h, --help            show this help message and exit\n  --priority {P0,P1,P2,P3}\n  --area AREA\n`,
    ]);
    // An error met first is reported first.
    expect(run(root, "new", "--priority", "P9", "-h").code).toBe(2);
    expect(rows()).toEqual([ROW.trimEnd()]);
  });

  test("titles that look like options, separators, repeated and joined values", () => {
    const allocations: [string[], string, string, string][] = [
      [["new", "--", "-x"], "-x", "P2", "Unassigned"],
      [["new", "-1"], "-1", "P2", "Unassigned"],
      [["new", "-.5"], "-.5", "P2", "Unassigned"],
      [["new", "-"], "-", "P2", "Unassigned"],
      [["new", "-x y"], "-x y", "P2", "Unassigned"],
      [["new", "--area=-x", "y"], "y", "P2", "-x"],
      [["new", "--area", "-x y", "z"], "z", "P2", "-x y"],
      [["new", "--area=a=b", "w"], "w", "P2", "a=b"],
      [["new", "v", "--priority=P1", "--priority=P3"], "v", "P3", "Unassigned"],
      [["new", "--priority", "P0", "u"], "u", "P0", "Unassigned"],
      [["new", "t", "--"], "t", "P2", "Unassigned"],
      [["new", "--area", "a", "--", "s"], "s", "P2", "a"],
      [["--", "new", "r"], "r", "P2", "Unassigned"],
      [["new", "--area=a b", "q"], "q", "P2", "a b"],
    ];
    allocations.forEach(([args, title, priority, area], i) => {
      const n = i + 2;
      const result = run(root, ...args);
      expect([args, result.code, result.err]).toEqual([args, 0, ""]);
      const record = read(join(issues, `CG-${n}.md`));
      expect(record.split("\n").slice(0, 5)).toEqual([
        `# CG-${n}: ${title}`,
        "",
        "- Status: Open",
        `- Priority: ${priority}`,
        `- Area: ${area}`,
      ]);
      expect(rows().at(-1)).toBe(`| [CG-${n}](CG-${n}.md) | ${priority} | Open | ${title} |`);
    });
    expect(run(root, "--", "check").code).toBe(0);
  });

  test("title and area must be nonempty single-line text without pipes", () => {
    const cases: [string[], string][] = [
      [["new", "   "], "title"],
      [["new", "tab\there"], "title"],
      [["new", "del\x7f"], "title"],
      [["new", "x", "--area="], "area"],
      [["new", "x", "--area", "a|b"], "area"],
      [["new", "x", "--area", "esc\x1b"], "area"],
      [["new", "|", "--area", "\x01"], "title"],
    ];
    for (const [args, label] of cases) {
      expect(run(root, ...args)).toEqual({
        code: 1,
        out: "",
        err: `${label} must be nonempty single-line text without control characters or pipes\n`,
      });
    }
    expect(read(join(issues, "README.md"))).toBe(REGISTRY);
    // Not a control character: the title is stripped, the area kept as given.
    const result = run(root, "new", "  Padded title 　", "--area", " Docs\u0085");
    expect(result.code, result.err).toBe(0);
    const record = read(join(issues, "CG-2.md"));
    expect(record.startsWith("# CG-2: Padded title\n")).toBe(true);
    expect(record).toContain("\n- Area:  Docs\u0085\n");
    expect(rows().at(-1)).toBe("| [CG-2](CG-2.md) | P2 | Open | Padded title |");
  });
});

describe("check findings", () => {
  test("every finding of a broken tree, in order", () => {
    write(
      join(issues, "README.md"),
      REGISTRY.replace(
        ROW,
        `${ROW}| [CG-3](CG-3.md) | P2 | Open | Other |\n| [CG-6](CG-6.md) | P1 | Open | Ghost |\n`,
      ).replace("**CG-2**", "**CG-9**"),
    );
    write(join(issues, "CG-2.md"), "Title only\n");
    write(join(issues, "CG-3.md"), "# CG-4: Wrong number\n\n- Status: Done\n");
    write(join(issues, "CG-5.md"), "# CG-5: Café\n\n- Status: Open   \n- Priority: P3  \n");
    // Committed, so a record without a heading is compared by its first line.
    git(root, "add", "-A");
    git(root, "commit", "-qm", "broken");
    const { code, out } = run(root, "check");
    expect(code).toBe(1);
    expect(report(out)).toEqual({
      issues: 4,
      registry_rows: 3,
      held_on_other_branches: {},
      errors: [
        "CG-2.md: first line must be '# CG-N: Title'",
        "CG-2.md: missing '- Status:' line",
        "CG-2.md: no registry row in issues/README.md",
        "CG-3.md: unknown status 'Done'",
        "CG-3.md: heading says CG-4",
        "CG-3: file priority is missing or differs from registry",
        "CG-3: file status 'Done' but registry says 'Open'",
        "CG-3: registry title differs from file title",
        "CG-5.md: no registry row in issues/README.md",
        "registry row CG-6 has no issues/CG-6.md",
        "CG-4 is missing; identifiers must be contiguous",
        "registry says next is CG-9; highest existing is CG-5 so it must be CG-6",
      ],
    });
    // Rows count as taken identifiers; the counter wins when it is higher.
    expect(run(root, "next").out).toBe("CG-9\n");
  });

  test("status and priority lines tolerate trailing spaces; an empty file has no heading", () => {
    write(
      join(issues, "CG-1.md"),
      "# CG-1: Original defect  \n\n- Status: Open \t\n- Priority: P2 \n",
    );
    expect(report(run(root, "check").out).errors).toEqual([]);
    write(join(issues, "CG-1.md"), " \n\n");
    expect(report(run(root, "check").out).errors).toEqual([
      "CG-1.md: first line must be '# CG-N: Title'",
      "CG-1.md: missing '- Status:' line",
      "CG-1: file priority is missing or differs from registry",
      "CG-1: registry title differs from file title",
      "CG-1: title changed from the committed record ('Original defect' -> ''). " +
        "Issue identities are stable; allocate a new one with scripts/issue.ts new.",
    ]);
  });

  test("the report escapes non-ASCII text as json.dumps does", () => {
    write(join(issues, "CG-1.md"), "# CG-1: Café\n\n- Status: Open\n- Priority: P2\n");
    write(join(issues, "README.md"), REGISTRY.replace("Original defect", "Café"));
    const { out } = run(root, "check");
    expect(out).toContain("('Original defect' -> 'Caf\\u00e9')");
  });

  test("registry rows that cannot be read stop the check", () => {
    const cases: [string, string][] = [
      [REGISTRY.replace(ROW, `${ROW}${ROW}`), "registry lists CG-1 twice\n"],
      [
        REGISTRY.replace(ROW, "| [CG-1](CG-1.md) | P5 | Open | Bad priority |\n"),
        "registry contains a malformed issue row\n",
      ],
      [
        REGISTRY.replace("(CG-1.md)", "(CG-7.md)"),
        "registry link for CG-1 points to another issue\n",
      ],
    ];
    for (const [text, err] of cases) {
      write(join(issues, "README.md"), text);
      for (const command of ["check", "next"]) {
        expect(run(root, command)).toEqual({ code: 1, out: "", err });
      }
    }
    write(
      join(issues, "README.md"),
      REGISTRY.replace("Next available identifier: **CG-2**.\n", ""),
    );
    const missing = { code: 1, out: "", err: "registry has no 'Next available identifier' line\n" };
    expect(run(root, "check")).toEqual(missing);
    expect(run(root, "next")).toEqual(missing);
    expect(run(root, "new", "x")).toEqual(missing);
  });

  test("a registry that is not UTF-8 stops every command without a report", () => {
    write(join(issues, "README.md"), new Uint8Array([0xff, 0xfe, 0x0a]));
    for (const command of [["check"], ["next"], ["new", "x"]]) {
      const { code, out } = run(root, ...command);
      expect([code, out]).toEqual([1, ""]);
    }
    expect(existsSync(join(issues, "CG-2.md"))).toBe(false);
  });

  // On a case-insensitive file system (the macOS default) cg-9.md is the file
  // CG-9.md, so allocating CG-9 would fail; it is refused on every system.
  test("a ticket name that matches only when case is ignored is a finding and blocks new", () => {
    // Reported sorted: APFS lists cg-4.md before cg-2.md.
    for (const name of ["cg-9.md", "Cg-02.MD\n", "Cg-5.Md", "cg-4.md", "cg-2.md", "cg-9.md.orig"]) {
      write(join(issues, name), `stray ${name}`);
    }
    const findings = [
      ["Cg-02.MD\n", "02"],
      ["Cg-5.Md", "5"],
      ["cg-2.md", "2"],
      ["cg-4.md", "4"],
      ["cg-9.md", "9"],
    ].map(
      ([name, digits]) =>
        `${name}: matches a ticket file name only when case is ignored; rename or remove it ` +
        `(on a case-insensitive file system it is CG-${digits}.md)`,
    );
    const checked = run(root, "check");
    expect(checked.code).toBe(1);
    expect(report(checked.out)).toEqual({
      issues: 1,
      registry_rows: 1,
      held_on_other_branches: {},
      errors: findings,
    });
    const listing = readdirSync(issues).sort();
    const created = run(root, "new", "Blocked by a name");
    expect(created).toEqual({
      code: 1,
      out: "",
      err: `refusing to allocate an identifier:\n${findings.join("\n")}\n`,
    });
    expect(readdirSync(issues).sort()).toEqual([...listing, ".registry.lock"].sort());
    expect(read(join(issues, "README.md"))).toBe(REGISTRY);
    expect(read(join(issues, "cg-9.md"))).toBe("stray cg-9.md");
    expect(git(root, "status", "--porcelain", "--", "issues/README.md", "issues/CG-1.md")).toBe("");
  });

  test("a record committed under a subfolder cannot be read back", () => {
    write(join(issues, "sub/CG-2.md"), "# CG-2: Nested\n\n- Status: Open\n- Priority: P2\n");
    git(root, "add", "-A");
    git(root, "commit", "-qm", "nested");
    expect(run(root, "check")).toEqual({
      code: 1,
      out: "",
      err: "git show failed; issue history could not be verified\n",
    });
  });
});

describe("what counts", () => {
  test("file names: any decimal digits, leading zeros, a trailing newline", () => {
    write(
      join(issues, "README.md"),
      REGISTRY.replace(ROW, `${ROW}| [CG-2](CG-2.md) | P2 | Open | Arabic two |\n`).replace(
        "**CG-2**",
        "**CG-3**",
      ),
    );
    write(
      join(issues, "CG-\u0662.md"),
      "# CG-\u0662: Arabic two\n\n- Status: Open\n- Priority: P2\n",
    );
    expect(report(run(root, "check").out).errors).toEqual([]);
    expect(run(root, "next").out).toBe("CG-3\n");
    write(join(issues, "CG-03.md"), "# CG-3: Leading zero\n\n- Status: Open\n- Priority: P2\n");
    expect(run(root, "next").out).toBe("CG-4\n");
    write(join(issues, "CG-6.md\n"), "# CG-6: Newline in the name\n\n- Status: Open\n");
    expect(run(root, "next").out).toBe("CG-7\n");
  });

  test("an untracked record in a subfolder counts in history but not as a file", () => {
    write(join(issues, "sub/CG-8.md"), "x\n");
    expect(run(root, "next").out).toBe("CG-9\n");
    expect(report(run(root, "check").out).errors).toEqual([
      "CG-8: recorded issue is missing from the working tree",
    ]);
  });

  test("a registry row takes its identifier even without a file", () => {
    write(
      join(issues, "README.md"),
      REGISTRY.replace(ROW, `${ROW}| [CG-9](CG-9.md) | P2 | Open | Ghost |\n`),
    );
    expect(run(root, "next").out).toBe("CG-10\n");
  });

  test("padded registry cells are read without their padding", () => {
    write(
      join(issues, "README.md"),
      REGISTRY.replace(ROW, "| [CG-1](CG-1.md) | P2 |  Open  |  Original defect   |  \n"),
    );
    expect(run(root, "check")).toEqual({
      code: 0,
      out: '{\n  "issues": 1,\n  "registry_rows": 1,\n  "held_on_other_branches": {},\n  "errors": []\n}\n',
      err: "",
    });
  });

  test("status, priority and counter lines count only at the start of a line", () => {
    write(
      join(issues, "CG-1.md"),
      "# CG-1: Original defect\n\nOld - Status: Resolved\nx- Priority: P0\n- Status: Open\n- Priority: P2\n",
    );
    write(
      join(issues, "README.md"),
      REGISTRY.replace(
        "\nNext available",
        "\nNot the Next available identifier: **CG-9**.\nNext available",
      ),
    );
    expect(report(run(root, "check").out).errors).toEqual([]);
    expect(run(root, "next").out).toBe("CG-2\n");
  });

  test("a status runs to the end of its line, line separators included", () => {
    write(
      join(issues, "CG-1.md"),
      "# CG-1: Original defect\n\n- Status: Open\u2028x\n- Priority: P2\n",
    );
    const { out } = run(root, "check");
    expect(out).toContain("CG-1.md: unknown status 'Open\\u2028x'");
    expect(report(out).errors).toContain(
      "CG-1: file status 'Open\u2028x' but registry says 'Open'",
    );
  });

  test("the committed title is the one of the oldest record that added the file", () => {
    for (const title of ["First", "Second"]) {
      write(join(issues, "CG-2.md"), `# CG-2: ${title}\n\n- Status: Open\n- Priority: P2\n`);
      write(
        join(issues, "README.md"),
        REGISTRY.replace(ROW, `${ROW}| [CG-2](CG-2.md) | P2 | Open | ${title} |\n`).replace(
          "**CG-2**",
          "**CG-3**",
        ),
      );
      git(root, "add", "-A");
      git(root, "commit", "-qm", title);
      if (title === "First") {
        git(root, "rm", "-q", "issues/CG-2.md");
        git(root, "commit", "-qm", "removed");
      }
    }
    expect(report(run(root, "check").out).errors).toEqual([
      "CG-2: title changed from the committed record ('First' -> 'Second'). " +
        "Issue identities are stable; allocate a new one with scripts/issue.ts new.",
    ]);
  });
});

describe("registry text", () => {
  test("Windows line ends are read and written back as newlines", () => {
    write(join(issues, "README.md"), REGISTRY.replaceAll("\n", "\r\n"));
    expect(run(root, "check").code).toBe(0);
    expect(run(root, "new", "Found").code).toBe(0);
    expect(read(join(issues, "README.md"))).toBe(
      REGISTRY.replace(ROW, `${ROW}| [CG-2](CG-2.md) | P2 | Open | Found |\n`).replace(
        "**CG-2**.\n",
        "**CG-3**.",
      ),
    );
  });

  test("the counter line takes the whitespace after it with it, as re.sub did", () => {
    write(join(issues, "README.md"), `${REGISTRY}\nMore text\n`);
    expect(run(root, "new", "Found").code).toBe(0);
    expect(read(join(issues, "README.md")).endsWith("**CG-3**.\nMore text\n")).toBe(true);
    write(join(issues, "README.md"), REGISTRY.replace("**CG-2**.\n", "**CG-3**.  \n\n\n"));
    expect(run(root, "new", "Again").code).toBe(0);
    expect(
      read(join(issues, "README.md")).endsWith("Again |\n\nNext available identifier: **CG-4**."),
    ).toBe(true);
  });

  test("a row on the last line without a newline gets the new row joined to it", () => {
    write(
      join(issues, "README.md"),
      `Next available identifier: **CG-2**.\n\n|---|---|---|---|\n${ROW.trimEnd()}`,
    );
    expect(run(root, "new", "Found").code).toBe(0);
    expect(read(join(issues, "README.md"))).toBe(
      `Next available identifier: **CG-3**.\n|---|---|---|---|\n${ROW.trimEnd()}| [CG-2](CG-2.md) | P2 | Open | Found |\n`,
    );
  });

  test("rows go after the last row, not after the first table", () => {
    write(
      join(issues, "README.md"),
      `| A | B | C | D |\n|---|---|---|---|\n| x | y | z | w |\n\n${REGISTRY}\nTail\n`,
    );
    expect(run(root, "new", "Found").code).toBe(0);
    expect(read(join(issues, "README.md"))).toContain(
      `${ROW}| [CG-2](CG-2.md) | P2 | Open | Found |\n\nNext available identifier: **CG-3**.\nTail\n`,
    );
  });
});

describe("files the allocator writes", () => {
  test("the lock keeps its inode, the registry its mode, and no temporary file is left", () => {
    const lock = join(issues, ".registry.lock");
    expect(existsSync(lock)).toBe(false);
    chmodSync(join(issues, "README.md"), 0o640);
    expect(run(root, "new", "First").code).toBe(0);
    const inode = statSync(lock).ino;
    expect(run(root, "new", "Second").code).toBe(0);
    expect(statSync(lock).ino).toBe(inode);
    expect(statSync(join(issues, "README.md")).mode & 0o777).toBe(0o640);
    expect(statSync(join(issues, "CG-2.md")).mode & 0o777).toBe(0o644 & ~process.umask());
    expect(readdirSync(issues).filter((name) => name.endsWith(".tmp"))).toEqual([]);
  });

  // An immutable registry (chflags uchg, macOS) cannot be replaced, so the
  // write fails after both records are written: they are removed again, the
  // registry is left alone and no temporary file stays behind.
  const darwin = process.platform === "darwin";
  test.if(darwin)("a failed write removes the records this run created", () => {
    git(root, "checkout", "-q", "-b", "a");
    write(join(issues, "CG-2.md"), "# CG-2: Found on a\n\n- Status: Open\n- Priority: P2\n");
    git(root, "add", "-A");
    git(root, "commit", "-qm", "a");
    git(root, "checkout", "-q", "-");
    const registry = join(issues, "README.md");
    expect(Bun.spawnSync(["chflags", "uchg", registry]).exitCode).toBe(0);
    let result: { code: number; out: string; err: string };
    try {
      result = run(root, "new", "Blocked by the registry");
    } finally {
      expect(Bun.spawnSync(["chflags", "nouchg", registry]).exitCode).toBe(0);
    }
    expect([result.code, result.out]).toEqual([1, ""]);
    expect(result.err).toContain("EPERM: operation not permitted, rename");
    expect(readdirSync(issues).sort()).toEqual([".registry.lock", "CG-1.md", "README.md"]);
    expect(read(registry)).toBe(REGISTRY);
  });

  // bun test runs in UTC; the tool runs in the zone it is given, and the
  // expected date is taken in that zone, before and after the run in case
  // midnight falls between. UTC+14 and UTC-11 are never on the same day, so
  // each record shows it is dated in its own zone, not in UTC.
  test("a new record carries today's local date and the template", () => {
    const dateIn = (timeZone: string) =>
      new Intl.DateTimeFormat("en-CA", {
        timeZone,
        year: "numeric",
        month: "2-digit",
        day: "2-digit",
      }).format(new Date());
    const found: string[] = [];
    for (const [index, zone] of ["Pacific/Kiritimati", "Pacific/Pago_Pago"].entries()) {
      const before = dateIn(zone);
      const args = ["new", `Dated ${index}`, "--priority", "P1", "--area", "Server / jobs"];
      const result = runWith(root, { TZ: zone }, ...args);
      const after = dateIn(zone);
      expect(result.code).toBe(0);
      const date = /^- Found: (.*)$/m.exec(read(join(issues, `CG-${index + 2}.md`)))?.[1];
      expect([before, after]).toContain(date as string);
      found.push(date as string);
    }
    expect(found[0]).not.toBe(found[1]);
    const today = found[0];
    expect(read(join(issues, "CG-2.md"))).toBe(`# CG-2: Dated 0

- Status: Open
- Priority: P1
- Area: Server / jobs
- Found: ${today}
- Verification: Pending

## Problem and evidence

Describe the affected behavior, the source or live evidence, and the
reproduction or failure sequence. Source-confirmed findings are distinct from
live reproductions.

## Acceptance

- [ ] State the observable behavior that closes this issue.
- [ ] Name the gate that proves it (tests, real-runtime regression, or link/example verification for documentation).
`);
  });
});

describe("where the tool looks", () => {
  test("without COGNIGRAPH_ROOT, or with it empty, it uses the checkout it sits in", () => {
    const code = join(folder, "code");
    cpSync(resolve(import.meta.dir, "../issue.ts"), join(code, "scripts/issue.ts"));
    cpSync(resolve(import.meta.dir, "../lib"), join(code, "scripts/lib"), { recursive: true });
    for (const value of [undefined, ""]) {
      const env: Record<string, string | undefined> = { ...process.env, COGNIGRAPH_ROOT: value };
      if (value === undefined) delete env.COGNIGRAPH_ROOT;
      const result = Bun.spawnSync(["bun", join(code, "scripts/issue.ts"), "next"], {
        cwd: folder,
        env,
      });
      expect(result.stdout.toString()).toBe("CG-2\n");
    }
  });

  test("a relative COGNIGRAPH_ROOT is read from the working directory", () => {
    const result = Bun.spawnSync(
      ["bun", resolve(import.meta.dir, "../issue.ts"), "new", "Relative"],
      {
        cwd: folder,
        env: { ...process.env, COGNIGRAPH_ROOT: "code" },
      },
    );
    expect([result.exitCode, result.stdout.toString()]).toEqual([
      0,
      "created docs/private/issues/CG-2.md and registry row; next is CG-3\n",
    ]);
  });
});
