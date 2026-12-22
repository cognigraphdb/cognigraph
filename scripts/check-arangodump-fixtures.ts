// Validate the ArangoDB dump fixtures without Docker.
//
// Checks that every fixture file is listed in the manifest with its exact size
// and SHA-256 and nothing else is present, that the committed expected results
// equal the independent dataset oracle, and that the reference reader reaches
// each fixture's recorded outcome, errors and data.
import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative, resolve, sep } from "node:path";
import { DATASETS, expected } from "./arangodump_dataset";
import { read } from "./arangodump_reader";
import { byCodePoint, dumps, type Json, parseTyped } from "./lib/pyjson";

const ROOT = resolve(import.meta.dir, "..");
export const FIXTURES = join(ROOT, "fixtures/arangodump");
const TOP_LEVEL = new Set(["manifest.json", "README.md", "expected"]);

type Entry = {
  dataset: string | null;
  expected: {
    outcome: string;
    errors?: Record<string, Json>[];
    empty?: boolean;
    ignored?: string[];
    warnings?: string[];
  };
  files: { path: string; bytes: number; sha256: string }[];
};
type Manifest = { fixtures: Record<string, Entry>; sources: Record<string, { digest: string }> };
type Report = Awaited<ReturnType<typeof read>>;

/** Order-free JSON equality; an integer and an integral float stay distinct. */
const text = (value: Json) => dumps(value, { sortKeys: true, compact: true });
const canonical = (items: Json[]) =>
  items.map((item) => dumps(item, { sortKeys: true })).sort(byCodePoint);
const sameList = (a: string[], b: string[]) =>
  a.length === b.length && a.every((item, i) => item === b[i]);
const posix = (path: string) => path.split(sep).join("/");

/** Every regular file below `directory`, as paths relative to it. */
function walk(directory: string): string[] {
  if (!existsSync(directory) || !statSync(directory).isDirectory()) return [];
  return readdirSync(directory, { recursive: true, encoding: "utf8" })
    .filter((path) => statSync(join(directory, path)).isFile())
    .map(posix);
}

function checkFiles(root: string, manifest: Manifest): string[] {
  const problems: string[] = [];
  const listed = new Set<string>();
  for (const [key, entry] of Object.entries(manifest.fixtures)) {
    const directory = join(root, key);
    const actual = new Set(walk(directory));
    const recorded = new Map(entry.files.map((item) => [item.path, item]));
    const extra = [...actual].filter((p) => !recorded.has(p)).sort(byCodePoint);
    const missing = [...recorded.keys()].filter((p) => !actual.has(p)).sort(byCodePoint);
    if (extra.length || missing.length) {
      problems.push(
        `${key}: files differ from manifest (extra ${JSON.stringify(extra)}, missing ${JSON.stringify(missing)})`,
      );
    }
    for (const path of actual) {
      const item = recorded.get(path);
      if (!item) continue;
      const data = readFileSync(join(directory, path));
      if (
        data.length !== item.bytes ||
        createHash("sha256").update(data).digest("hex") !== item.sha256
      ) {
        problems.push(`${key}/${path}: bytes or SHA-256 differ from manifest`);
      }
    }
    for (const path of recorded.keys()) listed.add(posix(relative(root, join(directory, path))));
  }
  for (const path of walk(root)) {
    if (!TOP_LEVEL.has(path.split("/")[0] as string) && !listed.has(path)) {
      problems.push(`${path}: not listed in the manifest`);
    }
  }
  return problems;
}

function checkExpected(root: string): string[] {
  const problems: string[] = [];
  for (const [name, definition] of Object.entries(DATASETS)) {
    const path = join(root, "expected", `${name}.json`);
    let same: boolean;
    try {
      same =
        text(parseTyped(readFileSync(path, "utf8"))) ===
        text(parseTyped(dumps(expected(definition))));
    } catch {
      same = false;
    }
    if (!same)
      problems.push(`${posix(relative(root, path))}: differs from arangodump_dataset.expected()`);
  }
  return problems;
}

function checkOutcome(key: string, entry: Entry, report: Report): string[] {
  const wanted = entry.expected;
  if (report.status !== wanted.outcome) {
    return [
      `${key}: expected ${wanted.outcome}, reader says ${report.status} ${JSON.stringify(report.errors)}`,
    ];
  }
  const problems: string[] = [];
  if (wanted.outcome === "rejected") {
    const errors = wanted.errors ?? [];
    const actual = canonical(
      report.errors.flatMap((e) =>
        errors
          .filter((w) => e.code === w.code)
          .map((w) => Object.fromEntries(Object.keys(w).map((k) => [k, e[k] ?? null]))),
      ),
    );
    if (
      !sameList(canonical(errors), [...new Set(actual)]) ||
      report.errors.length !== errors.length
    ) {
      problems.push(
        `${key}: errors ${JSON.stringify(report.errors)} != expected ${JSON.stringify(errors)}`,
      );
    }
    return problems;
  }
  const oracle = expected(DATASETS[entry.dataset as string] as (typeof DATASETS)[string]);
  const collections = Object.fromEntries(
    Object.entries(oracle.collections).map(([name, c]) => [
      name,
      { type: c.type, documents: wanted.empty ? {} : c.documents },
    ]),
  );
  if (text(report.collections) !== text(collections)) {
    problems.push(`${key}: collections or documents differ from the dataset oracle`);
  }
  if (!sameList(canonical(report.constraints), canonical(oracle.constraints))) {
    problems.push(`${key}: carried constraints ${JSON.stringify(report.constraints)}`);
  }
  if (!sameList(canonical(report.not_carried), canonical(oracle.not_carried))) {
    problems.push(`${key}: not-carried dispositions ${JSON.stringify(report.not_carried)}`);
  }
  if (
    !sameList(report.ignored, wanted.ignored ?? []) ||
    !sameList(report.warnings, wanted.warnings ?? [])
  ) {
    problems.push(
      `${key}: ignored ${JSON.stringify(report.ignored)} / warnings ${JSON.stringify(report.warnings)}`,
    );
  }
  const system = key.endsWith("shop-system");
  const excluded = report.excluded as { collection: string }[];
  if (excluded.length > 0 !== system || !excluded.every((e) => e.collection.startsWith("_"))) {
    problems.push(`${key}: excluded ${JSON.stringify(report.excluded)}`);
  }
  return problems;
}

/** Fixture files git would not commit pass locally and vanish in CI. */
function ignoredByGit(root: string, manifest: Manifest): string[] {
  const paths = Object.entries(manifest.fixtures).flatMap(([key, entry]) =>
    entry.files.map((item) => posix(join(root, key, item.path))),
  );
  let result: ReturnType<typeof Bun.spawnSync>;
  try {
    result = Bun.spawnSync(["git", "check-ignore", "--stdin"], {
      cwd: root,
      stdin: Buffer.from(paths.join("\n")),
      stdout: "pipe",
      stderr: "pipe",
    });
  } catch {
    return [];
  }
  // 128: not a git checkout (a copied fixture tree).
  if (result.exitCode !== 0 && result.exitCode !== 1) return [];
  return (result.stdout?.toString() ?? "")
    .split(/\s+/)
    .filter(Boolean)
    .map(
      (path) =>
        `${posix(relative(root, path))}: ignored by .gitignore, so it would never be committed`,
    );
}

export async function check(rootArg: string = FIXTURES) {
  const root = resolve(rootArg);
  const manifest: Manifest = JSON.parse(readFileSync(join(root, "manifest.json"), "utf8"));
  const problems = [
    ...checkFiles(root, manifest),
    ...checkExpected(root),
    ...ignoredByGit(root, manifest),
  ];
  const outcomes: Record<string, number> = { accepted: 0, rejected: 0 };
  for (const [key, entry] of Object.entries(manifest.fixtures)) {
    const report = await read(join(root, key));
    problems.push(...checkOutcome(key, entry, report));
    outcomes[report.status] = (outcomes[report.status] ?? 0) + 1;
  }
  return {
    fixtures: Object.keys(manifest.fixtures).length,
    accepted: outcomes.accepted as number,
    rejected: outcomes.rejected as number,
    sources: Object.fromEntries(Object.entries(manifest.sources).map(([v, s]) => [v, s.digest])),
    errors: problems,
  };
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  const at = args.indexOf("--root");
  if (args.some((a) => a !== "--root" && a !== args[at + 1]) || (at >= 0 && !args[at + 1])) {
    console.error("usage: bun check-arangodump-fixtures.ts [--root DIR]");
    process.exit(2);
  }
  const summary = await check(at >= 0 ? (args[at + 1] as string) : FIXTURES);
  console.log(JSON.stringify(summary, null, 2));
  process.exit(summary.errors.length ? 1 : 0);
}
