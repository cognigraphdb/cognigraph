// The Taskfile is the single entry point for local and CI checks. These tests read
// what `task` would run (`--dry` resolves includes, variables and loops without
// running anything) and the file itself, so a reordered or softened gate fails here.
import { describe, expect, test } from "bun:test";
import { resolve } from "node:path";

const root = resolve(import.meta.dir, "../..");

/** The commands `task <name>` runs, in order, as `[task, command]` pairs. */
function planned(name: string): [string, string][] {
  // Task colours its output when CI is set, which would hide every line from the
  // pattern below; NO_COLOR keeps the plain form on every runner.
  const result = Bun.spawnSync(["task", "--dry", name], {
    cwd: root,
    env: { ...process.env, NO_COLOR: "1" },
  });
  if (result.exitCode !== 0) throw new Error(`task --dry ${name}: ${result.stderr.toString()}`);
  return result.stderr
    .toString()
    .split("\n")
    .flatMap((line) => {
      const match = /^task: \[([^\]]+)\] (.*)$/.exec(line);
      return match?.[1] && match[2] !== undefined ? [[match[1], match[2]] as [string, string]] : [];
    });
}

const commands = (name: string) => planned(name).map(([, command]) => command);

describe("ci", () => {
  const ci = commands("ci");

  test("starts with the console checks and ends with the browser suite", () => {
    expect(ci.slice(0, 4)).toEqual([
      "bun install --frozen-lockfile",
      "bun run check",
      "bun test",
      "bun run build",
    ]);
    expect(planned("ci")[0]?.[0]).toBe("ui");
    expect(ci.at(-1)).toBe("python3 scripts/ui_browser.py");
  });

  test("includes every suite CI depends on", () => {
    for (const suite of [
      "rust",
      "native",
      "client",
      "helm",
      "advisories",
      "dependencies",
      "scripts",
    ]) {
      for (const command of commands(suite)) expect(ci).toContain(command);
    }
    for (const command of [
      "cargo fmt --all -- --check",
      "actionlint",
      "python3 scripts/check-public-distribution.py",
      "python3 scripts/check-arangodump-fixtures.py",
      "python3 scripts/check-docs.py",
      "python3 scripts/check-decision-index.py",
      "python3 scripts/issue.py check",
      "cargo audit --deny unsound",
    ]) {
      expect(ci).toContain(command);
    }
  });

  test("builds and tests with the lockfile and keeps live-LLM loops off", () => {
    const cargo = ci.filter((command) => /\bcargo (clippy|test)\b/.test(command));
    expect(cargo).toHaveLength(4);
    for (const command of cargo) expect(command).toContain("--locked");
    // An inherited shell variable overrides a task-level env, so the value is set
    // on the command itself.
    for (const command of cargo.filter((c) => c.includes("cargo test"))) {
      expect(command.startsWith("COGNIGRAPH_LIVE_LLM=0 cargo test ")).toBe(true);
    }
    expect(cargo.some((c) => c.endsWith("--features enterprise -- -D warnings"))).toBe(true);
    expect(cargo.some((c) => c.endsWith("--all --features enterprise"))).toBe(true);
  });

  test("no step may fail without stopping the run", async () => {
    const text = await Bun.file(resolve(root, "Taskfile.yml")).text();
    for (const softening of ["ignore_error", "defer:", "|| true", "failfast: false"]) {
      expect(text).not.toContain(softening);
    }
  });
});

test("client checks run frozen, then live tests start a fresh Community server", () => {
  const client = commands("client");
  expect(client[0]).toBe("bun install --frozen-lockfile");
  const build = client.findIndex((c) => c.includes("cargo build"));
  const live = client.findIndex((c) => c.endsWith("bun test test/live"));
  expect(client.indexOf("bun run build")).toBeLessThan(live);
  expect(build).toBeGreaterThan(-1);
  expect(build).toBeLessThan(live);
  expect(client[build]).toContain("--no-default-features");
  expect(client[live]).toContain(`CG_CLIENT_SERVER_BIN="${root}/target/release/cognigraph-server"`);
});

test("advisories cover Rust and every Bun project", () => {
  const advisories = commands("advisories");
  expect(advisories).toContain("cargo audit --deny unsound");
  for (const project of ["ui", "clients/typescript", "scripts"]) {
    expect(advisories).toContain(`cd ${project} && bun audit`);
  }
});

test("docker builds both editions fresh and labelled, then checks them and the chart", async () => {
  const docker = commands("docker");
  const toml = Bun.TOML.parse(await Bun.file(resolve(root, "Cargo.toml")).text()) as {
    workspace: { package: { version: string } };
  };
  const version = toml.workspace.package.version;
  const revision = Bun.spawnSync(["git", "rev-parse", "HEAD"], { cwd: root })
    .stdout.toString()
    .trim();
  const builds = docker.filter((c) => c.startsWith("docker build "));
  expect(builds).toHaveLength(2);
  for (const [edition, tag] of [
    ["community", "cognigraph:ci"],
    ["enterprise", "cognigraph:ci-enterprise"],
  ]) {
    const build = builds.find((c) => c.includes(`COGNIGRAPH_EDITION=${edition} `));
    expect(build).toBeDefined();
    expect(build).toContain("--pull");
    expect(build).toContain("--no-cache-filter runtime");
    expect(build).toContain(`COGNIGRAPH_VERSION=${version} `);
    expect(build).toContain(`COGNIGRAPH_REVISION=${revision} `);
    expect(build?.endsWith(`-t ${tag} .`)).toBe(true);
  }
  const lastBuild = Math.max(...builds.map((b) => docker.indexOf(b)));
  for (const check of [
    "python3 scripts/check-image-vulnerabilities.py",
    "python3 scripts/docker_images.py check",
    "python3 scripts/check-container-startup.py",
    "bun scripts/check-helm.ts --live",
    "bun scripts/check-helm.ts --live --enterprise",
  ]) {
    expect(docker.indexOf(check)).toBeGreaterThan(lastBuild);
  }
});

test("nothing outside the publish task publishes an image", () => {
  for (const name of ["ci", "docker", "images:preflight", "images:export"]) {
    for (const command of commands(name)) {
      expect(command).not.toContain("docker push");
      expect(command).not.toContain("docker_images.py publish");
    }
  }
});
