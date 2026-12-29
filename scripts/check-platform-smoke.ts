// Build both release editions natively and smoke the bare binaries on this host.
//
// Proves that each edition starts, reports `/health/database` readiness,
// accepts an authenticated write, keeps it across a restart and answers the
// CLI on the host's own platform. `task ci` runs it on a developer's machine,
// and with it the push hook: the one check of the command-line client built for
// macOS. No model provider, owned temporary stores, and existing environment
// files are not loaded. The report lands under target/ci/platform/.
//
// On macOS all of it happens in a clean room (lib/clean-room.ts), from a copy of
// the working tree: a build that needs something installed on this machine, a
// file Git does not know or the network fails. `--here` leaves the room out.
//
// Usage: bun scripts/check-platform-smoke.ts [--output DIR] [--here]
import { createHash } from "node:crypto";
import {
  chmodSync,
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { inCleanRoom, prove, runIn } from "./lib/clean-room";
import { cli, filteredEnv, http, login, withServer } from "./lib/probe";

const ROOT = resolve(import.meta.dir, "..");
const ARCHITECTURES: Record<string, string> = {
  aarch64: "arm64",
  arm64: "arm64",
  x86_64: "amd64",
  amd64: "amd64",
  x64: "amd64",
};
// Cargo bin target names (the CLI package is cognigraph-cli; its binary is cognigraph).
const BINARIES: Record<string, "server" | "cli"> = {
  "cognigraph-server": "server",
  cognigraph: "cli",
};
type Binaries = { server: string; cli: string };
type Result = { edition: string; checks: number; binary_sha256: Record<string, string> };

export function host(system: string = process.platform, machine: string = process.arch): string {
  const arch = machine.toLowerCase();
  return `${system.toLowerCase()}/${ARCHITECTURES[arch] ?? arch}`;
}

function toolchain(): string {
  return Bun.spawnSync(["rustc", "--version"]).stdout.toString().trim();
}

function version(): string {
  const manifest = Bun.TOML.parse(readFileSync(join(ROOT, "Cargo.toml"), "utf8")) as {
    workspace: { package: { version: string } };
  };
  return manifest.workspace.package.version;
}

function digest(path: string): string {
  return createHash("sha256").update(readFileSync(path)).digest("hex");
}

function cargo(command: string[]): string {
  const result = Bun.spawnSync(command, { cwd: ROOT, stdout: "pipe", stderr: "inherit" });
  if (result.exitCode !== 0) throw new Error(`${command.join(" ")} exited ${result.exitCode}`);
  return result.stdout.toString();
}

/** Builds the edition's server and CLI with the release lockfile and copies them aside. */
export function build(
  edition: string,
  directory: string,
  exec: (command: string[]) => string = cargo,
): Binaries {
  const command = [
    "cargo",
    "build",
    "--locked",
    "--release",
    "--no-default-features",
    "-p",
    "cognigraph-server",
    "-p",
    "cognigraph-cli",
    "--message-format=json-render-diagnostics",
  ];
  if (edition === "enterprise") command.push("--features", "enterprise");
  const artifacts = exec(command)
    .split("\n")
    .filter((line) => line.startsWith("{"))
    .map(
      (line) =>
        JSON.parse(line) as {
          reason?: string;
          executable?: string | null;
          target?: { name?: string; kind?: string[] };
        },
    );
  mkdirSync(directory, { recursive: true });
  const binaries: Partial<Binaries> = {};
  for (const [target, role] of Object.entries(BINARIES)) {
    const paths = artifacts
      .filter(
        (item) =>
          item.reason === "compiler-artifact" &&
          item.executable &&
          item.target?.name === target &&
          (item.target.kind ?? ["bin"]).includes("bin"),
      )
      .map((item) => item.executable as string);
    if (paths.length !== 1) {
      throw new Error(`Cargo did not report exactly one ${target} executable for ${edition}`);
    }
    const binary = join(directory, target);
    copyFileSync(paths[0] as string, binary);
    chmodSync(binary, 0o755);
    binaries[role] = binary;
  }
  return binaries as Binaries;
}

/** Start, write, restart, read back over HTTP and the CLI; every step asserts. */
export async function smoke(
  binaries: Binaries,
  edition: string,
  directory: string,
): Promise<Result> {
  const expected = version();
  const env = filteredEnv();
  const config = {
    COGNIGRAPH_NATIVE_PATH: join(directory, `${edition}.redb`),
    COGNIGRAPH_EMBEDDING_PROVIDER: "none",
  };
  let checks = 0;
  const expect = (condition: unknown, label: string) => {
    if (!condition) throw new Error(`${edition}: ${label}`);
    checks++;
  };
  const query = "FOR d IN platform_probe RETURN d.text";
  await withServer(binaries.server, directory, config, env, async (base) => {
    const health = await http(base, "/health");
    expect(health.edition === edition, "edition identity");
    expect(health.version === expected, "workspace version identity");
    expect((await http(base, "/health/database")).database === "connected", "database readiness");
    await http(
      base,
      "/api/documents?collection=platform_probe",
      undefined,
      undefined,
      undefined,
      401,
    );
    expect(true, "unauthenticated rejection");
    const token = await login(base);
    await http(
      base,
      "/api/documents",
      { collection: "platform_probe", _key: "one", text: "synthetic platform probe" },
      token,
    );
    expect(true, "authenticated insert");
    const spec = await http(base, "/openapi.yaml");
    expect("/api/neurons" in spec.paths === (edition === "enterprise"), "edition API surface");
  });
  // Clean shutdown is asserted by withServer; reopen the same store.
  await withServer(binaries.server, directory, config, env, async (base) => {
    const token = await login(base);
    const rows = (await http(base, "/api/search/query", { query }, token)).results;
    expect(
      JSON.stringify(rows) === JSON.stringify(["synthetic platform probe"]),
      "persisted row after restart",
    );
    const answer = JSON.parse(cli(binaries.cli, base, ["query", query], { token, env }));
    expect(JSON.stringify(answer.results) === JSON.stringify(rows), "CLI query agrees with HTTP");
  });
  return {
    edition,
    checks,
    binary_sha256: Object.fromEntries(
      Object.entries(binaries).map(([name, path]) => [name, digest(path)]),
    ),
  };
}

export function validateReport(path: string) {
  const report = JSON.parse(readFileSync(path, "utf8")) as {
    editions?: { edition?: string; checks?: number }[];
    platform?: string;
    version?: string;
  };
  const editions = (report.editions ?? []).map((item) => item.edition);
  if (
    JSON.stringify(editions) !== JSON.stringify(["community", "enterprise"]) ||
    !(report.editions ?? []).every((item) => (item.checks ?? 0) > 0) ||
    !report.platform ||
    !report.version
  ) {
    throw new Error("Platform report must cover both editions with passing checks");
  }
  return report;
}

type Steps = {
  host: () => string;
  toolchain: () => string;
  build: (edition: string, directory: string) => Binaries;
  smoke: (binaries: Binaries, edition: string, directory: string) => Promise<Result>;
};

export async function run(
  output: string,
  steps: Steps = { host: () => host(), toolchain, build: (e, d) => build(e, d), smoke },
): Promise<string> {
  const report = {
    check: "platform-smoke",
    platform: steps.host(),
    version: version(),
    toolchain: steps.toolchain(),
    clean_room: false,
    editions: [] as Result[],
  };
  console.log(`Platform smoke on ${report.platform} with ${report.toolchain}`);
  for (const edition of ["community", "enterprise"]) {
    console.log(`BUILD + SMOKE ${edition}`);
    const temporary = mkdtempSync(join(tmpdir(), `cg-platform-${edition}-`));
    try {
      const binaries = steps.build(edition, join(temporary, "bin"));
      const result = await steps.smoke(binaries, edition, temporary);
      report.editions.push(result);
      console.log(`PASS ${edition}: ${result.checks} checks`);
    } finally {
      rmSync(temporary, { recursive: true, force: true });
    }
  }
  mkdirSync(output, { recursive: true });
  const path = join(output, `${report.platform.replaceAll("/", "-")}.json`);
  writeFileSync(path, `${JSON.stringify(report, null, 2)}\n`);
  validateReport(path);
  console.log(`PASS platform smoke [${report.platform}]: both editions; report ${path}`);
  return path;
}

/** The same script on a copy of the tree, inside the clean room. */
async function runInRoom(output: string): Promise<string> {
  // Only here is there a network; the room builds from what is downloaded.
  const target = /^host: (.+)$/m.exec(
    Bun.spawnSync(["rustc", "-vV"], { cwd: ROOT }).stdout.toString(),
  )?.[1];
  if (!target) throw new Error("rustc does not name its host");
  cargo(["cargo", "fetch", "--locked", "--target", target]);
  return inCleanRoom(ROOT, async (room) => {
    prove(room);
    console.log(`Clean room: hidden are ${room.hidden.join(", ")} and the network`);
    const inside = join(room.directory, "report");
    const script = join(room.source, "scripts/check-platform-smoke.ts");
    await runIn(room, [realpathSync(process.execPath), script, "--here", "--output", inside]);
    const name = `${host().replaceAll("/", "-")}.json`;
    const report = { ...validateReport(join(inside, name)), clean_room: true };
    mkdirSync(output, { recursive: true });
    const path = join(output, name);
    writeFileSync(path, `${JSON.stringify(report, null, 2)}\n`);
    console.log(`PASS platform smoke in a clean room; report ${path}`);
    return path;
  });
}

/** On macOS in a clean room, unless `--here` is given; elsewhere in place. */
export function check(
  output: string,
  args: string[],
  {
    platform = process.platform as string,
    here = (path: string) => run(path),
    room = runInRoom,
  } = {},
): Promise<string> {
  return platform === "darwin" && !args.includes("--here") ? room(output) : here(output);
}

if (import.meta.main) {
  const at = Bun.argv.indexOf("--output");
  const output = resolve(
    at > 0 && Bun.argv[at + 1] ? (Bun.argv[at + 1] as string) : join(ROOT, "target/ci/platform"),
  );
  try {
    await check(output, Bun.argv.slice(2));
  } catch (error) {
    console.error(`FAIL: ${(error as Error).message}`);
    process.exit(1);
  }
}
