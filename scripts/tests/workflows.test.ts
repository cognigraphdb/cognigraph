// Workflow privilege boundaries, publication conditions and the required-check shell
// gate, read from the workflow files and, where a step is a shell script, executed.
import { describe, expect, test } from "bun:test";
import { existsSync } from "node:fs";
import { resolve } from "node:path";

const root = resolve(import.meta.dir, "../..");
const PUBLISH = "github.event_name == 'workflow_dispatch' && inputs.publish_images";
const SETUP_TASK = "go-task/setup-task@a00fbb05ce67b35648be3c78cbc9fd85354c757e";

type Step = {
  name?: string;
  uses?: string;
  run?: string;
  if?: string;
  with?: Record<string, unknown>;
  env?: Record<string, string>;
};
type Job = {
  name?: string;
  if?: string;
  needs?: string | string[];
  "runs-on": string;
  permissions?: Record<string, string>;
  strategy?: {
    "fail-fast": boolean;
    matrix: { include?: Record<string, string>[]; ref?: string[] };
  };
  env?: Record<string, string>;
  steps: Step[];
};
type Workflow = {
  on: {
    pull_request?: { branches: string[] };
    push?: { branches: string[] };
    workflow_dispatch?: { inputs?: { publish_images?: { default: boolean } } };
    schedule?: { cron: string }[];
  };
  permissions: Record<string, string>;
  jobs: Record<string, Job>;
};

async function workflow(name = "ci.yml"): Promise<Workflow> {
  return Bun.YAML.parse(
    await Bun.file(resolve(root, ".github/workflows", name)).text(),
  ) as Workflow;
}

function job(flow: Workflow, name: string): Job {
  const found = flow.jobs[name];
  if (!found) throw new Error(`missing job ${name}`);
  return found;
}

/** Runs a workflow shell step the way Actions does (`bash -e`) and returns its exit code. */
function shell(script: string, env: Record<string, string>) {
  return Bun.spawnSync(["bash", "-e", "-c", script], { env: { ...process.env, ...env } }).exitCode;
}

const runs = (j: Job) => j.steps.map((step) => step.run);
const stepRunning = (j: Job, command: string) => {
  const index = j.steps.findIndex((step) => step.run === command);
  expect(index, command).toBeGreaterThan(-1);
  return index;
};

describe("CI workflow", async () => {
  const flow = await workflow();

  test("pull request validation is read-only, pinned and never privileged", () => {
    expect(new Set(Object.keys(flow.on))).toEqual(
      new Set(["push", "pull_request", "workflow_dispatch"]),
    );
    expect(flow.on.pull_request?.branches).toEqual(["main", "develop"]);
    expect(flow.permissions).toEqual({ contents: "read" });
    expect(flow.on.workflow_dispatch?.inputs?.publish_images?.default).toBe(false);
    for (const j of Object.values(flow.jobs)) {
      for (const step of j.steps ?? []) {
        if (step.uses) expect(step.uses).toMatch(/^[\w-]+\/[\w-]+@[a-f0-9]{40}$/);
        if (step.uses?.startsWith("actions/checkout@")) {
          expect(step.with?.["persist-credentials"]).toBe(false);
        }
        const run = step.run ?? "";
        if (JSON.stringify(step).includes("DOCKERHUB_TOKEN") || /publish|preflight/.test(run)) {
          expect(step.if, JSON.stringify(step)).toBe(PUBLISH);
        }
      }
    }
  });

  test("every job that calls task installs the pinned Task release first", () => {
    for (const [name, j] of Object.entries(flow.jobs)) {
      const first = j.steps.findIndex((step) => /^task\b/.test(step.run ?? ""));
      if (first === -1) continue;
      const setup = j.steps.findIndex((step) => step.uses?.startsWith(SETUP_TASK));
      expect(setup, name).toBeGreaterThan(-1);
      expect(setup, name).toBeLessThan(first);
      expect(j.steps[setup]?.with?.version, name).toBe("3.54.0");
    }
  });

  test("no job or step continues past a failure", () => {
    for (const [name, j] of Object.entries(flow.jobs)) {
      expect("continue-on-error" in j, name).toBe(false);
      for (const step of j.steps ?? [])
        expect("continue-on-error" in step, JSON.stringify(step)).toBe(false);
    }
  });

  test("no step calls a gate script directly; the Taskfile is the entry point", () => {
    for (const j of Object.values(flow.jobs)) {
      for (const step of j.steps ?? [])
        expect(step.run ?? "").not.toMatch(/scripts\/[\w-]+\.(py|ts)/);
    }
  });

  test("dependency updates target only develop", async () => {
    const config = await Bun.file(resolve(root, ".github/renovate.json")).json();
    expect(config.baseBranchPatterns).toEqual(["develop"]);
    expect(config.automerge).toBe(false);
    expect(existsSync(resolve(root, ".github/dependabot.yml"))).toBe(false);
    expect(flow.on.push?.branches).toEqual(["main", "develop"]);
    const step = job(flow, "gates").steps.find(
      (s) => s.name === "Require dependency PRs to target develop",
    );
    expect(step?.if).toBe("github.event_name == 'pull_request'");
    for (const [author, base, expected] of [
      ["renovate[bot]", "main", 1],
      ["dependabot[bot]", "main", 1],
      ["renovate[bot]", "develop", 0],
      ["dependabot[bot]", "develop", 0],
      ["maintainer", "main", 0],
    ] as const) {
      expect(
        shell(step?.run ?? "", { PR_AUTHOR: author, PR_BASE: base }),
        `${author} ${base}`,
      ).toBe(expected);
    }
  });

  test("the required check rejects failures, cancellations and skipped jobs", () => {
    const required = job(flow, "required");
    expect(required.name).toBe("CI required");
    expect(required.if).toBe("always()");
    expect(new Set(required.needs)).toEqual(new Set(["gates", "docker", "platforms"]));
    const script = required.steps[0]?.run ?? "";
    for (const event of ["pull_request", "push", "workflow_dispatch"]) {
      for (const [gates, docker, platforms, expected] of [
        ["success", "success", "success", 0],
        ["failure", "success", "success", 1],
        ["success", "failure", "success", 1],
        ["cancelled", "success", "success", 1],
        ["success", "skipped", "success", 1],
        ["success", "success", "failure", 1],
        ["success", "success", "cancelled", 1],
        // Skipped Apple Silicon passes only on a push, which does not run it.
        ["success", "success", "skipped", event === "push" ? 0 : 1],
        ["failure", "success", "skipped", 1],
      ] as const) {
        const env = {
          EVENT_NAME: event,
          GATES_RESULT: gates,
          DOCKER_RESULT: docker,
          PLATFORMS_RESULT: platforms,
        };
        expect(shell(script, env), JSON.stringify(env)).toBe(expected);
      }
    }
    expect(required.steps[0]?.env?.EVENT_NAME).toBe("${{ github.event_name }}");
  });

  test("the docker job runs natively on both published platforms", () => {
    const docker = job(flow, "docker");
    expect(docker.strategy?.["fail-fast"]).toBe(false);
    const legs: Record<string, Record<string, string>> = Object.fromEntries(
      (docker.strategy?.matrix.include ?? []).map((leg) => [leg.platform, leg]),
    );
    expect(Object.keys(legs).sort()).toEqual(["linux/amd64", "linux/arm64"]);
    expect(legs["linux/amd64"]?.runner).toBe("ubuntu-26.04");
    expect(legs["linux/arm64"]?.runner).toBe("ubuntu-26.04-arm");
    expect(new Set(Object.values(legs).map((leg) => leg.arch))).toEqual(
      new Set(["amd64", "arm64"]),
    );
    expect(docker["runs-on"]).toBe("${{ matrix.runner }}");
    expect(docker.env?.DOCKER_DEFAULT_PLATFORM).toBe("${{ matrix.platform }}");
    // Tested images leave the runner only for an authorized publication.
    const exported = docker.steps[stepRunning(docker, "task images:export")];
    const upload = docker.steps.find((s) =>
      String(s.with?.name ?? "").startsWith("tested-images-"),
    );
    for (const step of [exported, upload]) expect(step?.if).toBe(PUBLISH);
    expect(upload?.with?.name).toBe("tested-images-${{ matrix.arch }}");
    expect(upload?.with?.["if-no-files-found"]).toBe("error");
  });

  test("publication composes manifests from both tested legs in one job", () => {
    const publish = job(flow, "publish");
    expect(publish.if).toBe(PUBLISH);
    expect(publish.needs).toContain("docker");
    expect(publish.needs).toContain("gates");
    expect(publish["runs-on"]).toBe("ubuntu-26.04");
    expect(Object.values(publish.permissions ?? {}).every((value) => value === "read")).toBe(true);
    const download = publish.steps.findIndex((s) =>
      s.uses?.startsWith("actions/download-artifact@"),
    );
    const downloaded = publish.steps[download]?.with ?? {};
    expect(downloaded.pattern).toBe("tested-images-*");
    expect(downloaded["merge-multiple"]).toBe(true);
    expect(downloaded.path).toBe("target/ci/images");
    const preflight = stepRunning(publish, "task images:preflight");
    const login = publish.steps.findIndex((s) => s.uses?.startsWith("docker/login-action@"));
    const release = stepRunning(publish, "task images:publish");
    expect(download).toBeLessThan(preflight);
    expect(preflight).toBeLessThan(login);
    expect(login).toBeLessThan(release);
    expect(runs(job(flow, "docker"))).not.toContain("task images:publish");
  });

  // The image builds use nothing the gates job produces; waiting for it added
  // its whole run time (26 to 37 minutes) to every pull request. Publication
  // still needs both, and so does the required check.
  test("the docker job builds beside the gates; publication still needs both", () => {
    expect(job(flow, "docker").needs).toBeUndefined();
    expect(new Set([job(flow, "publish").needs].flat())).toEqual(new Set(["gates", "docker"]));
  });

  test("the Apple Silicon job builds and smokes both editions beside the gates", () => {
    const platforms = job(flow, "platforms");
    expect(platforms["runs-on"]).toBe("macos-15");
    expect(Object.values(platforms.permissions ?? {}).every((value) => value === "read")).toBe(
      true,
    );
    expect(runs(platforms)).toContain("task platform-smoke");
    expect(platforms.needs).toBeUndefined();
    // A push to develop or main is a merged pull request (both rulesets
    // require one, up to date, with no bypass), whose run built this tree.
    expect(platforms.if).toBe("github.event_name != 'push'");
  });

  test("a job installs Bun before it runs a Taskfile task that calls Bun", async () => {
    type Task = { cmds?: (string | { task?: string })[] };
    const tasks = (
      Bun.YAML.parse(await Bun.file(resolve(root, "Taskfile.yml")).text()) as {
        tasks: Record<string, Task>;
      }
    ).tasks;
    const callsBun = (name: string, seen = new Set<string>()): boolean => {
      if (seen.has(name)) return false;
      seen.add(name);
      return (tasks[name]?.cmds ?? []).some((cmd) =>
        typeof cmd === "string"
          ? /(^|[\s;&|(])bunx?\s/.test(cmd)
          : cmd.task !== undefined && callsBun(cmd.task, seen),
      );
    };
    for (const [name, j] of Object.entries(flow.jobs)) {
      const bun = j.steps.findIndex((s) => s.uses?.startsWith("oven-sh/setup-bun@"));
      j.steps.forEach((step, index) => {
        const task = step.run?.match(/^task ([\w:-]+)/)?.[1];
        if (!task || !callsBun(task)) return;
        expect(bun, `${name}: ${step.run}`).toBeGreaterThan(-1);
        expect(bun, `${name}: ${step.run}`).toBeLessThan(index);
      });
    }
  });

  // The Taskfile skips the dependency freshness gate on this value, so it must be
  // the dispatch input itself, reach only the source suite, and come after the
  // step that refuses publication outside main.
  test("only the source suite learns that the run publishes", () => {
    const gates = job(flow, "gates");
    const ci = stepRunning(gates, "task ci");
    expect(gates.steps[ci]?.env).toEqual({ PUBLISH_IMAGES: "${{ inputs.publish_images }}" });
    const refusal = gates.steps.findIndex((s) => s.run?.includes("refs/heads/main"));
    expect(gates.steps[refusal]?.if).toBe(PUBLISH);
    expect(refusal).toBeGreaterThan(-1);
    expect(refusal).toBeLessThan(ci);
    expect(JSON.stringify(flow).split('"PUBLISH_IMAGES"')).toHaveLength(2);
  });

  test("incoming work is checked read-only before and after qualification", () => {
    const gates = job(flow, "gates");
    const before = stepRunning(gates, "task incoming");
    const ci = stepRunning(gates, "task ci");
    const after = stepRunning(gates, "task incoming -- --mode compare");
    expect(before).toBeLessThan(ci);
    expect(ci).toBeLessThan(after);
    for (const name of ["gates", "docker"]) {
      const j = job(flow, name);
      expect(Object.values(j.permissions ?? {}).every((value) => value === "read")).toBe(true);
      expect(j.permissions?.["pull-requests"]).toBe("read");
      const checkout = j.steps.find((s) => s.uses?.startsWith("actions/checkout@"));
      expect(checkout?.with?.["fetch-depth"]).toBe(0);
    }
    const docker = job(flow, "docker");
    const build = stepRunning(docker, "task docker");
    const recheck = stepRunning(docker, "task incoming");
    const exported = stepRunning(docker, "task images:export");
    expect(build).toBeLessThan(recheck);
    expect(recheck).toBeLessThan(exported);
  });
});

describe("toolchain canary", async () => {
  const flow = await workflow("toolchain.yml");
  const lints = job(flow, "lints");
  const commands = lints.steps.flatMap((step) => (step.run ? [step.run] : []));

  test("runs weekly or by hand and never on untrusted events", () => {
    expect(new Set(Object.keys(flow.on))).toEqual(new Set(["schedule", "workflow_dispatch"]));
    expect(flow.on.schedule).toHaveLength(1);
    const [minute, hour, day, month, weekday] = String(flow.on.schedule?.[0]?.cron).split(" ");
    for (const field of [minute, hour, weekday]) expect(field).toMatch(/^\d+$/);
    expect([day, month]).toEqual(["*", "*"]);
  });

  test("is read-only and uses the reviewed action revisions", async () => {
    expect(flow.permissions).toEqual({ contents: "read" });
    expect(Object.values(lints.permissions ?? {}).every((value) => value === "read")).toBe(true);
    expect(lints["runs-on"]).toBe("ubuntu-26.04");
    const reviewed = new Set(
      Object.values((await workflow()).jobs).flatMap((j) =>
        (j.steps ?? []).flatMap((s) => (s.uses ? [s.uses] : [])),
      ),
    );
    const used = lints.steps.flatMap((s) => (s.uses ? [s.uses] : []));
    expect(used.length).toBeGreaterThan(0);
    for (const action of used) {
      expect(action).toMatch(/^[\w-]+\/[\w-]+@[a-f0-9]{40}$/);
      expect(reviewed.has(action), action).toBe(true);
    }
    const checkout = lints.steps.find((s) => s.uses?.startsWith("actions/checkout@"));
    expect(checkout?.with?.["persist-credentials"]).toBe(false);
  });

  test("checks floating stable with the gates that block a push", () => {
    const rust = lints.steps.find((s) => s.uses?.startsWith("dtolnay/rust-toolchain@"));
    expect(rust?.with?.toolchain).toBe("stable");
    const components = String(rust?.with?.components ?? "")
      .split(",")
      .map((part) => part.trim());
    expect(new Set(components)).toEqual(new Set(["clippy", "rustfmt"]));
    expect(commands).toContain("cargo fmt --all -- --check");
    expect(commands).toContain("cargo clippy --locked --all-targets -- -D warnings");
    expect(commands).toContain(
      "cargo clippy --locked --all-targets --features enterprise -- -D warnings",
    );
    expect(commands.some((run) => run.includes("rustc --version"))).toBe(true);
    expect(lints.steps.some((s) => "continue-on-error" in s)).toBe(false);
  });
});

describe("dependency drift", async () => {
  const flow = await workflow("dependency-drift.yml");
  const drift = job(flow, "drift");
  const commands = drift.steps.flatMap((step) => (step.run ? [step.run] : []));

  test("runs daily or by hand and never on untrusted events", () => {
    expect(new Set(Object.keys(flow.on))).toEqual(new Set(["schedule", "workflow_dispatch"]));
    expect(flow.on.schedule).toHaveLength(1);
    const [minute, hour, day, month, weekday] = String(flow.on.schedule?.[0]?.cron).split(" ");
    for (const field of [minute, hour]) expect(field).toMatch(/^\d+$/);
    expect([day, month, weekday]).toEqual(["*", "*", "*"]);
  });

  test("checks both long-lived branches, each to the end", () => {
    expect(drift.strategy?.["fail-fast"]).toBe(false);
    expect(new Set(drift.strategy?.matrix.ref)).toEqual(new Set(["develop", "main"]));
    const checkout = drift.steps.find((s) => s.uses?.startsWith("actions/checkout@"));
    expect(checkout?.with?.ref).toBe("${{ matrix.ref }}");
    expect(checkout?.with?.["persist-credentials"]).toBe(false);
  });

  test("is read-only and uses the reviewed action revisions", async () => {
    expect(flow.permissions).toEqual({ contents: "read" });
    expect(Object.values(drift.permissions ?? {}).every((value) => value === "read")).toBe(true);
    expect(drift["runs-on"]).toBe("ubuntu-26.04");
    const reviewed = new Set(
      Object.values((await workflow()).jobs).flatMap((j) =>
        (j.steps ?? []).flatMap((s) => (s.uses ? [s.uses] : [])),
      ),
    );
    const used = drift.steps.flatMap((s) => (s.uses ? [s.uses] : []));
    expect(used.length).toBeGreaterThan(0);
    for (const action of used) {
      expect(action).toMatch(/^[\w-]+\/[\w-]+@[a-f0-9]{40}$/);
      expect(reviewed.has(action), action).toBe(true);
    }
  });

  test("runs the advisory and freshness gates a push runs, with the same audit tool", async () => {
    expect(commands).toContain("task advisories");
    expect(commands).toContain("task dependencies");
    const install = (await workflow()).jobs.gates?.steps?.find(
      (s) => s.name === "Install workflow and advisory tools",
    );
    const audit = String(install?.run)
      .split("\n")
      .find((line) => line.includes("cargo install cargo-audit"))
      ?.trim();
    expect(audit).toBeDefined();
    expect(commands.some((run) => run.split("\n").some((line) => line.trim() === audit))).toBe(
      true,
    );
    expect(drift.steps.some((s) => "continue-on-error" in s)).toBe(false);
  });
});

describe("runner image", () => {
  // Every Linux job runs on the reviewed Ubuntu image, never on a moving alias:
  // the runner changes only through an edit of these files.
  test("every Linux job and matrix leg names the pinned Ubuntu 26.04 image", async () => {
    const names = [...new Bun.Glob("*.yml").scanSync(resolve(root, ".github/workflows"))].sort();
    expect(names.length).toBeGreaterThan(0);
    const labels: string[] = [];
    for (const name of names) {
      for (const [id, j] of Object.entries((await workflow(name)).jobs)) {
        const legs = j.strategy?.matrix.include ?? [];
        const runner = j["runs-on"];
        if (runner.includes("${{")) {
          for (const leg of legs) labels.push(`${name}/${id}: ${leg.runner}`);
        } else {
          labels.push(`${name}/${id}: ${runner}`);
        }
      }
    }
    const linux = labels.filter((l) => /: ubuntu/.test(l));
    expect(linux.length).toBeGreaterThan(0);
    const off = linux.filter((l) => !/: ubuntu-26\.04(-arm)?$/.test(l));
    expect(off).toEqual([]);
    expect(labels.some((l) => l.endsWith(": ubuntu-26.04-arm"))).toBe(true);
  });
});
