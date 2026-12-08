// The exceptional removal push stays bound to its complete reviewed
// transaction: every ref, its lease, its receipt and the order of checks.
import { afterEach, beforeEach, describe, expect, mock, spyOn, test } from "bun:test";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { historyRemoval } from "../lib/history-rewrite";
import type { Gate } from "../lib/push-gate";
import type { Json } from "../lib/pyjson";
import { gate as pushGate } from "../pre-push";

const OLD = "1".repeat(40);
const HEAD = "2".repeat(40);
const TAG = "3".repeat(40);
const ZERO = "0".repeat(40);
const STDIN =
  `refs/heads/main ${HEAD} refs/heads/main ${OLD}\n` +
  `refs/tags/v1.0.0 ${TAG} refs/tags/v1.0.0 ${OLD}\n`;

let manifest: Json;
let temp: string;
let root: string;

beforeEach(() => {
  manifest = {
    operation: "remove-private-material",
    candidate: HEAD,
    updates: [
      { ref: "refs/heads/main", old: OLD, new: HEAD },
      { ref: "refs/tags/v1.0.0", old: OLD, new: TAG },
    ],
  };
  temp = realpathSync(mkdtempSync(join(tmpdir(), "history-removal-")));
  root = join(temp, "checkout");
  mkdirSync(root);
});

afterEach(() => {
  mock.restore();
  rmSync(temp, { recursive: true, force: true });
});

const transaction = (stdin = STDIN, head = HEAD) =>
  historyRemoval.transaction(manifest, stdin, head);
const firstLine = STDIN.split("\n")[0] as string;

describe("transaction", () => {
  test("the exact transaction is accepted, with a distinct historical tag tip", () => {
    const result = transaction();
    expect(result.get("refs/tags/v1.0.0")).toEqual([OLD, TAG]);
    expect([...result.keys()]).toEqual(["refs/heads/main", "refs/tags/v1.0.0"]);
  });

  test("a partial, extra, deleted, changed or read-only ref is refused", () => {
    const exact = "Push must exactly match the reviewed history-removal transaction";
    expect(() => transaction(firstLine)).toThrow(exact);
    expect(() => transaction(STDIN + firstLine)).toThrow("Duplicate outgoing ref");
    expect(() => transaction(STDIN.replace(TAG, ZERO))).toThrow(exact);
    expect(() => transaction(STDIN.replaceAll(OLD, "4".repeat(40)))).toThrow(exact);
    expect(() => transaction(STDIN.replaceAll("refs/tags/v1.0.0", "refs/pull/1/head"))).toThrow(
      exact,
    );
  });

  test("the manifest cannot allow a deletion, a read-only ref or a bad ID", () => {
    for (const [key, value] of [
      ["ref", "refs/pull/1/head"],
      ["new", ZERO],
      ["old", ZERO],
      ["old", "bad"],
      ["new", OLD],
    ]) {
      const saved = manifest.updates[1][key as string];
      manifest.updates[1][key as string] = value;
      expect(() => transaction()).toThrow("Invalid history-removal ref update");
      manifest.updates[1][key as string] = saved;
    }
    manifest.updates.push({ ref: "refs/heads/main", old: OLD, new: HEAD });
    expect(() => transaction()).toThrow("Invalid history-removal ref update");
  });

  test("a wrong candidate or operation is refused", () => {
    expect(() => transaction(STDIN, "5".repeat(40))).toThrow(
      "History-removal manifest does not identify this candidate",
    );
    manifest.operation = "publish-feature";
    expect(() => transaction()).toThrow(
      "History-removal manifest does not identify this candidate",
    );
  });

  test("an empty transaction is refused even with an empty push", () => {
    manifest.updates = [];
    expect(() => transaction("")).toThrow(
      "Push must exactly match the reviewed history-removal transaction",
    );
  });

  test("main must publish the checked candidate", () => {
    manifest.updates = [{ ref: "refs/heads/other", old: OLD, new: HEAD }];
    expect(() => transaction(`x ${HEAD} refs/heads/other ${OLD}\n`)).toThrow(
      "History removal must publish the checked main candidate",
    );
  });

  test("a malformed row is refused before the comparison", () => {
    expect(() => transaction(`${firstLine} extra\n`)).toThrow(
      "Malformed history-removal push input",
    );
  });

  test("missing updates are an empty transaction; a dict of updates walks its keys", () => {
    delete manifest.updates;
    expect(() => transaction()).toThrow("Push must exactly match");
    manifest.updates = { "refs/heads/main": 1 };
    expect(() => transaction()).toThrow("object has no attribute 'get'");
  });

  test("a non-dict manifest has no get()", () => {
    manifest = [1];
    expect(() => transaction()).toThrow("'list' object has no attribute 'get'");
  });
});

describe("receipt", () => {
  const audit = (updates: Map<string, [string, string]>) => ({
    published_tips: Object.fromEntries([...updates].map(([ref, [, now]]) => [ref, now])),
    passed: true,
    remaining_matches: 0,
    unexpected_tree_changes: 0,
  });
  const write = (path: string, body: string) => {
    writeFileSync(path, body);
    manifest.receipt_path = path;
    manifest.receipt_sha256 = createHash("sha256").update(body).digest("hex");
  };

  test("the receipt must cover every tip and report no findings", () => {
    const updates = transaction();
    const path = join(temp, "receipt.json");
    const base = audit(updates);
    write(path, JSON.stringify(base));
    expect(Buffer.from(historyRemoval.receipt(manifest, updates, root)).toString()).toBe(
      JSON.stringify(base),
    );
    for (const [change, message] of [
      [{ remaining_matches: 1 }, "History-removal scan has unresolved findings"],
      [{ unexpected_tree_changes: 1 }, "History-removal scan has unresolved findings"],
      [{ remaining_matches: null }, "History-removal scan has unresolved findings"],
      [{ passed: false }, "does not cover every outgoing tip"],
      [{ passed: 1 }, "does not cover every outgoing tip"],
      [{ published_tips: {} }, "does not cover every outgoing tip"],
    ] as const) {
      write(path, JSON.stringify({ ...base, ...change }));
      expect(() => historyRemoval.receipt(manifest, updates, root)).toThrow(message);
    }
    write(
      path,
      JSON.stringify({ ...base, remaining_matches: 0.0, unexpected_tree_changes: false }),
    );
    expect(() => historyRemoval.receipt(manifest, updates, root)).not.toThrow();
    manifest.receipt_sha256 = ZERO.repeat(2);
    expect(() => historyRemoval.receipt(manifest, updates, root)).toThrow(
      "Removal receipt changed",
    );
  });

  test("a receipt inside the checkout or given relatively is refused", () => {
    const updates = transaction();
    write(join(root, "receipt.json"), JSON.stringify(audit(updates)));
    expect(() => historyRemoval.receipt(manifest, updates, root)).toThrow(
      "Keep the sensitive removal receipt outside the checkout",
    );
    manifest.receipt_path = "receipt.json";
    expect(() => historyRemoval.receipt(manifest, updates, root)).toThrow(
      "Keep the sensitive removal receipt outside the checkout",
    );
  });

  test("a receipt with a byte order mark is read as json.loads(bytes) reads it", () => {
    const updates = transaction();
    const path = join(temp, "receipt.json");
    const body = Buffer.concat([
      Buffer.from([0xef, 0xbb, 0xbf]),
      Buffer.from(JSON.stringify(audit(updates))),
    ]);
    writeFileSync(path, body);
    manifest.receipt_path = path;
    manifest.receipt_sha256 = createHash("sha256").update(body).digest("hex");
    expect(() => historyRemoval.receipt(manifest, updates, root)).not.toThrow();
  });
});

describe("dispatch", () => {
  test("the mode variable is consumed before the removal run", () => {
    const url = "git@github.com:owner/repo.git";
    spyOn(pushGate, "output").mockImplementation((...args: string[]) => {
      if (args.length === 2 && args[0] === "git" && args[1] === "remote") return "origin";
      if (args[0] === "git" && args[1] === "remote" && args[2] === "get-url") return url;
      return HEAD;
    });
    process.env.COGNIGRAPH_HISTORY_REMOVAL_MANIFEST = "/private/manifest.json";
    const run = spyOn(historyRemoval, "run").mockImplementation((...args: unknown[]) => {
      expect(process.env.COGNIGRAPH_HISTORY_REMOVAL_MANIFEST).toBeUndefined();
      expect(args[1]).toBe("/private/manifest.json");
      expect(args[3]).toBe(STDIN);
      expect(args[4]).toBe(HEAD);
    });
    pushGate.main(["origin", url], STDIN);
    expect(run).toHaveBeenCalledTimes(1);
  });
});

describe("run", () => {
  let fake: Gate;
  let suites: string[];
  let path: string;
  let outputs: (args: string[]) => string;

  beforeEach(() => {
    writeFileSync(
      join(root, "Cargo.lock"),
      '[[package]]\nname="cognigraph-core"\nversion="2.0.1"\n',
    );
    writeFileSync(
      join(root, "CHANGELOG.md"),
      "# Changelog\n\n## v2.0.1 - 2026-01-02\n\n- Synthetic cleanup.\n",
    );
    manifest.repository = "owner/repo";
    manifest.remote_state = { "refs/heads/main": OLD, "refs/tags/v1.0.0": OLD };
    path = join(temp, "manifest.json");
    writeFileSync(path, JSON.stringify(manifest));
    suites = [];
    const content = Buffer.from('[workspace.package]\nversion="2.0.0"').toString("base64");
    outputs = (args) => (args[0] === "gh" ? JSON.stringify({ content }) : HEAD);
    fake = {
      ROOT: root,
      ZERO,
      output: (...args: string[]) => outputs(args),
      require(condition: unknown, message: string) {
        if (!condition) throw new Error(message);
      },
      suite: (name: string) => {
        suites.push(name);
      },
      ancestor: () => true,
      versionAt: () => [2, 0, 1],
      parseUpdates: () => [],
      githubRepository: () => "owner/repo",
      remoteState: () => ({ ...manifest.remote_state }),
      openPrs: () => [],
      verifyIncoming: () => {},
      reviewIncoming: () => {},
      clean: () => {},
    };
    spyOn(historyRemoval, "receipt").mockReturnValue(new TextEncoder().encode("checked"));
  });

  const run = () => historyRemoval.run(fake, path, "origin", STDIN, HEAD);

  test("a complete removal runs both suites and reports the replacements", () => {
    const log = spyOn(console, "log").mockImplementation(() => {});
    run();
    expect(suites).toEqual(["ci", "docker"]);
    expect(log).toHaveBeenCalledWith(
      `PASS history-removal gate: ${HEAD}, 2 exact ref replacements`,
    );
  });

  test("each new tip must be a commit, and the tree must be clean, before CI", () => {
    outputs = (args) => {
      if (args[1] === "rev-parse" && args[2]?.endsWith("^{commit}"))
        throw new Error("not a commit");
      return HEAD;
    };
    expect(run).toThrow("not a commit");
    outputs = (args) =>
      args[0] === "gh"
        ? JSON.stringify({
            content: Buffer.from('[workspace.package]\nversion="2.0.0"').toString("base64"),
          })
        : HEAD;
    fake.clean = () => {
      throw new Error("Commit or preserve pending work before push");
    };
    expect(run).toThrow("Commit or preserve pending work before push");
    expect(suites).toEqual([]);
  });

  test("a CI failure stops before Docker or publication", () => {
    fake.suite = (name: string) => {
      suites.push(name);
      throw new Error("CI failed");
    };
    expect(run).toThrow("CI failed");
    expect(suites).toEqual(["ci"]);
  });

  test("the manifest must be absolute and outside the checkout", () => {
    expect(() => historyRemoval.run(fake, "manifest.json", "origin", STDIN, HEAD)).toThrow(
      "Use an absolute, out-of-repository history-removal manifest",
    );
    const inside = join(root, "manifest.json");
    writeFileSync(inside, JSON.stringify(manifest));
    expect(() => historyRemoval.run(fake, inside, "origin", STDIN, HEAD)).toThrow(
      "Use an absolute, out-of-repository history-removal manifest",
    );
  });

  test("another repository, moved refs or a broken lease are refused before CI", () => {
    fake.githubRepository = () => "owner/other";
    expect(run).toThrow("Removal manifest names another repository");
    fake.githubRepository = () => "owner/repo";
    fake.remoteState = () => ({ "refs/heads/main": OLD });
    expect(run).toThrow("Remote refs changed since the removal audit");
    manifest.remote_state = { "refs/heads/main": OLD, "refs/tags/v1.0.0": HEAD };
    writeFileSync(path, JSON.stringify(manifest));
    fake.remoteState = () => ({ ...manifest.remote_state });
    expect(run).toThrow("Remote ref differs from its removal lease");
    expect(suites).toEqual([]);
  });

  test("the version must rise above the published one, compared as numbers", () => {
    fake.versionAt = () => [2, 0, 0];
    expect(run).toThrow("Bump the cleanup candidate version");
    const content = Buffer.from('[workspace.package]\nversion=" 2_0 .0.1"').toString("base64");
    outputs = (args) => (args[0] === "gh" ? JSON.stringify({ content }) : HEAD);
    fake.versionAt = () => [20, 0, 1];
    expect(run).toThrow("Bump the cleanup candidate version");
    fake.versionAt = () => [20, 0, 2];
    expect(run).toThrow("Refresh Cargo.lock versions");
  });

  test("a published Cargo.toml with a byte order mark is refused as tomllib refuses it", () => {
    const bom = Buffer.concat([
      Buffer.from([0xef, 0xbb, 0xbf]),
      Buffer.from('[workspace.package]\nversion="2.0.0"'),
    ]);
    outputs = (args) =>
      args[0] === "gh" ? JSON.stringify({ content: bom.toString("base64") }) : HEAD;
    expect(run).toThrow("Invalid statement (at line 1, column 1)");
  });

  test("a stale lock, a missing record and open PRs are refused before CI", () => {
    writeFileSync(
      join(root, "Cargo.lock"),
      '[[package]]\nname="cognigraph-core"\nversion="2.0.0"\n',
    );
    expect(run).toThrow("Refresh Cargo.lock versions");
    writeFileSync(
      join(root, "Cargo.lock"),
      '[[package]]\nname="cognigraph-core"\nversion="2.0.1"\n',
    );
    writeFileSync(join(root, "CHANGELOG.md"), "# Changelog\n");
    expect(run).toThrow("Missing cleanup release record in CHANGELOG.md");
    writeFileSync(join(root, "CHANGELOG.md"), "# Changelog\n\n## v2.0.1 - 2026-01-02\n\n- X.\n");
    fake.openPrs = () => [[1, HEAD, "main"]];
    expect(run).toThrow("Process incoming PRs before replacing repository history");
    expect(suites).toEqual([]);
  });

  test("changes during verification are refused after the suites", () => {
    fake.suite = (name: string) => {
      suites.push(name);
      if (name === "docker") writeFileSync(path, "{}");
    };
    expect(run).toThrow("Removal manifest or receipt changed during verification");
    writeFileSync(path, JSON.stringify(manifest));
    fake.suite = () => {};
    let heads = 0;
    outputs = (args) => {
      if (args[0] === "gh") {
        return JSON.stringify({
          content: Buffer.from('[workspace.package]\nversion="2.0.0"').toString("base64"),
        });
      }
      if (args[1] === "rev-parse" && args[2] === "HEAD") heads++;
      return heads ? "9".repeat(40) : HEAD;
    };
    expect(run).toThrow("Candidate changed during verification");
    outputs = (args) =>
      args[0] === "gh"
        ? JSON.stringify({
            content: Buffer.from('[workspace.package]\nversion="2.0.0"').toString("base64"),
          })
        : HEAD;
    let states = 0;
    fake.remoteState = () => (states++ ? {} : { ...manifest.remote_state });
    expect(run).toThrow("Remote refs or incoming PRs changed during verification");
  });
});
