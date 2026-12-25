import { expect, test } from "bun:test";
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";

const ROOT = join(import.meta.dir, "../..");
/** Phrases that cite an earlier implementation instead of describing this one. */
const CITATIONS =
  /research repo(?:sitory)?\b|research implementation|\bported from|\ba port of the/i;
/** A party name taken from a public contract corpus; tests use synthetic names. */
const CORPUS_PARTY = /ConvergTV/;

test("sources and public documents describe the design on their own terms", () => {
  const listed = Bun.spawnSync(["git", "ls-files", "crates", "docs", "fixtures", "README.md"], {
    cwd: ROOT,
  });
  const files = listed.stdout
    .toString()
    .split("\n")
    .filter((file) => /\.(rs|md|json|jsonl|toml)$/.test(file) && !file.startsWith("docs/private/"))
    // Git lists a file that was deleted and not staged yet.
    .filter((file) => existsSync(join(ROOT, file)));
  expect(files.length).toBeGreaterThan(100);
  const found: string[] = [];
  for (const file of files) {
    const text = readFileSync(join(ROOT, file), "utf8");
    text.split("\n").forEach((line, index) => {
      if (CITATIONS.test(line) || CORPUS_PARTY.test(line)) found.push(`${file}:${index + 1}`);
    });
  }
  expect(found).toEqual([]);
});
