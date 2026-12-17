// The public CHANGELOG.md format: one dated section per version, newest first.
import { afterEach, describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { check, hasVersion, sections, versions } from "../lib/changelog";

// Every checkout a test makes is removed after it, even when one test makes several.
const roots: string[] = [];
afterEach(() => {
  for (const root of roots.splice(0)) rmSync(root, { recursive: true, force: true });
});
const checkout = (text?: string) => {
  const root = mkdtempSync(join(tmpdir(), "changelog-"));
  roots.push(root);
  if (text !== undefined) writeFileSync(join(root, "CHANGELOG.md"), text);
  return root;
};

const GOOD =
  "# Changelog\n\n## v1.0.1 - 2026-01-03\n\n- Second.\n\n## v1.0.0 - 2026-01-02\n\n- First.\n";

describe("check", () => {
  test("a well-formed file has no errors", () => {
    expect(check(checkout(GOOD))).toEqual([]);
  });

  test.each([
    ["# Changelog\n\nNo release yet.\n", "CHANGELOG.md: no version section"],
    [
      "# Releases\n\n## v1.0.0 - 2026-01-02\n\n- First.\n",
      'CHANGELOG.md: first line must be "# Changelog"',
    ],
    [
      "# Changelog\n\n## 1.0.0 - 2026-01-02\n\n- First.\n\n## v0.9.0 - 2026-01-01\n\n- Earlier.\n",
      'CHANGELOG.md:3: section heading must be "## vX.Y.Z - YYYY-MM-DD"',
    ],
    [
      "# Changelog\n\n## v1.0.0 — 2026-01-02\n\n- First.\n\n## v0.9.0 - 2026-01-01\n\n- Earlier.\n",
      'CHANGELOG.md:3: section heading must be "## vX.Y.Z - YYYY-MM-DD"',
    ],
    [
      "# Changelog\n\n## v1.0 - 2026-01-02\n\n- First.\n\n## v0.9.0 - 2026-01-01\n\n- Earlier.\n",
      'CHANGELOG.md:3: section heading must be "## vX.Y.Z - YYYY-MM-DD"',
    ],
    [
      "# Changelog\n\n## v01.0.0 - 2026-01-02\n\n- First.\n\n## v0.9.0 - 2026-01-01\n\n- Earlier.\n",
      'CHANGELOG.md:3: section heading must be "## vX.Y.Z - YYYY-MM-DD"',
    ],
    [
      "# Changelog\n\n## v1.0.0 - 2026-01-02\n\n- First.\n\n## v1.0.1 - 2026-01-03\n\n- Second.\n",
      "CHANGELOG.md: v1.0.1 is out of order; newest version first, each once",
    ],
    [
      "# Changelog\n\n## v1.0.0 - 2026-01-02\n\n- First.\n\n## v1.0.0 - 2026-01-02\n\n- Again.\n",
      "CHANGELOG.md: v1.0.0 is out of order; newest version first, each once",
    ],
    [
      "# Changelog\n\n## v1.0.9 - 2026-01-02\n\n- Ninth.\n\n## v1.0.10 - 2026-01-03\n\n- Tenth.\n",
      "CHANGELOG.md: v1.0.10 is out of order; newest version first, each once",
    ],
    [
      "# Changelog\n\n## v1.0.0 - 2026-02-30\n\n- First.\n",
      "CHANGELOG.md: v1.0.0 has an invalid date 2026-02-30",
    ],
    [
      // Python's \d is any decimal digit; date.fromisoformat takes ASCII digits only.
      "# Changelog\n\n## v1.0.0 - ٢٠٢٦-01-02\n\n- First.\n",
      "CHANGELOG.md: v1.0.0 has an invalid date ٢٠٢٦-01-02",
    ],
    [
      "# Changelog\n\n## v1.0.0 - 2026-01-02\n\nProse only.\n",
      "CHANGELOG.md: v1.0.0 has no entry line",
    ],
    [
      "# Changelog\n\n## v1.0.1 - 2026-01-03\n\n## v1.0.0 - 2026-01-02\n\n- First.\n",
      "CHANGELOG.md: v1.0.1 has no entry line",
    ],
  ])("%j", (text, message) => {
    expect(check(checkout(text))).toEqual([message]);
  });

  test("a heading inside a code fence is body text", () => {
    const text =
      "# Changelog\n\n## v1.0.10 - 2026-01-03\n\n- Tenth.\n\n```\n## not a heading\n```\n\n## v1.0.9 - 2026-01-02\n\n- Ninth.\n";
    expect(check(checkout(text))).toEqual([]);
  });

  test("an entry line inside a fence still counts, as Python counted it", () => {
    const text = "# Changelog\n\n## v1.0.0 - 2026-01-02\n\n```\n- fenced\n```\n";
    expect(check(checkout(text))).toEqual([]);
  });

  test("versions past 2^53 compare exactly", () => {
    const text =
      "# Changelog\n\n## v1.0.9007199254740993 - 2026-01-03\n\n- B.\n\n## v1.0.9007199254740992 - 2026-01-02\n\n- A.\n";
    expect(check(checkout(text))).toEqual([]);
    const swapped =
      "# Changelog\n\n## v1.0.9007199254740992 - 2026-01-03\n\n- B.\n\n## v1.0.9007199254740993 - 2026-01-02\n\n- A.\n";
    expect(check(checkout(swapped))).toEqual([
      "CHANGELOG.md: v1.0.9007199254740993 is out of order; newest version first, each once",
    ]);
  });

  test("errors come in Python's order: headings, first line, sections, then per version", () => {
    const text = "# Notes\n## bad\n## v1.0.0 - 2026-02-30\nprose\n## v2.0.0 - 2026-01-01\n";
    expect(check(checkout(text))).toEqual([
      'CHANGELOG.md:2: section heading must be "## vX.Y.Z - YYYY-MM-DD"',
      'CHANGELOG.md: first line must be "# Changelog"',
      "CHANGELOG.md: v1.0.0 has an invalid date 2026-02-30",
      "CHANGELOG.md: v1.0.0 has no entry line",
      "CHANGELOG.md: v2.0.0 is out of order; newest version first, each once",
      "CHANGELOG.md: v2.0.0 has no entry line",
    ]);
  });

  test("Windows and old Mac line ends read as universal newlines", () => {
    expect(check(checkout(GOOD.replaceAll("\n", "\r\n")))).toEqual([]);
    expect(check(checkout(GOOD.replaceAll("\n", "\r")))).toEqual([]);
  });

  test("a missing file is one error", () => {
    expect(check(checkout())).toEqual(["CHANGELOG.md is missing"]);
  });
});

describe("sections", () => {
  test("version, date and body lines in file order, splitting lines as Python does", () => {
    const [found, errors] = sections("# Changelog\n## v1.0.0 - 2026-01-02\n- a - b\n");
    expect(errors).toEqual([]);
    expect(found).toEqual([["1.0.0", "2026-01-02", ["- a", "- b"]]]);
  });

  test("an ISO week date matches the heading only with ASCII-shaped digits", () => {
    const [found, errors] = sections("## v1.0.0 - 2026-W01-1\n");
    expect(found).toEqual([]);
    expect(errors).toHaveLength(1);
  });
});

describe("versions and hasVersion", () => {
  test("well-formed headings outside fences", () => {
    expect(versions("## v2.0.0 - 2026-01-02\n```\n## v9.0.0 - 2026-01-01\n```\n## bad\n")).toEqual([
      "2.0.0",
    ]);
    const dir = checkout(GOOD);
    expect(hasVersion(dir, "1.0.0")).toBe(true);
    expect(hasVersion(dir, "1.0.2")).toBe(false);
    expect(hasVersion(checkout(), "1.0.0")).toBe(false);
  });
});
