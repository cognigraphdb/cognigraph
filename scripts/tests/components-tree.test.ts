import { describe, expect, test } from "bun:test";
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";

const ROOT = join(import.meta.dir, "../..");
const GUIDE = "docs/architecture/components.md";

/** The workspace tree in the guide as repository paths; a trailing "/" marks a directory. */
function treePaths(text: string): string[] {
  const block = text.split("## Workspace Structure")[1]?.split("```")[1];
  if (!block) throw new Error(`${GUIDE}: no workspace tree`);
  const stack: string[] = [];
  const paths: string[] = [];
  for (const line of block.split("\n")) {
    const at = line.search(/[├└]── /);
    if (at < 0) continue;
    const depth = at / 4;
    const label = line.slice(at + 4);
    const name =
      label
        .slice(0, label.includes("#") ? label.indexOf("#") : undefined)
        .trim()
        .split(/\s/)[0] ?? "";
    stack.length = depth;
    stack.push(name.replace(/\/$/, ""));
    paths.push(stack.join("/") + (name.endsWith("/") ? "/" : ""));
  }
  return paths;
}

/** Non-test Rust modules and module directories directly in `dir`. */
function modules(dir: string): string[] {
  return readdirSync(join(ROOT, dir), { withFileTypes: true })
    .filter(
      (entry) =>
        !entry.name.endsWith("_tests.rs") &&
        !entry.name.endsWith("_tests") &&
        entry.name !== "tests",
    )
    .filter((entry) => entry.isDirectory() || entry.name.endsWith(".rs"))
    .filter((entry) => !(entry.isDirectory() && existsSync(join(ROOT, dir, `${entry.name}.rs`))))
    .map((entry) => (entry.isDirectory() ? `${entry.name}/` : entry.name))
    .sort();
}

describe("components guide workspace tree", () => {
  const paths = treePaths(readFileSync(join(ROOT, GUIDE), "utf8"));

  test("every entry exists with the kind the tree shows", () => {
    expect(paths.length).toBeGreaterThan(50);
    const wrong = paths.filter((path) => {
      const real = join(ROOT, path);
      if (!existsSync(real)) return true;
      return statSync(real).isDirectory() !== path.endsWith("/");
    });
    expect(wrong).toEqual([]);
  });

  test("the server routes and the embedding providers are listed in full", () => {
    for (const dir of ["crates/cognigraph-server/src/routes", "crates/cognigraph-embeddings/src"]) {
      const listed = paths
        .filter((path) => path.startsWith(`${dir}/`))
        .map((path) => path.slice(`${dir}/`.length))
        .filter((rest) => rest && !rest.replace(/\/$/, "").includes("/"))
        .sort();
      expect(listed).toEqual(modules(dir));
    }
  });
});
