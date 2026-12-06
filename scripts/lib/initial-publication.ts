// Publish a reviewed root snapshot to an explicitly identified empty
// repository. The push gate dispatches here only with
// COGNIGRAPH_INITIAL_PUBLICATION_MANIFEST set.
import { readFileSync } from "node:fs";
import { hasVersion } from "./changelog";
import {
  bytesEqual,
  compareVersions,
  type Gate,
  loadsBytes,
  lockMatches,
  VERSION,
} from "./push-gate";
import { get, item, type Json, parseTyped, pyEqual } from "./pyjson";
import { isRelativeTo, onPath, purePath, realpath } from "./pystd";

/** type(value) is int: an integer from JSON (a float is a PyFloat), not a bool. */
const isInt = (value: Json) => typeof value === "number" || typeof value === "bigint";

export const initialPublication = {
  run(gate: Gate, filename: string, remote: string, stdin: string, head: string): void {
    gate.require(
      filename.startsWith("/") && !isRelativeTo(realpath(filename), realpath(gate.ROOT)),
      "Keep the initial-publication manifest outside the checkout",
    );
    const read = () => onPath(purePath(filename), () => readFileSync(filename));
    const raw = read();
    const manifest = loadsBytes(raw);
    gate.require(
      pyEqual(get(manifest, "operation"), "initial-publication") &&
        pyEqual(get(manifest, "candidate"), head),
      "Initial-publication manifest does not identify this candidate",
    );
    const updates = gate.parseUpdates(stdin, head);
    const [only] = updates;
    gate.require(
      updates.length === 1 &&
        only?.[1] === head &&
        only[2] === "refs/heads/main" &&
        only[3] === gate.ZERO,
      "Initial publication permits only creation of main at the reviewed root commit",
    );
    gate.clean();
    gate.require(
      gate.output("git", "rev-list", "--count", head) === "1",
      "Initial publication requires exactly one root commit with no inherited history",
    );
    const repository = gate.githubRepository(remote);
    gate.require(
      pyEqual(repository, get(manifest, "repository")),
      "Manifest names another repository",
    );

    const destination = () => {
      const metadata = parseTyped(gate.output("gh", "api", `repos/${repository}`));
      gate.require(
        isInt(get(manifest, "repository_id")) &&
          pyEqual(item(metadata, "id"), item(manifest, "repository_id")),
        "Repository identity changed; review the destination again",
      );
      gate.require(
        typeof get(manifest, "private") === "boolean" &&
          pyEqual(item(metadata, "private"), item(manifest, "private")),
        "Repository visibility changed; review distribution scope again",
      );
      gate.require(
        !Object.keys(gate.remoteState(remote)).length,
        "Initial-publication destination must be empty",
      );
      gate.require(
        !gate.openPrs(repository).length,
        "Process incoming PRs before initial publication",
      );
    };

    destination();
    const previous = get(manifest, "previous_version", "");
    gate.require(
      typeof previous === "string" && VERSION.test(previous),
      "Record the previously published stable product version",
    );
    const version = gate.versionAt(head);
    gate.require(
      compareVersions(version, (previous as string).split(".").map(Number)) > 0,
      "Bump the product version above the previously published snapshot",
    );
    const expected = version.join(".");
    gate.require(lockMatches(gate.ROOT, expected), "Refresh Cargo.lock versions");
    gate.require(hasVersion(gate.ROOT, expected), "Missing initial release record in CHANGELOG.md");
    for (const suite of ["ci", "docker"]) gate.suite(suite);
    gate.clean();
    gate.require(
      gate.output("git", "rev-parse", "HEAD") === head,
      "Candidate changed during verification",
    );
    gate.require(
      bytesEqual(read(), raw),
      "Initial-publication manifest changed during verification",
    );
    destination();
    console.log(`PASS initial-publication gate: ${head}, one root commit, empty ${repository}`);
  },
};
