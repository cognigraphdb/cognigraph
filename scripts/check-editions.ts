// Verify Native-only dependencies and the Community/Enterprise crate boundary.
// Usage: bun scripts/check-editions.ts
import { resolve } from "node:path";

const root = resolve(import.meta.dir, "..");
export const ENTERPRISE = ["cognigraph-governance", "cognigraph-construct", "cognigraph-artifacts"];

function output(command: string[]): string {
  const result = Bun.spawnSync(command, { cwd: root, stderr: "inherit" });
  if (result.exitCode !== 0) throw new Error(`${command.join(" ")} exited ${result.exitCode}`);
  return result.stdout.toString();
}

/** The package names in `cargo tree --prefix none --format {p}` output. */
export function treeNames(text: string): Set<string> {
  return new Set(
    text
      .split("\n")
      .filter((line) => line.trim())
      .map((line) => line.trim().split(/\s+/)[0] as string),
  );
}

/** Refuse an Arango dependency or the wrong Enterprise crates for one build. */
export function checkTree(pkg: string, enterprise: boolean, names: Set<string>): void {
  if ([...names].some((name) => name.toLowerCase().includes("arango"))) {
    throw new Error(
      `${pkg} ${enterprise ? "Enterprise" : "Community"}: Arango runtime dependency is forbidden`,
    );
  }
  const included = ENTERPRISE.filter((name) => names.has(name)).sort();
  const expected = enterprise
    ? ENTERPRISE.filter((name) => pkg.endsWith("server") || name !== "cognigraph-construct").sort()
    : [];
  if (JSON.stringify(included) !== JSON.stringify(expected)) {
    throw new Error(
      `${pkg} ${enterprise ? "Enterprise" : "Community"}: Enterprise crates ${JSON.stringify(included)}, expected ${JSON.stringify(expected)}`,
    );
  }
}

if (import.meta.main) {
  const metadata = JSON.parse(
    output(["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"]),
  ) as { packages: { name: string }[] };
  if (metadata.packages.some((p) => p.name.toLowerCase().includes("arango"))) {
    throw new Error("Native-only workspace must not contain an Arango adapter");
  }
  for (const pkg of ["cognigraph-server", "cognigraph-cli"]) {
    for (const enterprise of [false, true]) {
      const command = [
        "cargo",
        "tree",
        "--locked",
        "-p",
        pkg,
        "--edges",
        "normal",
        "--prefix",
        "none",
        "--format",
        "{p}",
      ];
      if (enterprise) command.push("--features", "enterprise");
      checkTree(pkg, enterprise, treeNames(output(command)));
      console.log(`PASS: ${pkg} ${enterprise ? "Enterprise" : "Community"} dependencies`);
    }
  }
}
