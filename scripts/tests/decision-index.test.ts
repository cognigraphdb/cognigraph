// The decision inventory in the private records checkout: every decision file
// indexed once under a known section with a known status, and the index's
// local links and Markdown anchors resolving. Anchor slugs come from CPython.
import { afterEach, describe, expect, test } from "bun:test";
import {
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { anchors, check, SECTIONS } from "../check-decision-index";

const SCRIPTS = join(import.meta.dir, "..");
const FIXTURES = join(import.meta.dir, "fixtures/decision-index");

let temp: string | undefined;
afterEach(() => {
  if (temp) rmSync(temp, { recursive: true, force: true });
  temp = undefined;
});

function tree() {
  temp = realpathSync(mkdtempSync(join(tmpdir(), "decision-index-")));
  const root = join(temp, "code");
  const write = (name: string, content: string) => {
    const path = join(root, name);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, content);
    return path;
  };
  return { root, write, temp };
}

const DIR = "docs/private/decisions";
const ORDER = [...SECTIONS];
/** A complete index: one decision per section, all Active except the last. */
function inventory(
  write: (name: string, content: string) => string,
  extra = "",
  rows: (section: string, i: number) => string = (_s, i) =>
    `| [decision_${i}.md](decision_${i}.md) | ${i === 5 ? "Historical" : "Active"} | Area | Summary |`,
) {
  const body = ORDER.map((section, i) => `## ${section}\n\n${rows(section, i)}\n`).join("\n");
  for (let i = 0; i < ORDER.length; i++)
    write(`${DIR}/decision_${i}.md`, `# Decision ${i}\n\n## Why\n`);
  return write(
    `${DIR}/README.md`,
    `# Decisions\n\n| Decision | Status | Area | Summary |\n|---|---|---|---|\n\n${body}${extra}`,
  );
}

/** Runs a copy of the script placed in the tree, which it checks as its own checkout. */
function cli(root: string, args: string[] = []) {
  for (const name of ["check-decision-index.ts", "lib/pyjson.ts", "lib/pystd.ts"]) {
    mkdirSync(dirname(join(root, "scripts", name)), { recursive: true });
    copyFileSync(join(SCRIPTS, name), join(root, "scripts", name));
  }
  return Bun.spawnSync(["bun", join(root, "scripts/check-decision-index.ts"), ...args], {
    stdout: "pipe",
    stderr: "pipe",
  });
}

describe("anchors", () => {
  test("GitHub slugs for ATX headings outside fences, duplicates numbered", async () => {
    const expected = await Bun.file(join(FIXTURES, "anchors.json")).json();
    expect([...anchors(join(FIXTURES, "anchors.md"))].sort()).toEqual([...expected].sort());
  });

  test("an empty file has none; a heading of only punctuation has the empty slug", () => {
    const { write } = tree();
    expect(anchors(write("empty.md", ""))).toEqual(new Set());
    expect(anchors(write("punct.md", "# !!!\n# ???\n"))).toEqual(new Set(["", "-1"]));
  });
});

describe("check", () => {
  test("without the private checkout the check is skipped", () => {
    const { root } = tree();
    expect(check(root)).toEqual({
      skipped: "the private records repository is not checked out at docs/private/",
      errors: [],
    });
  });

  test("a complete inventory passes and is counted in Python's key order", () => {
    const { root, write } = tree();
    inventory(write);
    const report = check(root);
    expect(report.errors).toEqual([]);
    expect(Object.keys(report)).toEqual([
      "decisions",
      "inventory_rows",
      "categories",
      "statuses",
      "local_links_checked",
      "markdown_anchors_checked",
      "external_links_not_checked",
      "optional_product_links_not_checked",
      "errors",
    ]);
    expect(report).toMatchObject({ decisions: 6, inventory_rows: 6, local_links_checked: 6 });
    expect([...(report as { categories: Map<string, number> }).categories]).toEqual(
      ORDER.map((s) => [s, 1]),
    );
    expect([...(report as { statuses: Map<string, number> }).statuses]).toEqual([
      ["Active", 5],
      ["Historical", 1],
    ]);
  });

  test("row errors: link, decision name, cell count, empty cell, status, section", () => {
    const { root, write } = tree();
    inventory(
      write,
      [
        "",
        "| [not a link] | Active | A | B |",
        "| [x](notes.md) | Active | A | B |",
        "| [x](decision_a-b.md) | Active | A | B |",
        "| [x](decision_0.md) trailing | Active | A | B |",
        "| [d](decision_0.md) | Active | A |",
        "| [d](decision_1.md) | Active |  | B |",
        "| [d](decision_2.md) | Shipped | A | B |",
        "| [d](decision_3.md) | it's | A | B |",
        "## Not a section",
        "| [d](decision_4.md) | Active | A | B |",
        "",
      ].join("\n"),
    );
    const errors = check(root).errors;
    const base = 30;
    expect(errors.slice(0, 8)).toEqual([
      `line ${base}: invalid decision row`,
      `line ${base + 1}: invalid decision row`,
      `line ${base + 2}: invalid decision row`,
      `line ${base + 3}: invalid decision row`,
      `line ${base + 4}: expected four nonempty decision cells`,
      `line ${base + 5}: expected four nonempty decision cells`,
      `line ${base + 6}: unknown status 'Shipped'`,
      `line ${base + 7}: unknown status "it's"`,
    ]);
    expect(errors).toContain(`line ${base + 9}: decision outside an inventory section`);
  });

  test("inventory errors: unindexed, missing, duplicate, empty section, in that order", () => {
    const { root, write } = tree();
    inventory(write, "", (_section, i) =>
      i === 5
        ? ""
        : i === 4
          ? "| [d](decision_4.md) | Active | A | B |\n| [d](decision_4.md) | Active | A | B |\n| [g](decision_ghost.md) | Active | A | B |"
          : `| [d](decision_${i}.md) | Active | A | B |`,
    );
    write(`${DIR}/decision_extra.md`, "# Extra\n");
    const report = check(root);
    // Decision files on disk are counted, not indexed names.
    expect(report).toMatchObject({ decisions: 7, inventory_rows: 7 });
    const errors = report.errors.filter((e) => !e.startsWith("missing local link"));
    expect(errors).toEqual([
      "unindexed decision: decision_5.md",
      "unindexed decision: decision_extra.md",
      "missing decision file: decision_ghost.md",
      "duplicate decision: decision_4.md (2 rows)",
      `empty inventory section: ${ORDER[5]}`,
    ]);
  });

  test("a folder named like a decision is in the inventory", () => {
    const { root, write } = tree();
    inventory(write);
    mkdirSync(join(root, DIR, "decision_folder.md"));
    expect(check(root).errors).toEqual(["unindexed decision: decision_folder.md"]);
  });

  test("links: external, optional product, local, anchors, encoded, angle brackets", () => {
    const { root, write, temp } = tree();
    write("docs/reference/guide.md", "# Guide\n\n## Ünïcode heading\n");
    inventory(
      write,
      [
        "",
        "[web](https://example.org/x) [mail](mailto:a@b) [proto](//host/p)",
        "[product](../../../../docs/roadmap.md#none) [product dir](../../../../docs)",
        "[guide](../../reference/guide.md#%C3%BCn%C3%AFcode-heading)",
        "[angle](<../../reference/guide.md>) [self](#decisions) [self missing](#nope)",
        "[gone](../../reference/missing.md) [gone anchor](../../reference/guide.md#absent)",
        "[json](../../reference/data.json#anything) [folder](../../reference/#x)",
        "[multi",
        "line](decision_0.md#why)",
        "",
      ].join("\n"),
    );
    write("docs/reference/data.json", "{}");
    mkdirSync(join(temp, "docs"));
    const report = check(root);
    expect(report.errors).toEqual([
      "missing Markdown anchor: #nope",
      "missing local link: ../../reference/missing.md",
      "missing Markdown anchor: ../../reference/guide.md#absent",
    ]);
    expect(report).toMatchObject({
      external_links_not_checked: 3,
      optional_product_links_not_checked: 2,
      local_links_checked: 6 + 9,
      markdown_anchors_checked: 5,
    });
  });

  test("an absolute link path is taken as written, as pathlib joins it", () => {
    const { root, write } = tree();
    const outside = write("elsewhere/page.md", "# Page\n");
    inventory(write, `\n[abs](${outside}#page) [abs missing](${outside}#none)\n`);
    expect(check(root).errors).toEqual([`missing Markdown anchor: ${outside}#none`]);
  });

  test("a link through a symlink into the product folder counts as a product link", () => {
    const { root, write, temp } = tree();
    mkdirSync(join(temp, "docs"));
    writeFileSync(join(temp, "docs/plan.md"), "# Plan\n");
    mkdirSync(join(root, DIR), { recursive: true });
    symlinkSync(join(temp, "docs"), join(root, DIR, "product"));
    inventory(write, "\n[plan](product/plan.md#absent)\n");
    expect(check(root)).toMatchObject({ errors: [], optional_product_links_not_checked: 1 });
  });

  test("the command line prints Python's indented, ASCII-escaped report and exits 1 on errors", () => {
    const { root, write } = tree();
    inventory(write, "\n| [d](decision_0.md) | Fertig ü | A | B |\n");
    const run = cli(root, ["--ignored-argument"]);
    const out = run.stdout.toString();
    expect(run.exitCode).toBe(1);
    expect(out).toContain('    "Fertig \\u00fc": 1\n');
    expect(out).toContain("\"line 30: unknown status 'Fertig \\u00fc'\"");
    expect(
      out.startsWith('{\n  "decisions": 6,\n  "inventory_rows": 7,\n  "categories": {\n'),
    ).toBe(true);
    expect(out.endsWith("  ]\n}\n")).toBe(true);
  });

  test("the command line exits 0 with no errors, and reports a skip", () => {
    const { root } = tree();
    const run = cli(root);
    expect(run.exitCode).toBe(0);
    expect(run.stdout.toString()).toBe(
      '{\n  "skipped": "the private records repository is not checked out at docs/private/",\n  "errors": []\n}\n',
    );
  });
});
