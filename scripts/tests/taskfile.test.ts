// The Taskfile is the single entry point for local and CI checks. These tests read
// what `task` would run (`--dry` resolves includes, variables and loops without
// running anything) and the file itself, so a reordered or softened gate fails here.
import { describe, expect, test } from "bun:test";
import { resolve } from "node:path";

const root = resolve(import.meta.dir, "../..");

/** The commands `task <name>` runs, in order, as `[task, command]` pairs. */
function planned(name: string, env: Record<string, string | undefined> = {}): [string, string][] {
  // Task colours its output when CI is set, which would hide every line from the
  // pattern below; NO_COLOR keeps the plain form on every runner.
  const result = Bun.spawnSync(["task", "--dry", name], {
    cwd: root,
    // GitHub sets GITHUB_ACTIONS, GITHUB_EVENT_NAME and GITHUB_REF in every
    // step, and the CI step that runs these tests sets PUBLISH_IMAGES; cleared
    // here so a push or publishing run of these tests plans what a local run
    // plans, unless a test sets them.
    env: {
      ...process.env,
      NO_COLOR: "1",
      GITHUB_ACTIONS: "",
      GITHUB_EVENT_NAME: "",
      GITHUB_REF: "",
      PUBLISH_IMAGES: "",
      COGNIGRAPH_RELEASE_TAG: "",
      ...env,
    },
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

const commands = (name: string, env: Record<string, string | undefined> = {}) =>
  planned(name, env).map(([, command]) => command);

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
    expect(ci.at(-1)).toBe("bun scripts/ui_browser.ts");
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
      "bun scripts/check-public-distribution.ts",
      "bun scripts/check-public-boundary.ts --siblings",
      "bun scripts/check-no-python.ts",
      "bun scripts/check-arangodump-fixtures.ts",
      "bun scripts/check-docs.ts",
      "bun scripts/check-http-reference.ts",
      "bun scripts/check-decision-index.ts",
      "bun scripts/issue.ts check",
      "cargo audit --deny unsound",
    ]) {
      expect(ci).toContain(command);
    }
  });

  // These run in the push hook, on the machine that pushes. A GitHub runner
  // would repeat the browser suites on the same commit, and GitHub often has no
  // Apple Silicon machine to give, so it runs the rest.
  const BROWSER = "bun scripts/ui_browser.ts";
  const SMOKE = "bun scripts/check-platform-smoke.ts";
  const NOTES: Record<string, RegExp> = {
    [SMOKE]: /^echo .*[Pp]latform smoke not run .*push hook/,
    [BROWSER]: /^echo .*[Bb]rowser suite not run .*push hook/,
  };
  test("a GitHub runner leaves the platform smoke and the browser suite out and says so, whatever the event", () => {
    for (const event of ["push", "pull_request", "workflow_dispatch", "schedule"]) {
      const runner = commands("ci", { GITHUB_ACTIONS: "true", GITHUB_EVENT_NAME: event });
      const local = commands("ci", { GITHUB_EVENT_NAME: event });
      for (const suite of [SMOKE, BROWSER]) {
        expect(
          local.filter((command) => command === suite),
          event,
        ).toHaveLength(1);
      }
      // Nothing else changes: the same commands, with each suite replaced by its note.
      expect(runner.length, event).toBe(local.length);
      local.forEach((command, index) => {
        const note = NOTES[command];
        if (note) expect(runner[index], event).toMatch(note);
        else expect(runner[index], event).toBe(command);
      });
      expect(local.at(-1), event).toBe(BROWSER);
    }
  });

  test("a release tag is pushed with the platform smoke and the browser suite", () => {
    const tag = commands("ci", { COGNIGRAPH_RELEASE_TAG: "1" });
    for (const suite of [SMOKE, BROWSER]) expect(tag).toContain(suite);
  });

  test("a GitHub runner still checks, tests and builds the console", () => {
    const runner = commands("ci", { GITHUB_ACTIONS: "true", GITHUB_EVENT_NAME: "pull_request" });
    expect(runner.slice(0, 4)).toEqual(commands("ui"));
  });

  test("only GitHub's own value leaves them out", () => {
    for (const value of ["", "false", "1", "TRUE"]) {
      expect(commands("ci", { GITHUB_ACTIONS: value }), value).toEqual(ci);
    }
  });

  test("the two tasks themselves run wherever they are called", () => {
    expect(commands("platform-smoke", { GITHUB_ACTIONS: "true" })).toEqual([SMOKE]);
    expect(commands("ui-browser", { GITHUB_ACTIONS: "true" })).toEqual([BROWSER]);
  });

  test("the workflow installs no browser for a suite it does not run", async () => {
    const workflow = await Bun.file(resolve(root, ".github/workflows/ci.yml")).text();
    expect(workflow).not.toContain("playwright");
    expect(workflow).not.toContain("ui/test-results");
  });

  test("the freshness gate also reports base images behind their tags", () => {
    expect(commands("dependencies")).toContain("bun scripts/check-base-images.ts");
  });

  // A push to develop or main is a merged pull request whose run already passed
  // the freshness gate on the same tree; a release published after that run
  // would turn the branch red without any change in it. The daily
  // dependency-drift workflow reports such drift instead.
  const FRESHNESS = ["bun scripts/dependency_freshness.ts", "bun scripts/check-base-images.ts"];
  test("a push run skips the freshness gate and keeps the advisories", () => {
    const push = commands("ci", { GITHUB_EVENT_NAME: "push" });
    for (const command of FRESHNESS) expect(push).not.toContain(command);
    expect(push).toContain("cargo audit --deny unsound");
    expect(push.some((c) => c.startsWith("echo") && c.includes("freshness"))).toBe(true);
    expect(push.length).toBe(ci.length - FRESHNESS.length + 1);
  });

  // A release tag names a commit that already passed the gate; the push hook
  // sets this variable for a tag-only push and clears it otherwise.
  test("a release tag push skips the freshness gate and keeps the advisories", () => {
    const tag = commands("ci", { COGNIGRAPH_RELEASE_TAG: "1" });
    for (const command of FRESHNESS) expect(tag).not.toContain(command);
    expect(tag).toContain("cargo audit --deny unsound");
    expect(tag.some((c) => c.startsWith("echo") && c.includes("release tag"))).toBe(true);
    expect(tag.length).toBe(ci.length - FRESHNESS.length + 1);
  });

  // A publishing run takes the commit that main already holds: it passed the gate
  // in its promotion pull request and cannot take a later release.
  const PUBLISHING = {
    GITHUB_EVENT_NAME: "workflow_dispatch",
    GITHUB_REF: "refs/heads/main",
    PUBLISH_IMAGES: "true",
  };
  test("a publishing run from main skips the freshness gate and keeps the advisories", () => {
    const publishing = commands("ci", PUBLISHING);
    for (const command of FRESHNESS) expect(publishing).not.toContain(command);
    for (const command of commands("advisories")) expect(publishing).toContain(command);
    expect(publishing.some((c) => c.startsWith("echo") && c.includes("publishing run"))).toBe(true);
    expect(publishing.length).toBe(ci.length - FRESHNESS.length + 1);
  });

  test("a run that is not a dispatched publication from main keeps the freshness gate", () => {
    for (const change of [
      { PUBLISH_IMAGES: "false" },
      { PUBLISH_IMAGES: "" },
      { GITHUB_REF: "refs/heads/develop" },
      { GITHUB_REF: "refs/tags/main" },
      { GITHUB_REF: "" },
      { GITHUB_EVENT_NAME: "pull_request" },
      { GITHUB_EVENT_NAME: "schedule" },
      { GITHUB_EVENT_NAME: "" },
    ]) {
      expect(commands("ci", { ...PUBLISHING, ...change }), JSON.stringify(change)).toEqual(ci);
    }
  });

  test("local, pull request, dispatched and scheduled runs keep the freshness gate", () => {
    for (const event of ["", "pull_request", "workflow_dispatch", "schedule"]) {
      const run = commands("ci", { GITHUB_EVENT_NAME: event });
      for (const command of FRESHNESS) expect(run, event).toContain(command);
      expect(
        run.some((c) => c.startsWith("echo") && c.includes("freshness")),
        event,
      ).toBe(false);
    }
  });

  test("the freshness task itself runs whatever the event", () => {
    for (const event of ["", "push", "schedule"]) {
      expect(commands("dependencies", { GITHUB_EVENT_NAME: event }), event).toEqual(FRESHNESS);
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
  const client = commands("client", { CARGO_TARGET_DIR: undefined });
  expect(client[0]).toBe("bun install --frozen-lockfile");
  const build = client.findIndex((c) => c.includes("cargo build"));
  const live = client.findIndex((c) => c.endsWith("bun test test/live"));
  expect(client.indexOf("bun run build")).toBeLessThan(live);
  expect(build).toBeGreaterThan(-1);
  expect(build).toBeLessThan(live);
  expect(client[build]).toContain("--no-default-features");
  expect(client[live]).toContain(`CG_CLIENT_SERVER_BIN="${root}/target/release/cognigraph-server"`);
});

test("the client live tests use the binary where cargo put it, under CARGO_TARGET_DIR too", () => {
  // A worktree that shares another checkout's target directory builds there.
  const shared = "/private/tmp/cg-shared-target";
  const client = commands("client", { CARGO_TARGET_DIR: shared });
  const live = client.find((c) => c.endsWith("bun test test/live"));
  expect(live).toContain(`CG_CLIENT_SERVER_BIN="${shared}/release/cognigraph-server"`);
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
    "bun scripts/check-image-vulnerabilities.ts",
    "bun scripts/docker_images.ts check",
    "bun scripts/check-container-startup.ts",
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
      expect(command).not.toContain("docker_images.ts publish");
      expect(command).not.toContain("publish");
    }
  }
});

test("the image tasks run the Bun publication tool", () => {
  for (const command of ["preflight", "export", "publish"]) {
    expect(commands(`images:${command}`)).toEqual([`bun scripts/docker_images.ts ${command}`]);
  }
});
