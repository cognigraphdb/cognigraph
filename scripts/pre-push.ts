// Push gate: fail closed unless this clean candidate has reviewed incoming
// work and passes CI. Git runs it through .githooks/pre-push with the remote
// name and URL as arguments and the pushed refs on stdin. Every gate function
// is a property of `gate`, so the exceptional modes and the tests can be
// handed the gate and replace parts of it.
import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { hasVersion } from "./lib/changelog";
import { historyRemoval } from "./lib/history-rewrite";
import { openPrs, verify } from "./lib/incoming";
import { initialPublication } from "./lib/initial-publication";
import {
  compareVersions,
  type Gate,
  loadsToml,
  lockMatches,
  type Update,
  VERSION,
} from "./lib/push-gate";
import { item, type Json, pyEqual, splitlines } from "./lib/pyjson";
import { split } from "./lib/pystd";
import { output, returncode, run } from "./lib/subprocess";

const OID = /^[0-9a-f]{40}$/;
/** The release branch: a release tag may name a commit on it or on the default branch. */
const RELEASE_BRANCH = "refs/heads/main";
const GITHUB =
  /^(?:git@github\.com:|https:\/\/github\.com\/|ssh:\/\/git@github\.com\/)([^/]+\/[^/]+?)(?:\.git)?$/;

type Preflight = {
  repository: string;
  state: Record<string, string>;
  prs: Json[];
  baselines: Set<string>;
};

/** The variable's value, removed from the environment the suites inherit. */
function pop(name: string): string | undefined {
  const value = process.env[name];
  delete process.env[name];
  return value;
}

/**
 * Drop the repository variables git exports to the hook. From a linked
 * worktree GIT_DIR is an absolute path into the shared repository, and the
 * suites run tests that call `git init` and `git commit` in scratch
 * directories: with it inherited they would write to this repository. The
 * gate finds the repository from its own directory without them.
 */
function isolateFromHookRepository(): void {
  for (const name of splitlines(output(gate.ROOT, ["git", "rev-parse", "--local-env-vars"]))) {
    delete process.env[name];
  }
}

function readStdin(): string {
  const text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(readFileSync(0));
  return text.replace(/\r\n?/g, "\n");
}

export const gate: Gate & {
  preflight(remote: string, updates: Update[], head: string): Preflight;
  main(argv: string[], stdin?: string): void;
} = {
  ROOT: resolve(import.meta.dir, ".."),
  ZERO: "0".repeat(40),

  output(...args: string[]): string {
    return output(gate.ROOT, args);
  },

  require(condition: unknown, message: string): void {
    if (!condition) throw new Error(message);
  },

  /** Run one Taskfile suite; a failing command stops it and the push. */
  suite(name: string): void {
    run(gate.ROOT, ["task", name]);
  },

  ancestor(base: string, tip: string): boolean {
    return returncode(gate.ROOT, ["git", "merge-base", "--is-ancestor", base, tip]) === 0;
  },

  versionAt(commit: string): number[] {
    const data: Json = loadsToml(gate.output("git", "show", `${commit}:Cargo.toml`));
    const version = item(item(item(data, "workspace"), "package"), "version");
    gate.require(
      typeof version === "string" && VERSION.test(version),
      "Push gate supports stable product versions; define prerelease policy before using one",
    );
    return (version as string).split(".").map(Number);
  },

  parseUpdates(text: string, head: string): Update[] {
    const updates: Update[] = [];
    for (const line of splitlines(text)) {
      const fields = split(line);
      gate.require(fields.length === 4, "Malformed pre-push ref input");
      const [localRef, localOid, remoteRef, remoteOid] = fields as Update;
      gate.require(OID.test(localOid) && OID.test(remoteOid), "Malformed Git object ID");
      gate.require(localOid !== gate.ZERO, "Ref deletion needs a separate reviewed operation");
      const commit = gate.output("git", "rev-parse", `${localOid}^{commit}`);
      gate.require(
        commit === head,
        "Push only the checked-out HEAD candidate; check out other candidates first",
      );
      gate.require(
        remoteRef.startsWith("refs/heads/") || remoteRef.startsWith("refs/tags/"),
        "Only branch and version-tag refs are supported",
      );
      updates.push([localRef, localOid, remoteRef, remoteOid]);
    }
    return updates;
  },

  githubRepository(remote: string): string {
    const match = GITHUB.exec(gate.output("git", "remote", "get-url", "--push", remote));
    gate.require(
      match !== null,
      "Push gate requires a configured GitHub remote without embedded credentials",
    );
    return (match as RegExpExecArray)[1] as string;
  },

  remoteState(remote: string): Record<string, string> {
    const pairs = splitlines(gate.output("git", "ls-remote", "--refs", remote)).map((line) => {
      const fields = split(line);
      if (fields.length !== 2) {
        throw new Error(
          fields.length < 2
            ? `not enough values to unpack (expected 2, got ${fields.length})`
            : "too many values to unpack (expected 2)",
        );
      }
      return [fields[1], fields[0]] as [string, string];
    });
    return Object.fromEntries(pairs);
  },

  openPrs(repository: string): Json[] {
    return openPrs(repository, (...args) => gate.output(...args));
  },

  verifyIncoming(prs: Json[], head: string): void {
    verify(prs, head, gate.ROOT, (base, tip) => gate.ancestor(base, tip));
  },

  reviewIncoming(mode: string): void {
    run(gate.ROOT, [
      process.execPath,
      join(gate.ROOT, "scripts/check-incoming.ts"),
      "--mode",
      mode,
    ]);
  },

  clean(): void {
    gate.require(
      !gate.output("git", "status", "--porcelain", "--untracked-files=all"),
      "Commit or preserve pending work before push; the checked tree must equal HEAD",
    );
  },

  preflight(remote: string, updates: Update[], head: string): Preflight {
    gate.clean();
    const repository = gate.githubRepository(remote);
    const state = gate.remoteState(remote);
    const defaultBranch = gate.output(
      "gh",
      "api",
      `repos/${repository}`,
      "--jq",
      ".default_branch",
    );
    const defaultRef = `refs/heads/${defaultBranch}`;
    gate.require(
      Object.hasOwn(state, defaultRef),
      "Remote default branch is missing; initial publication needs explicit setup",
    );
    // Fetch commits needed for version/ancestry checks without changing the worktree.
    run(gate.ROOT, ["git", "fetch", "--quiet", "--no-tags", remote, defaultRef]);
    const version = gate.versionAt(head);
    const baselines = new Set([state[defaultRef] as string]);
    for (const [, oid, ref, previous] of updates) {
      gate.require(
        (Object.hasOwn(state, ref) ? state[ref] : gate.ZERO) === previous,
        "Remote ref changed; refresh before pushing",
      );
      if (ref.startsWith("refs/heads/") && previous !== gate.ZERO) {
        run(gate.ROOT, ["git", "fetch", "--quiet", "--no-tags", remote, ref]);
        gate.require(
          gate.ancestor(previous, head),
          "Non-fast-forward branch push is not permitted",
        );
        baselines.add(previous);
      }
      if (ref.startsWith("refs/tags/")) {
        gate.require(
          ref === `refs/tags/v${version.join(".")}`,
          "Tag must match the product version",
        );
        gate.require(
          gate.output("git", "cat-file", "-t", oid) === "tag",
          "Use an annotated release tag",
        );
        gate.require(previous === gate.ZERO || previous === oid, "Do not replace a published tag");
      }
    }
    const branchUpdate = updates.some(([, , ref]) => ref.startsWith("refs/heads/"));
    // A tag-only push publishes a version that is already pushed: no bump.
    for (const base of branchUpdate ? baselines : []) {
      if (base === head) continue;
      gate.require(
        compareVersions(version, gate.versionAt(base)) > 0,
        "Bump the product version above the remote candidate before pushing",
      );
    }
    if (!branchUpdate) {
      const release = defaultRef !== RELEASE_BRANCH && Object.hasOwn(state, RELEASE_BRANCH);
      if (release) run(gate.ROOT, ["git", "fetch", "--quiet", "--no-tags", remote, RELEASE_BRANCH]);
      gate.require(
        gate.ancestor(head, state[defaultRef] as string) ||
          (release && gate.ancestor(head, state[RELEASE_BRANCH] as string)),
        "Tag-only publication must identify an integrated commit",
      );
    }
    const expected = version.join(".");
    gate.require(lockMatches(gate.ROOT, expected), "Refresh workspace versions in Cargo.lock");
    gate.require(
      hasVersion(gate.ROOT, expected),
      "Add a CHANGELOG.md entry for the outgoing product version",
    );
    const prs = gate.openPrs(repository);
    gate.verifyIncoming(prs, head);
    return { repository, state, prs, baselines };
  },

  main(argv: string[], stdin?: string): void {
    isolateFromHookRepository();
    gate.require(argv.length === 2, "Run through git push; expected remote name and URL");
    const [remote, url] = argv as [string, string];
    gate.require(
      splitlines(gate.output("git", "remote")).includes(remote),
      "Use a configured remote name",
    );
    gate.require(
      url === gate.output("git", "remote", "get-url", "--push", remote),
      "Push URL differs from the configured remote",
    );
    const head = gate.output("git", "rev-parse", "HEAD");
    const input = stdin ?? readStdin();
    // Set below for a tag-only push only; a caller cannot set it.
    pop("COGNIGRAPH_RELEASE_TAG");
    const removalManifest = pop("COGNIGRAPH_HISTORY_REMOVAL_MANIFEST");
    const initialManifest = pop("COGNIGRAPH_INITIAL_PUBLICATION_MANIFEST");
    gate.require(
      !(removalManifest && initialManifest),
      "Select only one exceptional publication mode",
    );
    if (initialManifest) {
      initialPublication.run(gate, initialManifest, remote, input, head);
      return;
    }
    if (removalManifest) {
      historyRemoval.run(gate, removalManifest, remote, input, head);
      return;
    }
    const updates = gate.parseUpdates(input, head);
    if (!updates.length) return;
    const { repository, state, prs } = gate.preflight(remote, updates, head);
    gate.reviewIncoming("snapshot");
    // A tag names an already qualified commit, which cannot take a dependency
    // released since: its suites skip the freshness gate, not the advisories.
    if (updates.every(([, , ref]) => ref.startsWith("refs/tags/"))) {
      process.env.COGNIGRAPH_RELEASE_TAG = "1";
    }
    try {
      gate.suite("ci");
      gate.suite("docker");
    } finally {
      delete process.env.COGNIGRAPH_RELEASE_TAG;
    }
    gate.clean();
    gate.require(
      gate.output("git", "rev-parse", "HEAD") === head,
      "HEAD changed during verification",
    );
    gate.require(
      pyEqual(gate.remoteState(remote), state),
      "Remote refs changed during verification; review incoming work again",
    );
    gate.require(
      pyEqual(gate.openPrs(repository), prs),
      "Incoming PRs changed during verification; review them again",
    );
    gate.reviewIncoming("compare");
    console.log(`PASS pre-push: ${head}, ${prs.length} open PRs accounted for`);
  },
};

if (import.meta.main) {
  try {
    gate.main(process.argv.slice(2));
  } catch (error) {
    await Bun.write(
      Bun.stderr,
      `Push blocked: ${error instanceof Error ? error.message : error}\n`,
    );
    process.exit(1);
  }
}
