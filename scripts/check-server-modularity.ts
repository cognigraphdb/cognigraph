// Check the six server module families against the documented 450-line cap.
// Usage: bun scripts/check-server-modularity.ts [--root DIR]
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative, resolve } from "node:path";

export const FAMILIES = [
  "promotions",
  "jobs",
  "materialized_repairs",
  "artifact_consumption",
  "governance",
  "routes/construct",
];
export const SOFT_CAP = 450;

type Exception = { max_lines?: number; reason?: string };

/** Lines as Python's `splitlines` counts them: a final line break adds none. */
export function lineCount(text: string): number {
  if (text === "") return 0;
  const lines = text.split(/\r\n|\n|\r/);
  if (lines.at(-1) === "") lines.pop();
  return lines.length;
}

/** Every `.rs` file under `directory`, sorted by path segment. */
function rustFiles(directory: string): string[] {
  if (!existsSync(directory)) return [];
  const found: string[] = [];
  const walk = (folder: string) => {
    for (const name of readdirSync(folder)) {
      const path = join(folder, name);
      if (statSync(path).isDirectory()) walk(path);
      else if (name.endsWith(".rs")) found.push(path);
    }
  };
  walk(directory);
  return found.sort((a, b) => {
    const left = a.split("/");
    const right = b.split("/");
    for (let i = 0; i < Math.min(left.length, right.length); i++) {
      const [l, r] = [left[i] as string, right[i] as string];
      if (l !== r) return l < r ? -1 : 1;
    }
    return left.length - right.length;
  });
}

const isFile = (path: string) => existsSync(path) && statSync(path).isFile();

export function check(root: string) {
  const source = join(root, "crates/cognigraph-server/src");
  const exceptions: Record<string, Exception> = JSON.parse(
    readFileSync(join(root, "scripts/policies/server-modularity-exceptions.json"), "utf8"),
  );
  const errors: string[] = [];
  const inventory: Record<string, number> = {};
  for (const family of FAMILIES) {
    const directory = join(source, family);
    if (existsSync(join(source, `${family}.rs`)))
      errors.push(`unsplit legacy module: ${family}.rs`);
    if (!isFile(join(directory, "mod.rs")) || !isFile(join(directory, "tests/mod.rs"))) {
      errors.push(`missing module/test entry point: ${family}`);
    }
    for (const path of rustFiles(directory)) {
      const name = relative(root, path).split("\\").join("/");
      const lines = lineCount(readFileSync(path, "utf8"));
      inventory[name] = lines;
      const exception = exceptions[name];
      if (lines > SOFT_CAP) {
        if (!exception) {
          errors.push(`${name}: ${lines} lines exceeds ${SOFT_CAP}; split at a coherent seam`);
        } else if (!exception.reason || lines > (exception.max_lines ?? 0)) {
          errors.push(`${name}: exceeds or lacks its documented exception`);
        }
      } else if (exception) {
        errors.push(`${name}: remove the no-longer-needed exception`);
      }
    }
  }
  for (const path of Object.keys(exceptions)) {
    if (!(path in inventory)) {
      errors.push(`exception does not identify an in-scope source file: ${path}`);
    }
  }
  const counts = Object.values(inventory);
  return {
    families: FAMILIES.length,
    files: counts.length,
    files_within_soft_cap: counts.filter((n) => n <= SOFT_CAP).length,
    exceptions: Object.keys(exceptions).length,
    largest_file_lines: counts.length ? Math.max(...counts) : 0,
    inventory,
    errors,
  };
}

if (import.meta.main) {
  const at = Bun.argv.indexOf("--root");
  const root =
    at > 0 && Bun.argv[at + 1]
      ? resolve(Bun.argv[at + 1] as string)
      : resolve(import.meta.dir, "..");
  const result = check(root);
  console.log(JSON.stringify(result, null, 2));
  process.exit(result.errors.length ? 1 : 0);
}
