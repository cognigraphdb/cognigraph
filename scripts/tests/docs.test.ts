// Documentation navigation in isolated Git working trees: public links and
// anchors, the public changelog, the private records and their change-record
// index, and hash-bound frozen originals.
import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  symlinkSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { activeLines, check, parseArgs, renderIndex } from "../check-docs";

const SCRIPTS = join(import.meta.dir, "..");
const CHANGELOG =
  "# Changelog\n\n## v1.0.1 - 2026-01-03\n\n- Second.\n\n## v1.0.0 - 2026-01-02\n\n- First.\n";
const RECORD =
  "# Record\n\n- Date: 2026-01-02\n- Status: v1.0.0\n- Kind: Change\n\n## What changed\n\nText.\n";

let temp: string;
let root: string;
beforeEach(() => {
  temp = realpathSync(mkdtempSync(join(tmpdir(), "docs-")));
  root = join(temp, "code");
  mkdirSync(root);
  Bun.spawnSync(["git", "init", "-q", root]);
  for (const name of ["README.md", "AGENTS.md"]) write(name, "# Test checkout\n");
  write("CHANGELOG.md", CHANGELOG);
  // As in the real repository: the private records checkout is ignored.
  write(".gitignore", "/docs/private/\n");
});
afterEach(() => rmSync(temp, { recursive: true, force: true }));

function write(name: string, content: string | Uint8Array) {
  const path = join(root, name);
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, content);
  return path;
}
const run = (options: { includeProduct?: boolean; writeIndex?: boolean } = {}) =>
  check({ root, ...options });
const errors = (options = {}) => run(options).errors;

/** A private records checkout with one change record and a current index. */
function records() {
  write("docs/private/plans/documentation-migration-2026-09-10.json", "{}");
  write("docs/private/changelog/2026-01-02-record.md", RECORD);
  run({ writeIndex: true });
}
const policy = (entries: unknown) =>
  write(
    "docs/private/docs-links.json",
    JSON.stringify({ schema: "cognigraph-docs-links-v1", frozen_link_exceptions: entries }),
  );
function freeze(name: string, content: string) {
  const path = write(name, content);
  policy({
    [name]: {
      sha256: createHash("sha256").update(readFileSync(path)).digest("hex"),
      reason: "Preserved original; maintained navigation is separate.",
    },
  });
  return path;
}

describe("public documents", () => {
  test("all target types and anchors are checked", () => {
    write("docs/reference/guide.md", "# Guide\n\n## Existing\n");
    const targets = [
      "../fixtures/m23/",
      "../.github/workflows/ci.yml",
      "../../missing.md",
      "../../missing.json",
      "guide.md#absent",
    ];
    write("docs/reference/new.md", targets.map((t, i) => `[Target ${i}](${t})`).join("\n"));
    const found = errors();
    expect(found).toEqual([
      "code/docs/reference/new.md:1: missing ../fixtures/m23/",
      "code/docs/reference/new.md:2: missing ../.github/workflows/ci.yml",
      "code/docs/reference/new.md:3: missing ../../missing.md",
      "code/docs/reference/new.md:4: missing ../../missing.json",
      "code/docs/reference/new.md:5: missing anchor guide.md#absent",
    ]);
  });

  test("links and encoded targets pass", () => {
    write("fixtures/m23/README.md", "# Templates\n");
    write(".github/workflows/ci.yml", "name: CI\n");
    write("docs/reference/guide.md", "# Guide\n\n## Existing\n");
    write("docs/reference/with space.json", "{}");
    write(
      "docs/architecture/deep/page.md",
      "[Fixtures](../../../fixtures/m23/)\n" +
        "[Workflow](../../../.github/workflows/ci.yml)\n" +
        "[Guide](../../reference/guide.md#existing)\n" +
        "[JSON](../../reference/with%20space.json)\n",
    );
    const report = run();
    expect(report.errors).toEqual([]);
    expect([report.private_documents, report.private_records_checked]).toEqual([0, false]);
  });

  test("source examples are not navigation", () => {
    write(
      "docs/reference/examples.md",
      "```md\n[Example](missing.md)\n```\n`[Inline example](missing.json)`\n" +
        "~~~~\n[Tilde](missing.md)\n~~~\n[Still fenced](missing.md)\n~~~~\n" +
        "``double `[ticks](missing.md)` ``\n",
    );
    expect(errors()).toEqual([]);
  });

  test("titles, angle brackets, images, external links and self anchors", () => {
    write("docs/reference/guide.md", "# Guide\n\n## Existing Part\n");
    write(
      "docs/reference/page.md",
      "# Page\n\n" +
        "[t](guide.md#existing-part \"Title\") [t2](guide.md 'x') [a](<guide.md#existing-part>)\n" +
        "![img](missing.png) [web](https://x.org/missing.md) [mail](mailto:a@b) [proto](//h/p)\n" +
        "[self](#page) [self-missing](#gone) [query](guide.md?x=1#existing-part)\n",
    );
    expect(errors()).toEqual([
      "code/docs/reference/page.md:4: missing missing.png",
      "code/docs/reference/page.md:5: missing anchor #gone",
    ]);
  });

  test("a malformed URL is reported and the rest of the line still checked", () => {
    write("docs/reference/page.md", "[v6](//[bad/x) [ok](page.md) [gone](none.md)\n");
    expect(errors()).toEqual([
      "code/docs/reference/page.md:1: malformed link //[bad/x",
      "code/docs/reference/page.md:1: missing none.md",
    ]);
  });

  test("every tracked document is checked; ignored ones, build folders, test fixtures and the vendored tree are not", () => {
    write("notes/elsewhere.md", "[x](missing.md)\n");
    write("LICENSING.md", "[x](gone-licence.md)\n");
    write("vendor/lib/README.md", "[x](missing.md)\n");
    write("scripts/tests/fixtures/set/page.md", "[x](missing.md) `docs/gone.md`\n");
    write("ui/node_modules/pkg/README.md", "[x](missing.md)\n");
    write("crates/a/target/doc.md", "[x](missing.md)\n");
    write("ui/dist/x.md", "[x](missing.md)\n");
    write("docs/ignored/x.md", "[x](missing.md)\n");
    write(".gitignore", "/docs/private/\n/docs/ignored/\n");
    write("crates/a/README.md", "[x](missing.md)\n");
    write(".claude/skills/s/SKILL.md", "[x](gone.md)\n");
    write("docs/notes.txt", "[x](missing.md)\n");
    expect(errors()).toEqual([
      "code/.claude/skills/s/SKILL.md:1: missing gone.md",
      "code/LICENSING.md:1: missing gone-licence.md",
      "code/crates/a/README.md:1: missing missing.md",
      "code/notes/elsewhere.md:1: missing missing.md",
    ]);
  });

  test("a docs path cited in backticks must exist", () => {
    write("docs/reference/b.md", "# B\n");
    write(
      "docs/reference/a.md",
      "See `docs/reference/b.md`, `docs/gone.md` and `docs/private/notes.md`.\n" +
        "```sh\ncat docs/fenced-gone.md `docs/fenced-gone.md`\n```\n" +
        "Not a path: `cat docs/reference/b.md | wc`, `docs/`, `ui/x.md`.\n",
    );
    expect(errors()).toEqual(["code/docs/reference/a.md:1: cites missing docs/gone.md"]);
  });

  test("a docs path cited in a Rust comment must exist; strings are not comments", () => {
    write("docs/reference/b.md", "# B\n");
    write(
      "crates/a/src/lib.rs",
      "//! See docs/reference/b.md.\n" +
        "// and docs/gone.md, docs/private/x.md\n" +
        'let s = "docs/string-gone.md";\n' +
        "/// `docs/also-gone.md`\n" +
        "fn f() {} // trailing docs/trailing-gone.md\n",
    );
    write("crates/a/src/untracked.rs", "// docs/ignored-gone.md\n");
    write(".gitignore", "/docs/private/\n/crates/a/src/untracked.rs\n");
    expect(errors()).toEqual([
      "code/crates/a/src/lib.rs:2: cites missing docs/gone.md",
      "code/crates/a/src/lib.rs:4: cites missing docs/also-gone.md",
      "code/crates/a/src/lib.rs:5: cites missing docs/trailing-gone.md",
    ]);
  });

  test("documents are read in Path order: a folder before a sibling with a longer name", () => {
    write("docs/a-b.md", "[x](gone-1.md)\n");
    write("docs/a/x.md", "[x](gone-2.md)\n");
    expect(errors()).toEqual([
      "code/docs/a/x.md:1: missing gone-2.md",
      "code/docs/a-b.md:1: missing gone-1.md",
    ]);
  });

  test("Windows line ends and a byte-order mark read as Python reads them", () => {
    write("docs/a.md", "﻿# Top\r\n\r\n[x](#top)\r\n[y](gone.md)\r\n");
    // The mark stays part of the first line, so that heading gives no anchor.
    expect(errors()).toEqual([
      "code/docs/a.md:3: missing anchor #top",
      "code/docs/a.md:4: missing gone.md",
    ]);
  });

  test("an unterminated angle-bracket link stops the check, as Python's index() did", () => {
    write("docs/a.md", "[x](<broken)\n");
    expect(() => run()).toThrow();
  });

  test("the report counts documents and links", () => {
    write("docs/a.md", "[b](b.md) [web](https://x.org) [c](b.md#top)\n");
    write("docs/b.md", "# Top\n");
    expect(run()).toEqual({
      documents: 5,
      private_documents: 0,
      private_records_checked: false,
      local_links_checked: 2,
      cited_paths_checked: 0,
      frozen_documents_skipped: 0,
      optional_product_links_skipped: 0,
      changelog_records: 0,
      errors: [],
    });
  });
});

describe("product checkout", () => {
  test("optional unless explicitly requested", () => {
    write("docs/overview.md", "[Product](../../docs/README.md)\n");
    expect(run()).toMatchObject({ errors: [], optional_product_links_skipped: 1 });
    expect(errors({ includeProduct: true })).toEqual([
      "--include-product requires the sibling product docs checkout",
      "code/docs/overview.md:1: missing ../../docs/README.md",
    ]);
    mkdirSync(join(temp, "docs"));
    writeFileSync(join(temp, "docs/README.md"), "# Product\n");
    expect(errors({ includeProduct: true })).toEqual([]);
  });

  test("product documents are checked, the archive only through its README", () => {
    mkdirSync(join(temp, "docs/archive/old"), { recursive: true });
    writeFileSync(join(temp, "docs/README.md"), "[x](gone.md)\n");
    writeFileSync(join(temp, "docs/archive/README.md"), "[x](gone.md)\n");
    writeFileSync(join(temp, "docs/archive/old/page.md"), "[x](gone.md)\n");
    const report = run({ includeProduct: true });
    expect(report.errors).toEqual([
      "docs/README.md:1: missing gone.md",
      "docs/archive/README.md:1: missing gone.md",
    ]);
    expect(report.documents).toBe(5);
  });

  test("the product checkout is private and may link the private records", () => {
    records();
    write("docs/private/issues/CG-1.md", "# CG-1: Ticket\n\n## Why\n");
    mkdirSync(join(temp, "docs/research"), { recursive: true });
    writeFileSync(
      join(temp, "docs/README.md"),
      "[Ticket](../code/docs/private/issues/CG-1.md#why)\n[Gone](../code/docs/private/issues/CG-2.md)\n",
    );
    writeFileSync(
      join(temp, "docs/research/note.md"),
      "[Plan](../../code/docs/private/plans/documentation-migration-2026-09-10.json)\n",
    );
    // The links are checked like any other: a missing record is reported.
    expect(errors({ includeProduct: true })).toEqual([
      "docs/README.md:2: missing ../code/docs/private/issues/CG-2.md",
    ]);
    // The public tree still may not link them.
    write("docs/reference/guide.md", "[Ticket](../private/issues/CG-1.md)\n");
    expect(errors({ includeProduct: true })).toEqual([
      "code/docs/reference/guide.md:1: public document links the private record ../private/issues/CG-1.md",
      "docs/README.md:2: missing ../code/docs/private/issues/CG-2.md",
    ]);
  });
});

describe("public changelog", () => {
  test("ordered, dated version sections are required", () => {
    write("CHANGELOG.md", "# Changelog\n\nNo release yet.\n");
    expect(errors()).toEqual(["CHANGELOG.md: no version section"]);
    write(
      "CHANGELOG.md",
      "# Changelog\n\n## v1.0.10 - 2026-01-03\n\n- Tenth.\n\n```\n## not a heading\n```\n\n## v1.0.9 - 2026-01-02\n\n- Ninth.\n",
    );
    expect(errors()).toEqual([]);
    unlinkSync(join(root, "CHANGELOG.md"));
    expect(errors()).toContain("CHANGELOG.md is missing");
  });
});

describe("private records", () => {
  test("a public document may not link a private record, present or not", () => {
    write(
      "docs/reference/guide.md",
      "[Ticket](../private/issues/CG-1.md)\n[Folder](../private/)\n[Decision](../private/decisions/decision_x.md#why)\n",
    );
    const expected = [
      "code/docs/reference/guide.md:1: public document links the private record ../private/issues/CG-1.md",
      "code/docs/reference/guide.md:2: public document links the private record ../private/",
      "code/docs/reference/guide.md:3: public document links the private record ../private/decisions/decision_x.md#why",
    ];
    expect(errors()).toEqual(expected);
    records();
    write("docs/private/issues/CG-1.md", "# CG-1: Ticket\n");
    write("docs/private/decisions/decision_x.md", "# Decision\n\n## Why\n");
    expect(errors()).toEqual(expected);
    // A look-alike sibling is ordinary public navigation.
    write("docs/reference/guide.md", "[Sibling](../private-notes.md)\n");
    write("docs/private-notes.md", "# Notes\n");
    expect(errors()).toEqual([]);
  });

  test("a private checkout Git does not ignore is still counted once, as private", () => {
    write(".gitignore", "");
    records();
    write("docs/private/issues/CG-1.md", "[x](gone.md)\n");
    const report = run();
    expect([report.documents, report.private_documents]).toEqual([3, 3]);
    expect(report.errors).toEqual(["code/docs/private/issues/CG-1.md:1: missing gone.md"]);
  });

  test("a symlink into the private records is refused too", () => {
    records();
    write("docs/private/issues/CG-1.md", "# Ticket\n");
    symlinkSync(join(root, "docs/private/issues"), join(root, "docs/linked"));
    write("docs/reference/guide.md", "[Ticket](../linked/CG-1.md)\n");
    expect(errors()).toEqual([
      "code/docs/reference/guide.md:1: public document links the private record ../linked/CG-1.md",
    ]);
  });

  test("private records are checked when the checkout is present", () => {
    records();
    write("docs/reference/guide.md", "# Guide\n\n## Existing\n");
    write(
      "docs/private/issues/CG-1.md",
      "# CG-1: Ticket\n\n[Batch](fixes-2026-09-08.md#evidence)\n" +
        "[Guide](../../reference/guide.md#existing) [Record](../changelog/2026-01-02-record.md)\n",
    );
    write("docs/private/issues/fixes-2026-09-08.md", "# Fixes\n\n## Evidence\n");
    // The records repository's own Git data is not documentation.
    write("docs/private/.git/description.md", "[Broken](missing.md)\n");
    const report = run();
    expect(report.errors).toEqual([]);
    expect([report.private_documents, report.private_records_checked]).toEqual([4, true]);

    write(
      "docs/private/issues/CG-1.md",
      "# CG-1: Ticket\n\n[Absent](fixes-2026-09-08.md#absent)\n" +
        "[Unknown](review-2026-11-11.md) [Old layout](../reference/guide.md)\n",
    );
    expect(errors()).toEqual([
      "code/docs/private/issues/CG-1.md:3: missing anchor fixes-2026-09-08.md#absent",
      "code/docs/private/issues/CG-1.md:4: missing review-2026-11-11.md",
      "code/docs/private/issues/CG-1.md:4: missing ../reference/guide.md",
    ]);
  });

  test("change records and their index are checked only with the private checkout", () => {
    expect(errors({ writeIndex: true })).toContain(
      "--write-changelog-index needs the private records checkout at docs/private/",
    );
    expect(existsSync(join(root, "docs/private"))).toBe(false);
    records();
    expect(run().changelog_records).toBe(1);
    const second = RECORD.replaceAll("2026-01-02", "2026-01-03");
    write("docs/private/changelog/2026-01-03-second.md", second);
    expect(errors()).toEqual(["changelog index is stale; run with --write-changelog-index"]);
    expect(errors({ writeIndex: true })).toEqual([]);
    for (const [[from, to], message] of [
      [["- Status: v1.0.0", "- Status: Shipped"], "2026-01-03-second.md: invalid Status"],
      [
        ["- Date: 2026-01-03", "- Date: 2026-01-04"],
        "2026-01-03-second.md: filename does not match Date",
      ],
      [["- Kind: Change\n", ""], "2026-01-03-second.md: missing title, Date, Status or Kind"],
      [["## What changed", "What changed"], "2026-01-03-second.md: missing record body"],
      [
        ["- Date: 2026-01-03", "- Date: 2026-02-30"],
        "2026-01-03-second.md: invalid date 2026-02-30",
      ],
      [["# Record\n", "Record\n"], "2026-01-03-second.md: missing title, Date, Status or Kind"],
    ] as [[string, string], string][]) {
      write("docs/private/changelog/2026-01-03-second.md", second.replace(from, to));
      expect(errors()).toContain(message);
    }
  });

  test("record fields: the last of a repeated field wins, undated records sort last", () => {
    records();
    write(
      "docs/private/changelog/undated-history.md",
      "# Old\n\n- Date: undated\n- Status: Historical\n- Kind: Note\n\n## Body\n",
    );
    write(
      "docs/private/changelog/2026-01-05-twice.md",
      "# Twice\n\n- Date: 2026-01-01\n- Date: 2026-01-05\n- Status: Unreleased\n- Kind: Change\n\n## Body\n",
    );
    write("docs/private/changelog/notes.txt", "not a record\n");
    for (const date of ["2025-01-01", "2025-06-01"]) {
      write(
        `docs/private/changelog/${date}-history.md`,
        `# History ${date}\n\n- Date: ${date}\n- Status: Historical\n- Kind: Note\n\n## Body\n`,
      );
    }
    expect(run({ writeIndex: true }).errors).toEqual([]);
    const index = readFileSync(join(root, "docs/private/changelog/README.md"), "utf8");
    expect(index).toContain("## Unreleased\n\n- 2026-01-05: [Twice](2026-01-05-twice.md)\n");
    expect(index).toContain(
      "## Historical records\n\n- 2025-06-01: [History 2025-06-01](2025-06-01-history.md)\n" +
        "- 2025-01-01: [History 2025-01-01](2025-01-01-history.md)\n- undated: [Old](undated-history.md)\n",
    );
    expect(index).toContain("## Releases\n\n- 2026-01-02: [Record](2026-01-02-record.md)\n");
  });

  test("the index text names the Bun command and ends without a final newline", () => {
    const text = renderIndex([]);
    expect(text).toContain(
      "bun scripts/check-docs.ts --write-changelog-index\nbun scripts/check-docs.ts\n",
    );
    expect(text.endsWith("## Historical records\n\n")).toBe(true);
  });

  test("a stale index written with Windows line ends still reads as current", () => {
    records();
    const index = join(root, "docs/private/changelog/README.md");
    writeFileSync(index, readFileSync(index, "utf8").replaceAll("\n", "\r\n"));
    expect(errors()).toEqual([]);
  });
});

describe("frozen originals", () => {
  test("an exact original is skipped only while its hash matches", () => {
    records();
    const path = freeze("docs/private/plans/archive/source.original.md", "[Old](missing.md)\n");
    let report = run();
    expect(report.errors).toEqual([]);
    expect(report.frozen_documents_skipped).toBe(1);
    writeFileSync(path, "[Edited](different.md)\n");
    report = run();
    expect(report.frozen_documents_skipped).toBe(0);
    expect(report.errors).toEqual([
      "docs/private/plans/archive/source.original.md: frozen original changed; preserve original bytes and amend a reading copy",
      "code/docs/private/plans/archive/source.original.md:1: missing different.md",
    ]);
  });

  test("an original filename or a missing policy does not exempt a document", () => {
    records();
    write("docs/private/plans/archive/unreviewed.original.md", "[Broken](missing.json)\n");
    const message =
      "code/docs/private/plans/archive/unreviewed.original.md:1: missing missing.json";
    expect(errors()).toEqual([message]);
    policy({});
    expect(errors()).toEqual([message]);
  });

  test("a missing or linked original fails", () => {
    records();
    const path = freeze("docs/private/plans/archive/source.original.md", "# Original\n");
    unlinkSync(path);
    expect(errors()).toEqual([
      "docs/private/plans/archive/source.original.md: missing or unsafe frozen original",
    ]);
    write("docs/private/real.md", "# Original\n");
    symlinkSync(join(root, "docs/private/real.md"), path);
    expect(errors()).toEqual([
      "docs/private/plans/archive/source.original.md: missing or unsafe frozen original",
    ]);
  });

  test("invalid paths, hashes, reasons and schemas fail", () => {
    records();
    write("docs/reference/source.md", "# Public page\n");
    write("docs/private/source.md", "# Record\n");
    const sha = "a".repeat(64);
    for (const [entries, message] of [
      [
        { "docs/private/../reference/source.md": { sha256: sha, reason: "traversal" } },
        "Invalid frozen documentation path",
      ],
      [
        { "docs/reference/source.md": { sha256: sha, reason: "public page" } },
        "Invalid frozen documentation path",
      ],
      [
        { "docs/private/sub\\source.md": { sha256: sha, reason: "backslash" } },
        "Invalid frozen documentation path",
      ],
      [
        { "docs/private//source.md": { sha256: sha, reason: "empty part" } },
        "Invalid frozen documentation path",
      ],
      [
        { "docs/private/source.txt": { sha256: sha, reason: "not Markdown" } },
        "Invalid frozen documentation path",
      ],
      [
        { "docs/private/source.md": { sha256: "invalid", reason: "bad hash" } },
        "docs/private/source.md: frozen exception needs a SHA-256 and reason",
      ],
      [
        { "docs/private/source.md": { sha256: "A".repeat(64), reason: "upper case" } },
        "docs/private/source.md: frozen exception needs a SHA-256 and reason",
      ],
      [
        { "docs/private/source.md": { sha256: sha, reason: "" } },
        "docs/private/source.md: frozen exception needs a SHA-256 and reason",
      ],
      [
        { "docs/private/source.md": { sha256: sha, reason: " 　\x1c" } },
        "docs/private/source.md: frozen exception needs a SHA-256 and reason",
      ],
      [
        { "docs/private/source.md": { sha256: sha, reason: 7 } },
        "docs/private/source.md: frozen exception needs a SHA-256 and reason",
      ],
      [
        { "docs/private/source.md": "not an object" },
        "docs/private/source.md: frozen exception needs a SHA-256 and reason",
      ],
      [
        { "docs/private/source.md": { sha256: sha, reason: "wrong hash" } },
        "docs/private/source.md: frozen original changed; preserve original bytes and amend a reading copy",
      ],
    ] as [unknown, string][]) {
      policy(entries);
      expect(errors()).toEqual([message]);
    }
  });

  test("a policy that cannot be read reports only the Python error name", () => {
    records();
    for (const [content, name] of [
      ['{"schema":"unknown"}', "ValueError"],
      ["not json", "JSONDecodeError"],
      ['["a list"]', "AttributeError"],
      ['"text"', "AttributeError"],
      ['{"schema":"cognigraph-docs-links-v1"}', "KeyError"],
      ['{"schema":"cognigraph-docs-links-v1","frozen_link_exceptions":[]}', "ValueError"],
    ] as [string, string][]) {
      write("docs/private/docs-links.json", content);
      expect(errors()).toEqual([`Documentation exception policy could not be checked: ${name}`]);
    }
    write("docs/private/docs-links.json", new Uint8Array([0x7b, 0xff, 0x7d]));
    expect(errors()).toEqual([
      "Documentation exception policy could not be checked: UnicodeDecodeError",
    ]);
  });

  test("an invalid entry does not undo the valid ones", () => {
    records();
    const good = write("docs/private/plans/x.md", "[Old](missing.md)\n");
    const sha = createHash("sha256").update(readFileSync(good)).digest("hex");
    write(
      "docs/private/docs-links.json",
      JSON.stringify({
        schema: "cognigraph-docs-links-v1",
        frozen_link_exceptions: {
          "docs/private/plans/x.md": { sha256: sha, reason: "kept" },
          "docs/private/../bad.md": { sha256: sha, reason: "bad" },
        },
      }),
    );
    const report = run();
    expect(report.errors).toEqual(["Invalid frozen documentation path"]);
    expect(report.frozen_documents_skipped).toBe(1);
  });
});

describe("active lines", () => {
  test("fences and backtick spans are left out; numbering is Python's splitlines", () => {
    expect([...activeLines("a `x` b\n```\nin\n```\nc\x0cd\n")]).toEqual([
      [1, "a  b"],
      [5, "c"],
      [6, "d"],
    ]);
  });
});

describe("command line", () => {
  function cli(args: string[]) {
    for (const name of [
      "check-docs.ts",
      "check-decision-index.ts",
      "lib/pyjson.ts",
      "lib/pystd.ts",
      "lib/changelog.ts",
    ]) {
      mkdirSync(dirname(join(root, "scripts", name)), { recursive: true });
      copyFileSync(join(SCRIPTS, name), join(root, "scripts", name));
    }
    return Bun.spawnSync(["bun", join(root, "scripts/check-docs.ts"), ...args], {
      stdout: "pipe",
      stderr: "pipe",
    });
  }

  test("prints Python's indented, ASCII-escaped report and exits 1 on errors", () => {
    write("docs/ü.md", "[x](gone.md)\n");
    const result = cli([]);
    expect(result.exitCode).toBe(1);
    expect(result.stdout.toString()).toBe(
      '{\n  "documents": 4,\n  "private_documents": 0,\n  "private_records_checked": false,\n' +
        '  "local_links_checked": 1,\n  "cited_paths_checked": 0,\n  "frozen_documents_skipped": 0,\n' +
        '  "optional_product_links_skipped": 0,\n  "changelog_records": 0,\n' +
        '  "errors": [\n    "code/docs/\\u00fc.md:1: missing gone.md"\n  ]\n}\n',
    );
  });

  test("writes the index with the flag and exits 0", () => {
    records();
    write(
      "docs/private/changelog/2026-01-03-second.md",
      RECORD.replaceAll("2026-01-02", "2026-01-03"),
    );
    expect(cli([]).exitCode).toBe(1);
    expect(cli(["--write-changelog-index"]).exitCode).toBe(0);
    expect(cli([]).exitCode).toBe(0);
  });

  test("arguments", () => {
    expect(parseArgs([])).toEqual({ includeProduct: false, writeIndex: false });
    expect(parseArgs(["--include-product", "--write-changelog-index"])).toEqual({
      includeProduct: true,
      writeIndex: true,
    });
    const refused = cli(["--include"]);
    expect(refused.exitCode).toBe(2);
    expect(refused.stderr.toString()).toBe(
      "usage: check-docs.ts [-h] [--include-product] [--write-changelog-index]\n" +
        "check-docs.ts: error: unrecognized arguments: --include\n",
    );
    const valued = cli(["--include-product=yes"]);
    expect(valued.exitCode).toBe(2);
    expect(valued.stderr.toString()).toContain(
      "check-docs.ts: error: argument --include-product: ignored explicit argument 'yes'\n",
    );
    const help = cli(["-h"]);
    expect(help.exitCode).toBe(0);
    expect(help.stdout.toString()).toStartWith(
      "usage: check-docs.ts [-h] [--include-product] [--write-changelog-index]\n",
    );
  });
});
