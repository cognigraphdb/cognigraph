// A fresh publication cannot carry old ancestry or target a reused repository
// by name alone: one root commit, an identified empty destination, and the
// manifest unchanged from first check to last.
import { afterEach, beforeEach, describe, expect, mock, spyOn, test } from "bun:test";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { initialPublication } from "../lib/initial-publication";
import type { Json } from "../lib/pyjson";
import { gate } from "../pre-push";
import { Checkout, ZERO } from "./push-helpers";

let box: Checkout;
let head: string;
let manifest: Json;
let path: string;
let suite: ReturnType<typeof spyOn>;
let prs: ReturnType<typeof spyOn>;
let metadata: () => string;
const realRoot = gate.ROOT;
const realOutput = gate.output;

beforeEach(() => {
  box = new Checkout({ bareBranch: false });
  box.write("Cargo.toml", '[workspace.package]\nversion="2.7.0"\n');
  box.write("Cargo.lock", '[[package]]\nname="cognigraph-core"\nversion="2.7.0"\n');
  box.write("CHANGELOG.md", "# Changelog\n\n## v2.7.0 - 2026-01-02\n\n- Synthetic release.\n");
  head = box.commit("Synthetic root snapshot");
  manifest = {
    operation: "initial-publication",
    candidate: head,
    repository: "owner/repo",
    repository_id: 123,
    private: true,
    previous_version: "2.6.2",
  };
  path = join(box.temp, "manifest.json");
  writeManifest();
  gate.ROOT = box.root;
  metadata = () => JSON.stringify({ id: 123, private: true });
  spyOn(gate, "output").mockImplementation((...args: string[]) =>
    args[0] === "gh" && args[1] === "api" ? metadata() : realOutput(...args),
  );
  spyOn(gate, "githubRepository").mockReturnValue("owner/repo");
  prs = spyOn(gate, "openPrs").mockReturnValue([]);
  suite = spyOn(gate, "suite").mockImplementation(() => {});
  spyOn(console, "log").mockImplementation(() => {});
});

afterEach(() => {
  mock.restore();
  gate.ROOT = realRoot;
  box.remove();
});

function writeManifest(text = JSON.stringify(manifest)) {
  writeFileSync(path, text);
}
const row = () => `refs/heads/main ${head} refs/heads/main ${ZERO}\n`;
const runGate = (stdin: string = row()) =>
  initialPublication.run(gate, path, "origin", stdin, head);
const suites = () => suite.mock.calls.map((call: unknown[]) => call[0]);

describe("initial publication", () => {
  test("a single root runs every suite and pushes nothing itself", () => {
    runGate();
    expect(suites()).toEqual(["ci", "docker"]);
    expect(box.git("ls-remote", "origin")).toBe("");
    expect(console.log).toHaveBeenCalledWith(
      `PASS initial-publication gate: ${head}, one root commit, empty owner/repo`,
    );
  });

  test("inherited history is refused", () => {
    box.git("commit", "--allow-empty", "-qm", "Inherited history");
    head = box.git("rev-parse", "HEAD");
    manifest.candidate = head;
    writeManifest();
    expect(() => runGate()).toThrow(
      "Initial publication requires exactly one root commit with no inherited history",
    );
    expect(suite).not.toHaveBeenCalled();
  });

  test("a wrong identity, candidate, visibility or version is refused before CI", () => {
    const cases: [string, Json, string][] = [
      ["operation", "ordinary", "does not identify this candidate"],
      ["candidate", "f".repeat(40), "does not identify this candidate"],
      ["repository", "owner/other", "Manifest names another repository"],
      ["repository_id", 456, "Repository identity changed"],
      ["repository_id", "123", "Repository identity changed"],
      ["repository_id", true, "Repository identity changed"],
      ["private", false, "Repository visibility changed"],
      ["private", "true", "Repository visibility changed"],
      ["private", 1, "Repository visibility changed"],
      ["previous_version", "2.7.0", "Bump the product version above the previously published"],
      ["previous_version", "2.10.0", "Bump the product version above the previously published"],
      ["previous_version", "bad", "Record the previously published stable product version"],
      ["previous_version", 2, "Record the previously published stable product version"],
      ["previous_version", "2.6.2\n", "Record the previously published stable product version"],
    ];
    for (const [key, value, message] of cases) {
      const saved = manifest[key];
      manifest[key] = value;
      writeManifest();
      expect(() => runGate()).toThrow(message);
      manifest[key] = saved;
    }
    writeManifest();
    expect(suite).not.toHaveBeenCalled();
  });

  test("true is not the repository ID 1, as type() is int requires", () => {
    metadata = () => JSON.stringify({ id: 1, private: true });
    manifest.repository_id = true;
    writeManifest();
    expect(() => runGate()).toThrow("Repository identity changed");
  });

  test("a float repository ID is not an int, as type() is int requires", () => {
    writeManifest(
      JSON.stringify(manifest).replace('"repository_id":123,', '"repository_id":123.0,'),
    );
    expect(() => runGate()).toThrow("Repository identity changed");
  });

  test("a missing previous version is refused", () => {
    delete manifest.previous_version;
    writeManifest();
    expect(() => runGate()).toThrow("Record the previously published stable product version");
  });

  test("extra refs, another branch, an existing branch and no refs are refused", () => {
    const only = "Initial publication permits only creation of main at the reviewed root commit";
    expect(() => runGate(row() + row())).toThrow(only);
    expect(() => runGate(row().replaceAll("refs/heads/main", "refs/heads/other"))).toThrow(only);
    expect(() => runGate(row().replace(ZERO, "f".repeat(40)))).toThrow(only);
    expect(() => runGate("")).toThrow(only);
    expect(suite).not.toHaveBeenCalled();
  });

  test("a non-empty destination and incoming PRs are refused", () => {
    prs.mockReturnValue([[1, "f".repeat(40), "main"]]);
    expect(() => runGate()).toThrow("Process incoming PRs before initial publication");
    prs.mockReturnValue([]);
    box.git("push", "-q", "origin", "HEAD:refs/heads/existing");
    expect(() => runGate()).toThrow("Initial-publication destination must be empty");
  });

  test("a stale lock or a missing release record is refused", () => {
    const cases: [string, string, string][] = [
      [
        "Cargo.lock",
        '[[package]]\nname="cognigraph-core"\nversion="2.6.2"\n',
        "Refresh Cargo.lock versions",
      ],
      [
        "CHANGELOG.md",
        "# Changelog\n\n## v2.6.2 - 2026-01-01\n\n- Earlier.\n",
        "Missing initial release record in CHANGELOG.md",
      ],
    ];
    for (const [relative, content, message] of cases) {
      const saved = readFileSync(join(box.root, relative), "utf8");
      box.write(relative, content);
      box.git("add", relative);
      box.git("commit", "--amend", "--no-edit", "-q");
      head = box.git("rev-parse", "HEAD");
      manifest.candidate = head;
      writeManifest();
      expect(() => runGate()).toThrow(message);
      box.write(relative, saved);
      box.git("add", relative);
      box.git("commit", "--amend", "--no-edit", "-q");
      head = box.git("rev-parse", "HEAD");
      manifest.candidate = head;
      writeManifest();
    }
  });

  test("a failed CI suite stops the later ones", () => {
    suite.mockImplementation(() => {
      throw new Error("CI failed");
    });
    expect(() => runGate()).toThrow("CI failed");
    expect(suites()).toEqual(["ci"]);
  });

  test("a manifest, ref, PR or identity change during CI is refused", () => {
    suite.mockImplementation((name: string) => {
      if (name === "docker") writeFileSync(path, "{}");
    });
    expect(() => runGate()).toThrow("Initial-publication manifest changed during verification");
    writeManifest();
    suite.mockImplementation(() => {});
    spyOn(gate, "remoteState")
      .mockReturnValueOnce({})
      .mockReturnValueOnce({ "refs/heads/other": head });
    expect(() => runGate()).toThrow("Initial-publication destination must be empty");
    prs.mockReturnValueOnce([]).mockReturnValueOnce([[1, head, "main"]]);
    expect(() => runGate()).toThrow("Process incoming PRs before initial publication");
    let count = 0;
    metadata = () => JSON.stringify({ id: ++count === 1 ? 123 : 456, private: true });
    expect(() => runGate()).toThrow("Repository identity changed; review the destination again");
  });

  test("a visibility change during CI blocks publication", () => {
    let count = 0;
    metadata = () => JSON.stringify({ id: 123, private: ++count === 1 });
    expect(() => runGate()).toThrow(
      "Repository visibility changed; review distribution scope again",
    );
  });

  test("the destination is identified twice, before and after CI", () => {
    let calls = 0;
    metadata = () => {
      calls++;
      return JSON.stringify({ id: 123, private: true });
    };
    runGate();
    expect(calls).toBe(2);
  });

  test("the manifest must be absolute and outside the checkout", () => {
    expect(() => initialPublication.run(gate, "manifest.json", "origin", row(), head)).toThrow(
      "Keep the initial-publication manifest outside the checkout",
    );
    const inside = join(box.root, "..", "checkout", "m.json");
    writeFileSync(inside, JSON.stringify(manifest));
    expect(() => initialPublication.run(gate, inside, "origin", row(), head)).toThrow(
      "Keep the initial-publication manifest outside the checkout",
    );
  });

  test("the mode variable is consumed, and two modes are refused", () => {
    process.env.COGNIGRAPH_INITIAL_PUBLICATION_MANIFEST = path;
    const run = spyOn(initialPublication, "run").mockImplementation((...args: unknown[]) => {
      expect(process.env.COGNIGRAPH_INITIAL_PUBLICATION_MANIFEST).toBeUndefined();
      expect(args[1]).toBe(path);
    });
    gate.main(["origin", box.remote], row());
    expect(run).toHaveBeenCalledTimes(1);
    process.env.COGNIGRAPH_INITIAL_PUBLICATION_MANIFEST = path;
    process.env.COGNIGRAPH_HISTORY_REMOVAL_MANIFEST = path;
    expect(() => gate.main(["origin", box.remote], row())).toThrow(
      "Select only one exceptional publication mode",
    );
  });
});
