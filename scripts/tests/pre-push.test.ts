// The push gate against a real candidate checkout and bare remote: version,
// lock, changelog, incoming PRs, tags, the stdin ref list and the order of the
// qualification steps. Each case names the rule it holds.
import { afterEach, beforeEach, describe, expect, mock, spyOn, test } from "bun:test";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { CalledProcessError } from "../lib/subprocess";
import { gate } from "../pre-push";
import { Checkout, ZERO } from "./push-helpers";

let box: Checkout;
let base: string;
let head: string;
const realRoot = gate.ROOT;
const realOutput = gate.output;
let prs: ReturnType<typeof spyOn>;
let review: ReturnType<typeof spyOn>;

beforeEach(() => {
  box = new Checkout();
  box.writeVersion("1.0.0");
  base = box.commit("baseline");
  box.git("push", "-q", "origin", "main");
  box.writeVersion("1.0.1");
  head = box.commit("candidate");
  gate.ROOT = box.root;
  spyOn(gate, "output").mockImplementation((...args: string[]) =>
    args[0] === "gh" && args[1] === "api" ? "main" : realOutput(...args),
  );
  spyOn(gate, "githubRepository").mockReturnValue("owner/repo");
  prs = spyOn(gate, "openPrs").mockReturnValue([]);
  review = spyOn(gate, "reviewIncoming").mockImplementation(() => {});
});

afterEach(() => {
  mock.restore();
  gate.ROOT = realRoot;
  box.remove();
});

const row = () => `refs/heads/main ${head} refs/heads/main ${base}\n`;
const updates = () => gate.parseUpdates(row(), head);
const preflight = () => gate.preflight("origin", updates(), head);
const recommit = (message: string) => {
  head = box.commit(message);
};
const main = () => gate.main(["origin", box.remote], row());

describe("preflight", () => {
  test("a clean, versioned candidate passes against a real remote", () => {
    const result = preflight();
    expect(result.repository).toBe("owner/repo");
    expect(result.state["refs/heads/main"]).toBe(base);
    expect([...result.baselines]).toEqual([base]);
  });

  test("an untracked file blocks", () => {
    box.write("untracked.txt", "synthetic");
    expect(preflight).toThrow("Commit or preserve pending work before push");
  });

  test("an unchanged version blocks", () => {
    box.writeVersion("1.0.0");
    recommit("missing bump");
    expect(preflight).toThrow("Bump the product version above the remote candidate");
  });

  test("a lower version blocks; versions compare as numbers, not text", () => {
    box.writeVersion("0.9.9");
    recommit("lower");
    expect(preflight).toThrow("Bump the product version");
    box.writeVersion("1.0.10");
    recommit("ten is above one");
    expect(preflight).not.toThrow();
  });

  test("a stale lock and a missing changelog section block", () => {
    box.write("Cargo.lock", '[[package]]\nname="cognigraph-core"\nversion="1.0.0"\n');
    recommit("stale lock");
    expect(preflight).toThrow("Refresh workspace versions in Cargo.lock");
    box.writeVersion("1.0.1");
    box.write("CHANGELOG.md", "# Changelog\n\n## v1.0.0 - 2026-01-01\n\n- Earlier.\n");
    recommit("missing record");
    expect(preflight).toThrow("Add a CHANGELOG.md entry for the outgoing product version");
  });

  test("a lock with no workspace package, or a sourced one only, blocks", () => {
    box.write(
      "Cargo.lock",
      '[[package]]\nname = "cognigraph-core"\nversion = "1.0.0"\nsource = "registry+x"\n',
    );
    recommit("sourced only");
    expect(preflight).toThrow("Cargo.lock");
  });

  test("a prerelease or non-string version is refused", () => {
    box.write("Cargo.toml", '[workspace.package]\nversion = "1.0.1-rc.1"\n');
    recommit("prerelease");
    expect(preflight).toThrow("Push gate supports stable product versions");
    box.write("Cargo.toml", "[workspace.package]\nversion = 2\n");
    recommit("number");
    expect(preflight).toThrow("Push gate supports stable product versions");
    box.write("Cargo.toml", '[workspace.package]\nversion = "01.0.1"\n');
    recommit("leading zero");
    expect(preflight).toThrow("Push gate supports stable product versions");
  });

  test("a Cargo.toml with a byte order mark is refused, as tomllib refuses it", () => {
    box.write(
      "Cargo.toml",
      `${String.fromCharCode(0xfeff)}[workspace.package]\nversion = "1.0.1"\n`,
    );
    recommit("bom");
    expect(preflight).toThrow("Invalid statement (at line 1, column 1)");
  });

  test("a missing Cargo.lock is Python's FileNotFoundError text", () => {
    box.git("rm", "-q", "Cargo.lock");
    recommit("no lock");
    expect(preflight).toThrow(`[Errno 2] No such file or directory: '${box.root}/Cargo.lock'`);
  });

  test("a Cargo.toml without workspace.package is a KeyError", () => {
    box.write("Cargo.toml", '[package]\nversion = "1.0.1"\n');
    recommit("no workspace");
    expect(preflight).toThrow("'workspace'");
  });

  test("an unreviewed PR blocks; a disposition at its exact head admits it", () => {
    box.git("checkout", "-qb", "incoming", base);
    box.git("commit", "--allow-empty", "-qm", "incoming");
    const incoming = box.git("rev-parse", "HEAD");
    box.git("checkout", "-q", "main");
    prs.mockReturnValue([[7, incoming, "main"]]);
    expect(preflight).toThrow(
      `PR #7 is not integrated or explicitly dispositioned at head ${incoming}`,
    );
    box.write(
      "scripts/policies/pr-dispositions.json",
      JSON.stringify([
        {
          number: 7,
          head: incoming,
          disposition: "deferred",
          reason: "Synthetic test",
          decision: "Synthetic operator decision",
        },
      ]),
    );
    recommit("review decision");
    expect(preflight).not.toThrow();
    prs.mockReturnValue([[7, "f".repeat(40), "main"]]);
    expect(preflight).toThrow("PR #7");
  });

  test("an integrated PR needs no disposition", () => {
    prs.mockReturnValue([[7, base, "main"]]);
    expect(preflight).not.toThrow();
  });

  test("a PR API failure blocks with its own error", () => {
    prs.mockImplementation(() => {
      throw new CalledProcessError(["gh"], 1);
    });
    expect(preflight).toThrow(CalledProcessError);
  });

  test("a remote ref that moved since git computed the push blocks", () => {
    const moved = gate.parseUpdates(`refs/heads/main ${head} refs/heads/main ${head}\n`, head);
    expect(() => gate.preflight("origin", moved, head)).toThrow(
      "Remote ref changed; refresh before pushing",
    );
  });

  test("a new branch is compared with the default branch only", () => {
    const fresh = gate.parseUpdates(`refs/heads/main ${head} refs/heads/feature ${ZERO}\n`, head);
    expect([...gate.preflight("origin", fresh, head).baselines]).toEqual([base]);
  });

  test("a non-fast-forward branch push blocks", () => {
    box.git("checkout", "-qb", "side", base);
    box.git("commit", "--allow-empty", "-qm", "side");
    box.git("push", "-q", "origin", "side");
    const side = box.git("rev-parse", "HEAD");
    box.git("checkout", "-q", "main");
    const update = gate.parseUpdates(`refs/heads/main ${head} refs/heads/side ${side}\n`, head);
    expect(() => gate.preflight("origin", update, head)).toThrow(
      "Non-fast-forward branch push is not permitted",
    );
  });

  test("a missing remote default branch blocks", () => {
    spyOn(gate, "output").mockImplementation((...args: string[]) =>
      args[0] === "gh" && args[1] === "api" ? "trunk" : realOutput(...args),
    );
    expect(preflight).toThrow("Remote default branch is missing");
  });

  test("the default branch is asked of GitHub with the repository name", () => {
    preflight();
    const calls = (gate.output as unknown as ReturnType<typeof spyOn>).mock.calls;
    expect(calls).toContainEqual(["gh", "api", "repos/owner/repo", "--jq", ".default_branch"]);
  });
});

describe("baselines", () => {
  test("the remote default tip is fetched before its version is read", () => {
    const other = `${box.temp}/other`;
    Bun.spawnSync(["git", "clone", "-q", box.remote, other]);
    Bun.spawnSync(
      [
        "git",
        "-c",
        "user.name=Q",
        "-c",
        "user.email=q@example.invalid",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "remote only",
      ],
      { cwd: other },
    );
    Bun.spawnSync(["git", "push", "-q", "origin", "main"], { cwd: other });
    const fresh = gate.parseUpdates(`refs/heads/main ${head} refs/heads/feature ${ZERO}\n`, head);
    expect(() => gate.preflight("origin", fresh, head)).not.toThrow();
  });

  test("an updated branch's own tip is a baseline too", () => {
    box.git("checkout", "-qb", "side", base);
    box.writeVersion("1.0.5");
    box.commit("side at 1.0.5");
    box.git("push", "-q", "origin", "side");
    const side = box.git("rev-parse", "HEAD");
    box.writeVersion("1.0.3");
    head = box.commit("below the side branch");
    const update = gate.parseUpdates(`refs/heads/side ${head} refs/heads/side ${side}\n`, head);
    expect(() => gate.preflight("origin", update, head)).toThrow("Bump the product version");
    box.writeVersion("1.0.6");
    head = box.commit("above it");
    const again = gate.parseUpdates(`refs/heads/side ${head} refs/heads/side ${side}\n`, head);
    expect([...gate.preflight("origin", again, head).baselines].sort()).toEqual(
      [base, side].sort(),
    );
  });
});

describe("tags", () => {
  test("a published tag cannot be replaced", () => {
    box.git("tag", "-a", "v1.0.1", "-m", "first");
    const first = box.git("rev-parse", "v1.0.1");
    box.git("push", "-q", "origin", "main", "v1.0.1");
    box.git("tag", "-d", "v1.0.1");
    box.git("tag", "-a", "v1.0.1", "-m", "second");
    const second = box.git("rev-parse", "v1.0.1");
    const replace = gate.parseUpdates(
      `refs/tags/v1.0.1 ${second} refs/tags/v1.0.1 ${first}\n`,
      head,
    );
    expect(() => gate.preflight("origin", replace, head)).toThrow("Do not replace a published tag");
  });

  test("an annotated tag must match the version", () => {
    box.git("tag", "-a", "v9.0.0", "-m", "Synthetic wrong tag");
    const oid = box.git("rev-parse", "v9.0.0");
    const all = [
      ...updates(),
      ...gate.parseUpdates(`refs/tags/v9.0.0 ${oid} refs/tags/v9.0.0 ${ZERO}`, head),
    ];
    expect(() => gate.preflight("origin", all, head)).toThrow("Tag must match the product version");
  });

  test("a lightweight tag is refused", () => {
    box.git("tag", "v1.0.1");
    const all = [
      ...updates(),
      ...gate.parseUpdates(`refs/tags/v1.0.1 ${head} refs/tags/v1.0.1 ${ZERO}`, head),
    ];
    expect(() => gate.preflight("origin", all, head)).toThrow("Use an annotated release tag");
  });

  test("a matching annotated tag with the branch passes", () => {
    box.git("tag", "-a", "v1.0.1", "-m", "Synthetic release");
    const oid = box.git("rev-parse", "v1.0.1");
    const all = [
      ...updates(),
      ...gate.parseUpdates(`refs/tags/v1.0.1 ${oid} refs/tags/v1.0.1 ${ZERO}`, head),
    ];
    expect(() => gate.preflight("origin", all, head)).not.toThrow();
  });

  test("a tag-only push must name an integrated commit", () => {
    box.git("tag", "-a", "v1.0.1", "-m", "Synthetic release");
    const oid = box.git("rev-parse", "v1.0.1");
    const tagOnly = gate.parseUpdates(`refs/tags/v1.0.1 ${oid} refs/tags/v1.0.1 ${ZERO}`, head);
    expect(() => gate.preflight("origin", tagOnly, head)).toThrow(
      "Tag-only publication must identify an integrated commit",
    );
    box.git("push", "-q", "origin", "main");
    expect(() => gate.preflight("origin", tagOnly, head)).not.toThrow();
  });

  // A release tag names a version that is already pushed, so it needs no bump
  // above the remote branches; it must still name a commit on the integration
  // (default) branch or on the release branch `main`.
  const tagOnly = (version: string) => {
    box.git("tag", "-a", `v${version}`, "-m", "Synthetic release");
    const oid = box.git("rev-parse", `v${version}`);
    return gate.parseUpdates(`refs/tags/v${version} ${oid} refs/tags/v${version} ${ZERO}`, head);
  };
  const defaultBranch = (name: string) =>
    (gate.output as unknown as ReturnType<typeof spyOn>).mockImplementation((...args: string[]) =>
      args[0] === "gh" && args[1] === "api" ? name : realOutput(...args),
    );

  test("a tag-only push of an earlier integrated version needs no bump", () => {
    box.git("push", "-q", "origin", "main");
    const released = head;
    box.writeVersion("1.0.2");
    recommit("next version");
    box.git("push", "-q", "origin", "main");
    box.git("checkout", "-q", "--detach", released);
    head = released;
    expect(() => gate.preflight("origin", tagOnly("1.0.1"), head)).not.toThrow();
  });

  test("a tag-only push may name main's promotion merge when develop is the default", () => {
    defaultBranch("develop");
    box.git("push", "-q", "origin", `${head}:refs/heads/develop`);
    box.git("checkout", "-q", "-b", "promote", base);
    box.git("merge", "-q", "--no-ff", "-m", "Release 1.0.1", head);
    head = box.git("rev-parse", "HEAD");
    box.git("push", "-q", "origin", `${head}:refs/heads/main`);
    expect(() => gate.preflight("origin", tagOnly("1.0.1"), head)).not.toThrow();
  });

  test("a tag-only push of a commit only on a topic branch is refused", () => {
    defaultBranch("develop");
    box.git("push", "-q", "origin", `${base}:refs/heads/develop`);
    box.git("push", "-q", "origin", `${head}:refs/heads/topic`);
    expect(() => gate.preflight("origin", tagOnly("1.0.1"), head)).toThrow(
      "Tag-only publication must identify an integrated commit",
    );
  });

  test("a tag pushed with its branch still needs the bump", () => {
    box.git("push", "-q", "origin", "main");
    const pushed = head;
    box.git("commit", "--allow-empty", "-qm", "same version");
    head = box.git("rev-parse", "HEAD");
    const branch = gate.parseUpdates(`refs/heads/main ${head} refs/heads/main ${pushed}\n`, head);
    const all = [...branch, ...tagOnly("1.0.1")];
    expect(() => gate.preflight("origin", all, head)).toThrow("Bump the product version");
  });
});

describe("parseUpdates", () => {
  test("another commit and a deletion are refused", () => {
    expect(() => gate.parseUpdates(`refs/heads/old ${base} refs/heads/old ${ZERO}`, head)).toThrow(
      "Push only the checked-out HEAD candidate",
    );
    expect(() => gate.parseUpdates(`(delete) ${ZERO} refs/heads/old ${base}`, head)).toThrow(
      "Ref deletion needs a separate reviewed operation",
    );
  });

  test("malformed rows and object IDs are refused", () => {
    expect(() => gate.parseUpdates("refs/heads/main abc", head)).toThrow(
      "Malformed pre-push ref input",
    );
    expect(() => gate.parseUpdates(`a ${head} b ${head} extra`, head)).toThrow(
      "Malformed pre-push ref input",
    );
    expect(() => gate.parseUpdates(`a ${head.toUpperCase()} b ${ZERO}`, head)).toThrow(
      "Malformed Git object ID",
    );
    expect(() => gate.parseUpdates(`a ${head}0 b ${ZERO}`, head)).toThrow(
      "Malformed Git object ID",
    );
  });

  test("only branches and tags may be pushed", () => {
    expect(() => gate.parseUpdates(`HEAD ${head} refs/notes/x ${ZERO}`, head)).toThrow(
      "Only branch and version-tag refs are supported",
    );
  });

  test("an empty input is no update; blank lines are malformed", () => {
    expect(gate.parseUpdates("", head)).toEqual([]);
    expect(() => gate.parseUpdates(`\n${row()}`, head)).toThrow("Malformed pre-push ref input");
  });

  test("Unicode whitespace separates fields as str.split() does", () => {
    const parsed = gate.parseUpdates(`refs/heads/main ${head}\trefs/heads/main  ${base}\r\n`, head);
    expect(parsed).toEqual([["refs/heads/main", head, "refs/heads/main", base]]);
  });

  test("an annotated tag object resolves to its commit", () => {
    box.git("tag", "-a", "v1.0.1", "-m", "Synthetic release");
    const oid = box.git("rev-parse", "v1.0.1");
    expect(
      gate.parseUpdates(`refs/tags/v1.0.1 ${oid} refs/tags/v1.0.1 ${ZERO}`, head),
    ).toHaveLength(1);
  });
});

describe("main", () => {
  test("the remote name and URL are checked before anything else", () => {
    expect(() => gate.main(["origin"], row())).toThrow(
      "Run through git push; expected remote name and URL",
    );
    expect(() => gate.main(["upstream", box.remote], row())).toThrow(
      "Use a configured remote name",
    );
    expect(() => gate.main(["origin", `${box.remote}/`], row())).toThrow(
      "Push URL differs from the configured remote",
    );
  });

  test("git's repository variables do not reach the suites; other variables do", () => {
    // Git exports these to the hook. From a linked worktree GIT_DIR is an
    // absolute path into the shared repository, so a suite's own `git init`
    // and `git commit` in a scratch directory would write to the real one.
    const hook = {
      GIT_DIR: join(box.root, ".git"),
      GIT_WORK_TREE: box.root,
      GIT_INDEX_FILE: join(box.root, ".git", "index"),
      GIT_COMMON_DIR: join(box.root, ".git"),
      GIT_OBJECT_DIRECTORY: join(box.root, ".git", "objects"),
      GIT_PREFIX: "scripts/",
    };
    const kept = { GIT_SSH_COMMAND: "ssh -o ServerAliveInterval=30", GIT_TERMINAL_PROMPT: "0" };
    const seen: Record<string, string | undefined>[] = [];
    spyOn(gate, "suite").mockImplementation(() => {
      seen.push({ ...process.env });
    });
    spyOn(gate, "clean").mockImplementation(() => {});
    Object.assign(process.env, hook, kept);
    try {
      main();
    } finally {
      for (const name of [...Object.keys(hook), ...Object.keys(kept)]) delete process.env[name];
    }
    expect(seen).toHaveLength(2);
    for (const env of seen) {
      for (const name of Object.keys(hook)) expect(env[name]).toBeUndefined();
      expect(env.GIT_SSH_COMMAND).toBe(kept.GIT_SSH_COMMAND);
      expect(env.GIT_TERMINAL_PROMPT).toBe("0");
    }
  });

  // A tag names a commit that was already qualified; a dependency released
  // since cannot be taken into it, so its suites skip the freshness gate. A
  // caller cannot set the variable to skip the gate on a branch push.
  test("a tag-only push runs the suites without the freshness gate; a branch push keeps it", () => {
    const seen: (string | undefined)[] = [];
    spyOn(gate, "suite").mockImplementation(() => {
      seen.push(process.env.COGNIGRAPH_RELEASE_TAG);
    });
    spyOn(console, "log").mockImplementation(() => {});
    process.env.COGNIGRAPH_RELEASE_TAG = "1";
    main();
    expect(seen).toEqual([undefined, undefined]);
    expect(process.env.COGNIGRAPH_RELEASE_TAG).toBeUndefined();
    box.git("push", "-q", "origin", "main");
    box.git("tag", "-a", "v1.0.1", "-m", "Synthetic release");
    const oid = box.git("rev-parse", "v1.0.1");
    seen.length = 0;
    gate.main(["origin", box.remote], `refs/tags/v1.0.1 ${oid} refs/tags/v1.0.1 ${ZERO}\n`);
    expect(seen).toEqual(["1", "1"]);
    expect(process.env.COGNIGRAPH_RELEASE_TAG).toBeUndefined();
  });

  test("no updates means nothing to check", () => {
    const suite = spyOn(gate, "suite").mockImplementation(() => {});
    gate.main(["origin", box.remote], "");
    expect(suite).not.toHaveBeenCalled();
    expect(review).not.toHaveBeenCalled();
  });

  test("a late PR change and a remote change during CI block", () => {
    spyOn(gate, "suite").mockImplementation(() => {});
    prs.mockReturnValueOnce([]).mockReturnValueOnce([[9, "f".repeat(40), "main"]]);
    expect(main).toThrow("Incoming PRs changed during verification; review them again");
    const state = gate.remoteState("origin");
    prs.mockReturnValue([]);
    spyOn(gate, "remoteState")
      .mockReturnValueOnce(state)
      .mockReturnValueOnce({ ...state, "refs/heads/new": head });
    expect(main).toThrow("Remote refs changed during verification");
  });

  test("a remote change seen through the real remote blocks", () => {
    spyOn(gate, "suite").mockImplementation((name: string) => {
      if (name === "docker") box.git("push", "-q", "origin", `${head}:refs/heads/late`);
    });
    expect(main).toThrow("Remote refs changed during verification");
  });

  test("the review brackets qualification, and its failure stops the suites", () => {
    const suite = spyOn(gate, "suite").mockImplementation(() => {});
    const log = spyOn(console, "log").mockImplementation(() => {});
    main();
    expect(suite.mock.calls.map((call) => call[0])).toEqual(["ci", "docker"]);
    expect(review.mock.calls.map((call: unknown[]) => call[0])).toEqual(["snapshot", "compare"]);
    expect(log).toHaveBeenCalledWith(`PASS pre-push: ${head}, 0 open PRs accounted for`);
    suite.mockClear();
    review.mockImplementation(() => {
      throw new Error("review unavailable");
    });
    expect(main).toThrow("review unavailable");
    expect(suite).not.toHaveBeenCalled();
  });

  test("a tree dirtied by the suites blocks", () => {
    spyOn(gate, "suite").mockImplementation(() => writeFileSync(join(box.root, "left.txt"), "x"));
    expect(main).toThrow("Commit or preserve pending work before push");
  });

  test("a HEAD that moved during the suites blocks", () => {
    spyOn(gate, "suite").mockImplementation((name: string) => {
      if (name === "docker") box.git("commit", "--allow-empty", "-qm", "moved");
    });
    expect(main).toThrow("HEAD changed during verification");
  });

  test("both exceptional modes at once are refused, and both variables are cleared", () => {
    process.env.COGNIGRAPH_HISTORY_REMOVAL_MANIFEST = "a.json";
    process.env.COGNIGRAPH_INITIAL_PUBLICATION_MANIFEST = "b.json";
    expect(main).toThrow("Select only one exceptional publication mode");
    expect(process.env.COGNIGRAPH_HISTORY_REMOVAL_MANIFEST).toBeUndefined();
    expect(process.env.COGNIGRAPH_INITIAL_PUBLICATION_MANIFEST).toBeUndefined();
  });

  test("an empty mode variable is no mode", () => {
    process.env.COGNIGRAPH_HISTORY_REMOVAL_MANIFEST = "";
    const suite = spyOn(gate, "suite").mockImplementation(() => {});
    spyOn(console, "log").mockImplementation(() => {});
    main();
    expect(suite).toHaveBeenCalledTimes(2);
    expect(process.env.COGNIGRAPH_HISTORY_REMOVAL_MANIFEST).toBeUndefined();
  });
});

describe("child commands", () => {
  const savedPath = process.env.PATH;
  afterEach(() => {
    process.env.PATH = savedPath;
  });

  test("the incoming review runs this checkout's check-incoming.ts with the mode", () => {
    mock.restore();
    gate.ROOT = box.root;
    box.write(
      "scripts/check-incoming.ts",
      `require("node:fs").appendFileSync(${JSON.stringify(`${box.temp}/review.log`)}, process.argv.slice(2).join(" ") + "\\n");
if (process.argv.includes("compare")) process.exit(4);\n`,
    );
    gate.reviewIncoming("snapshot");
    expect(() => gate.reviewIncoming("compare")).toThrow("returned non-zero exit status 4.");
    expect(require("node:fs").readFileSync(`${box.temp}/review.log`, "utf8")).toBe(
      "--mode snapshot\n--mode compare\n",
    );
  });

  test("a suite is `task <name>` in the checkout, and its failure stops the push", () => {
    mock.restore();
    gate.ROOT = box.root;
    const bin = `${box.temp}/bin`;
    require("node:fs").mkdirSync(bin);
    writeFileSync(
      `${bin}/task`,
      `#!/bin/sh\npwd > "${box.temp}/task.log"\necho "$@" >> "${box.temp}/task.log"\n[ "$1" = ci ]\n`,
      { mode: 0o755 },
    );
    process.env.PATH = `${bin}:${savedPath}`;
    gate.suite("ci");
    expect(require("node:fs").readFileSync(`${box.temp}/task.log`, "utf8")).toBe(
      `${box.root}\nci\n`,
    );
    expect(() => gate.suite("docker")).toThrow(
      "Command '['task', 'docker']' returned non-zero exit status 1.",
    );
  });
});

describe("helpers", () => {
  test("remoteState maps ref names to object IDs", () => {
    expect(gate.remoteState("origin")).toEqual({ "refs/heads/main": base });
  });

  test("githubRepository accepts the three GitHub forms only", () => {
    mock.restore();
    gate.ROOT = box.root;
    const cases: [string, string | null][] = [
      ["git@github.com:owner/repo.git", "owner/repo"],
      ["https://github.com/owner/repo", "owner/repo"],
      ["ssh://git@github.com/owner/repo.git", "owner/repo"],
      ["https://token@github.com/owner/repo.git", null],
      ["https://github.com/owner/repo/extra", null],
      ["https://example.com/owner/repo.git", null],
    ];
    for (const [url, expected] of cases) {
      box.git("remote", "set-url", "--push", "origin", url);
      if (expected) expect(gate.githubRepository("origin")).toBe(expected);
      else expect(() => gate.githubRepository("origin")).toThrow("without embedded credentials");
    }
  });

  test("versionAt reads the committed Cargo.toml, not the working tree", () => {
    box.writeVersion("7.0.0");
    expect(gate.versionAt(head)).toEqual([1, 0, 1]);
  });
});
