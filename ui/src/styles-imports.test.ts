import { expect, test } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

// The console is built with code splitting, and a split chunk does not load
// the CSS it imports. Every stylesheet is therefore imported once, from the
// entry (main.tsx), and from nowhere else.

const src = import.meta.dir;

function sourceFiles(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) return sourceFiles(path);
    return /\.(ts|tsx)$/.test(entry.name) && !/\.test\.tsx?$/.test(entry.name) ? [path] : [];
  });
}

const cssImport = /^import\s+"([^"]+\.css)";/gm;

test("main.tsx imports every stylesheet in src/styles", () => {
  const main = readFileSync(join(src, "main.tsx"), "utf8");
  const imported = [...main.matchAll(cssImport)].map(([, path]) => path);
  const styles = readdirSync(join(src, "styles"))
    .filter((name) => name.endsWith(".css"))
    .map((name) => `./styles/${name}`);
  expect(styles.length).toBeGreaterThan(0);
  for (const style of styles) expect(imported, style).toContain(style);
});

test("no module other than main.tsx imports CSS", () => {
  const importers = sourceFiles(src)
    .filter((file) => !file.endsWith("main.tsx"))
    .filter((file) => /^import\s+(\S+\s+from\s+)?"[^"]+\.css";/m.test(readFileSync(file, "utf8")));
  expect(importers).toEqual([]);
});
