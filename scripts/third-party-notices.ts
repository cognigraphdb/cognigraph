// The licence notices of the libraries in the image.
//
// Usage:
//   bun scripts/third-party-notices.ts --check
//     Every crate linked into either edition for either platform of the image,
//     and every package in the built console (`cd ui && bun run build`), has a
//     notice text or a recorded exception, and no exception is left over.
//   bun scripts/third-party-notices.ts --crates LIST --registry DIR --console UI --output FILE
//     Writes the notices of one edition. The image build runs this.
import { existsSync, readFileSync } from "node:fs";
import { homedir } from "node:os";
import { join, resolve } from "node:path";
import { parseArgs } from "node:util";
import {
  collect,
  consolePackages,
  crateDir,
  type Exceptions,
  linkedCrates,
  type Package,
  render,
} from "./lib/notices";

const ROOT = resolve(import.meta.dir, "..");
const PLATFORMS = ["x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl"];

interface Policy {
  crates: Exceptions;
  console: Exceptions;
  /** Libraries of the toolchain that a static binary holds. */
  toolchain: { name: string; license: string; file: string }[];
}

function policy(): Policy {
  return JSON.parse(
    readFileSync(join(ROOT, "scripts/policies/notice-exceptions.json"), "utf8"),
  ) as Policy;
}

const crates = (list: string, registry: string): Package[] =>
  linkedCrates(list).map((crate) => ({ ...crate, dir: crateDir(registry, crate) }));

function bundled(ui: string): Package[] {
  const list = join(ui, "bundled-packages.json");
  if (!existsSync(list)) throw new Error(`${list} is missing: build the console first`);
  return consolePackages(ui, JSON.parse(readFileSync(list, "utf8")));
}

/** Exceptions for packages that are not there any more. */
export function leftOver(exceptions: Exceptions, used: Set<string>): string[] {
  return Object.keys(exceptions).filter((name) => !used.has(name));
}

function check() {
  const { crates: forCrates, console: forConsole, toolchain } = policy();
  const registry = join(process.env.CARGO_HOME ?? join(homedir(), ".cargo"), "registry/src");
  const used = new Set<string>();
  for (const platform of PLATFORMS) {
    for (const edition of ["community", "enterprise"]) {
      const result = Bun.spawnSync(["sh", "scripts/linked-crates.sh", edition, platform], {
        cwd: ROOT,
        stderr: "inherit",
      });
      if (!result.success) throw new Error(`The crates of ${edition} could not be listed`);
      const found = collect(crates(result.stdout.toString(), registry), forCrates, ROOT);
      for (const name of found.used) used.add(name);
      console.log(`${platform} ${edition}: ${found.noticed.length} crates`);
    }
  }
  const packages = collect(bundled(join(ROOT, "ui")), forConsole, ROOT);
  console.log(`console: ${packages.noticed.length} packages`);
  for (const { file } of toolchain) readFileSync(join(ROOT, file));
  const over = [...leftOver(forCrates, used), ...leftOver(forConsole, packages.used)];
  if (over.length > 0) throw new Error(`No longer in the image, remove: ${over.join(", ")}`);
  console.log("PASS: every library in the image has its notice");
}

async function write(from: { crates: string; registry: string; console: string; output: string }) {
  const { crates: forCrates, console: forConsole, toolchain } = policy();
  const linked = crates(readFileSync(from.crates, "utf8"), from.registry);
  const text = render([
    { title: "Linked into the binaries", packages: collect(linked, forCrates, ROOT).noticed },
    {
      title: "From the toolchain",
      packages: toolchain.map(({ name, license, file }) => ({
        name,
        version: "(static)",
        license,
        dir: ROOT,
        texts: [{ from: name, text: readFileSync(join(ROOT, file), "utf8").trim() }],
      })),
    },
    {
      title: "Bundled into the console",
      packages: collect(bundled(from.console), forConsole, ROOT).noticed,
    },
  ]);
  await Bun.write(from.output, text);
  console.log(`${from.output}: ${text.length} characters`);
}

if (import.meta.main) {
  const { values } = parseArgs({
    options: {
      check: { type: "boolean" },
      crates: { type: "string" },
      registry: { type: "string" },
      console: { type: "string" },
      output: { type: "string" },
    },
  });
  try {
    const { crates, registry, console: ui, output } = values;
    if (values.check) check();
    else if (crates && registry && ui && output) {
      await write({ crates, registry, console: ui, output });
    } else throw new Error("Give --check, or --crates, --registry, --console and --output");
  } catch (error) {
    console.error((error as Error).message);
    process.exit(1);
  }
}
