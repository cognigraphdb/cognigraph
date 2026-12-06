// The explicit, manifest-bound data-removal push: the whole reviewed
// transaction or nothing. Ordinary pushes never come here; the push gate
// dispatches to it only with COGNIGRAPH_HISTORY_REMOVAL_MANIFEST set.
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { hasVersion } from "./changelog";
import {
  b64decode,
  bytesEqual,
  compareVersions,
  type Gate,
  loadsBytes,
  loadsToml,
  lockMatches,
  pyIntText,
} from "./push-gate";
import { get, item, type Json, parseTyped, pyEqual, splitlines } from "./pyjson";
import { isRelativeTo, onPath, purePath, realpath, split } from "./pystd";

const OID = /^[0-9a-f]{40}$/;
const ZERO = "0".repeat(40);

/** What `for row in value` walks: list items, dict keys, characters. */
function iterate(value: Json): Json[] {
  if (Array.isArray(value)) return value;
  if (typeof value === "string") return [...value];
  if (value !== null && typeof value === "object") return Object.keys(value);
  throw new TypeError("object is not iterable");
}

function text(value: Json): string {
  if (typeof value !== "string") throw new TypeError("expected a str");
  return value;
}

function sameMap(a: Map<string, [string, string]>, b: Map<string, [string, string]>): boolean {
  return (
    a.size === b.size &&
    [...a].every(([key, [old, now]]) => {
      const other = b.get(key);
      return other !== undefined && other[0] === old && other[1] === now;
    })
  );
}

export const historyRemoval = {
  /** Validate the entire transaction, not a subset selected by the push command. */
  transaction(manifest: Json, stdin: string, head: string): Map<string, [string, string]> {
    if (
      !pyEqual(get(manifest, "operation"), "remove-private-material") ||
      !pyEqual(get(manifest, "candidate"), head)
    ) {
      throw new Error("History-removal manifest does not identify this candidate");
    }
    const expected = new Map<string, [string, string]>();
    for (const row of iterate(get(manifest, "updates", []))) {
      const [ref, old, now] = ["ref", "old", "new"].map((key) => get(row, key, ""));
      const refText = text(ref);
      if (
        !(refText.startsWith("refs/heads/") || refText.startsWith("refs/tags/")) ||
        expected.has(refText) ||
        !OID.test(text(old)) ||
        !OID.test(text(now)) ||
        old === ZERO ||
        now === ZERO ||
        old === now
      ) {
        throw new Error("Invalid history-removal ref update");
      }
      expected.set(refText, [old, now]);
    }
    const actual = new Map<string, [string, string]>();
    for (const line of splitlines(stdin)) {
      const fields = split(line);
      if (fields.length !== 4) throw new Error("Malformed history-removal push input");
      const [, now, ref, old] = fields as [string, string, string, string];
      if (actual.has(ref)) throw new Error("Duplicate outgoing ref");
      actual.set(ref, [old, now]);
    }
    if (!expected.size || !sameMap(actual, expected)) {
      throw new Error("Push must exactly match the reviewed history-removal transaction");
    }
    if ((expected.get("refs/heads/main") ?? ["", ""])[1] !== head) {
      throw new Error("History removal must publish the checked main candidate");
    }
    return expected;
  },

  /** The removal receipt: outside the checkout, unchanged, covering every tip, clean. */
  receipt(manifest: Json, updates: Map<string, [string, string]>, root: string): Uint8Array {
    const path = text(item(manifest, "receipt_path"));
    if (!path.startsWith("/") || isRelativeTo(realpath(path), realpath(root))) {
      throw new Error("Keep the sensitive removal receipt outside the checkout");
    }
    const raw = onPath(purePath(path), () => readFileSync(path));
    if (
      !pyEqual(createHash("sha256").update(raw).digest("hex"), item(manifest, "receipt_sha256"))
    ) {
      throw new Error("Removal receipt changed");
    }
    const audit = loadsBytes(raw);
    const expected = Object.fromEntries([...updates].map(([ref, [, now]]) => [ref, now]));
    if (!pyEqual(get(audit, "published_tips"), expected) || get(audit, "passed") !== true) {
      throw new Error("Removal receipt does not cover every outgoing tip");
    }
    if (
      !pyEqual(get(audit, "remaining_matches"), 0) ||
      !pyEqual(get(audit, "unexpected_tree_changes"), 0)
    ) {
      throw new Error("History-removal scan has unresolved findings");
    }
    return raw;
  },

  run(gate: Gate, filename: string, remote: string, stdin: string, head: string): void {
    gate.require(
      filename.startsWith("/") && !isRelativeTo(realpath(filename), gate.ROOT),
      "Use an absolute, out-of-repository history-removal manifest",
    );
    const read = () => onPath(purePath(filename), () => readFileSync(filename));
    const raw = read();
    const manifest = loadsBytes(raw);
    const updates = historyRemoval.transaction(manifest, stdin, head);
    const auditRaw = historyRemoval.receipt(manifest, updates, gate.ROOT);
    gate.clean();
    const repository = gate.githubRepository(remote);
    gate.require(
      pyEqual(repository, get(manifest, "repository")),
      "Removal manifest names another repository",
    );
    const state = gate.remoteState(remote);
    const expectedState = item(manifest, "remote_state");
    gate.require(pyEqual(state, expectedState), "Remote refs changed since the removal audit");
    for (const [ref, [old, now]] of updates) {
      gate.require(pyEqual(get(state, ref), old), "Remote ref differs from its removal lease");
      gate.output("git", "rev-parse", `${now}^{commit}`);
    }
    // Read the published version without importing contaminated history into this clone.
    const content = parseTyped(
      gate.output(
        "gh",
        "api",
        `repos/${repository}/contents/Cargo.toml?ref=${item(state, "refs/heads/main")}`,
      ),
    );
    const toml: Json = loadsToml(
      new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(
        b64decode(text(item(content, "content"))),
      ),
    );
    const previous = text(item(item(item(toml, "workspace"), "package"), "version"));
    const version = gate.versionAt(head);
    gate.require(
      compareVersions(version, previous.split(".").map(pyIntText)) > 0,
      "Bump the cleanup candidate version",
    );
    const expectedVersion = version.join(".");
    gate.require(lockMatches(gate.ROOT, expectedVersion), "Refresh Cargo.lock versions");
    gate.require(
      hasVersion(gate.ROOT, expectedVersion),
      "Missing cleanup release record in CHANGELOG.md",
    );
    const prs = gate.openPrs(repository);
    gate.require(!prs.length, "Process incoming PRs before replacing repository history");
    gate.suite("ci");
    gate.suite("docker");
    gate.clean();
    gate.require(
      gate.output("git", "rev-parse", "HEAD") === head,
      "Candidate changed during verification",
    );
    gate.require(
      bytesEqual(read(), raw) &&
        bytesEqual(historyRemoval.receipt(manifest, updates, gate.ROOT), auditRaw),
      "Removal manifest or receipt changed during verification",
    );
    gate.require(
      pyEqual(gate.remoteState(remote), state) && pyEqual(gate.openPrs(repository), prs),
      "Remote refs or incoming PRs changed during verification",
    );
    console.log(`PASS history-removal gate: ${head}, ${updates.size} exact ref replacements`);
  },
};
