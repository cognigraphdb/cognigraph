// The incoming check: every page of open PRs is read, a snapshot cannot be
// reused once the candidate, develop or a PR moved, and an unintegrated PR
// needs a disposition for its exact head.
import { afterEach, beforeEach, describe, expect, mock, spyOn, test } from "bun:test";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { gate } from "../check-incoming";
import { openPrs, verify } from "../lib/incoming";
import type { Json } from "../lib/pyjson";

const C = "c".repeat(40);
const SNAPSHOT = {
  repository: "owner/repo",
  candidate: "a".repeat(40),
  develop: "b".repeat(40),
  prs: [[1, C, "develop"]],
  details: [] as Json[],
};
const clone = (): Json => structuredClone(SNAPSHOT);

let folder: string;
const realRoot = gate.ROOT;

beforeEach(() => {
  folder = realpathSync(mkdtempSync(join(tmpdir(), "incoming-")));
});

afterEach(() => {
  mock.restore();
  gate.ROOT = realRoot;
  rmSync(folder, { recursive: true, force: true });
});

function dispositions(records: Json): void {
  mkdirSync(join(folder, "scripts/policies"), { recursive: true });
  writeFileSync(join(folder, "scripts/policies/pr-dispositions.json"), JSON.stringify(records));
}

describe("openPrs", () => {
  test("every page is read, and the result is sorted as Python tuples sort", () => {
    const pages = [
      [{ number: 2, head: { sha: "b".repeat(40) }, base: { ref: "main" } }],
      [
        { number: 1, head: { sha: "z".repeat(40) }, base: { ref: "develop" } },
        { number: 1, head: { sha: "a".repeat(40) }, base: { ref: "develop" } },
      ],
    ];
    const calls: string[][] = [];
    const prs = openPrs("owner/repo", (...args) => {
      calls.push(args);
      return JSON.stringify(pages);
    });
    expect(prs).toEqual([
      [1, "a".repeat(40), "develop"],
      [1, "z".repeat(40), "develop"],
      [2, "b".repeat(40), "main"],
    ]);
    expect(calls).toEqual([
      ["gh", "api", "--paginate", "--slurp", "repos/owner/repo/pulls?state=open&per_page=100"],
    ]);
  });

  test("no open PRs is an empty list; a PR without a head is a KeyError", () => {
    expect(openPrs("o/r", () => "[[]]")).toEqual([]);
    expect(() => openPrs("o/r", () => '[[{"number": 1, "base": {"ref": "x"}}]]')).toThrow("'head'");
  });
});

describe("compare", () => {
  test("a changed candidate, develop, PR head, target or PR set cannot reuse a snapshot", () => {
    const cases: [string, Json][] = [
      ["candidate", "d".repeat(40)],
      ["develop", "e".repeat(40)],
      ["prs", [[1, "f".repeat(40), "develop"]]],
      ["prs", [[1, C, "main"]]],
      ["prs", [...SNAPSHOT.prs, [2, "d".repeat(40), "develop"]]],
      ["repository", "owner/other"],
    ];
    for (const [key, value] of cases) {
      expect(() => gate.compare(SNAPSHOT, { ...clone(), [key]: value })).toThrow(
        `Incoming gate snapshot changed (${key}); review and rerun qualification`,
      );
    }
    expect(() =>
      gate.compare(SNAPSHOT, { ...clone(), details: [{ status: "our own CI advanced" }] }),
    ).not.toThrow();
  });

  test("a snapshot missing a key differs; the current inspection must have every key", () => {
    const { develop: _, ...partial } = clone();
    expect(() => gate.compare(partial, clone())).toThrow("snapshot changed (develop)");
    expect(() => gate.compare(clone(), partial)).toThrow("'develop'");
  });
});

describe("verify", () => {
  const record = {
    number: 1,
    head: C,
    disposition: "needs-changes",
    reason: "Synthetic regression",
    decision: "Synthetic owner decision",
  };
  const run = () => verify(SNAPSHOT.prs, SNAPSHOT.candidate, folder, () => false);

  test("a needs-changes disposition requires the exact head and an owner decision", () => {
    dispositions([record]);
    expect(run).not.toThrow();
    for (const change of [
      { head: "d".repeat(40) },
      { decision: "" },
      { decision: "  \t" },
      { reason: "\u3000" },
      { disposition: "approved" },
      { number: 2 },
    ]) {
      dispositions([{ ...record, ...change }]);
      expect(run).toThrow(`PR #1 is not integrated or explicitly dispositioned at head ${C}`);
    }
  });

  test("an integrated PR needs no record, and no file means no records", () => {
    expect(() => verify(SNAPSHOT.prs, SNAPSHOT.candidate, folder, () => true)).not.toThrow();
    expect(run).toThrow("PR #1");
  });

  test("the number compares as Python ints compare: 1.0 and true are 1", () => {
    for (const number of ["1.0", "true"]) {
      mkdirSync(join(folder, "scripts/policies"), { recursive: true });
      writeFileSync(
        join(folder, "scripts/policies/pr-dispositions.json"),
        JSON.stringify([record]).replace('"number":1', `"number":${number}`),
      );
      expect(run).not.toThrow();
    }
  });

  test("a missing reason is refused; a non-string reason is a TypeError", () => {
    const { reason: _, ...unreasoned } = record;
    dispositions([unreasoned]);
    expect(run).toThrow("PR #1");
    dispositions([{ ...record, reason: 5 }]);
    expect(run).toThrow(TypeError);
  });

  test("the ancestor check gets the PR head and the candidate", () => {
    const seen: string[][] = [];
    verify(SNAPSHOT.prs, SNAPSHOT.candidate, folder, (sha, tip) => {
      seen.push([sha, tip]);
      return true;
    });
    expect(seen).toEqual([[C, SNAPSHOT.candidate]]);
  });
});

describe("main", () => {
  test("an unprocessed PR still leaves its review and check inventory", () => {
    gate.ROOT = folder;
    spyOn(gate, "inspect").mockReturnValue(clone());
    spyOn(gate, "included").mockReturnValue(false);
    const path = join(folder, "report.json");
    expect(() => gate.main("snapshot", path)).toThrow("PR #1");
    expect(JSON.parse(readFileSync(path, "utf8"))).toEqual(SNAPSHOT);
  });

  test("the report is written as json.dumps(indent=2) writes it, ASCII only", () => {
    gate.ROOT = folder;
    const current = { ...clone(), prs: [], details: [{ title: "Café ✓", n: 1.5, headRefOid: C }] };
    spyOn(gate, "inspect").mockReturnValue(current);
    spyOn(gate, "included").mockReturnValue(false);
    spyOn(console, "log").mockImplementation(() => {});
    const path = join(folder, "deep/er/report.json");
    gate.main("snapshot", path);
    expect(readFileSync(path, "utf8")).toBe(
      `{\n  "repository": "owner/repo",\n  "candidate": "${"a".repeat(40)}",\n  "develop": "${"b".repeat(40)}",\n  "prs": [],\n  "details": [\n    {\n      "title": "Caf\\u00e9 \\u2713",\n      "n": 1.5,\n      "headRefOid": "${C}"\n    }\n  ]\n}\n`,
    );
    expect(console.log).toHaveBeenCalledWith(
      `PASS incoming: 0 open PRs accounted for; develop ${"b".repeat(40)}; details: ${path}`,
    );
  });

  test("an included PR with requested changes blocks", () => {
    gate.ROOT = folder;
    const current = {
      ...clone(),
      details: [{ number: 1, headRefOid: C, reviewDecision: "CHANGES_REQUESTED" }],
    };
    spyOn(gate, "inspect").mockReturnValue(current);
    spyOn(gate, "included").mockReturnValue(true);
    expect(() => gate.main("snapshot", join(folder, "report.json"))).toThrow(
      "PR #1 has unresolved requested changes",
    );
  });

  test("an unincluded PR's requested changes are its disposition's business", () => {
    gate.ROOT = folder;
    dispositions([{ number: 1, head: C, disposition: "deferred", reason: "r", decision: "d" }]);
    const current = {
      ...clone(),
      details: [{ number: 1, headRefOid: C, reviewDecision: "CHANGES_REQUESTED" }],
    };
    spyOn(gate, "inspect").mockReturnValue(current);
    spyOn(gate, "included").mockReturnValue(false);
    spyOn(console, "log").mockImplementation(() => {});
    expect(() => gate.main("snapshot", join(folder, "report.json"))).not.toThrow();
  });

  test("compare mode reads the earlier snapshot first, and a missing one is an OSError", () => {
    gate.ROOT = folder;
    spyOn(gate, "inspect").mockReturnValue(clone());
    const path = join(folder, "missing.json");
    expect(() => gate.main("compare", path)).toThrow(
      `[Errno 2] No such file or directory: '${path}'`,
    );
    writeFileSync(path, JSON.stringify({ ...SNAPSHOT, develop: "e".repeat(40) }));
    expect(() => gate.main("compare", path)).toThrow("snapshot changed (develop)");
  });

  test("the report path is read as pathlib reads it", () => {
    gate.ROOT = folder;
    spyOn(gate, "inspect").mockReturnValue({ ...clone(), prs: [] });
    spyOn(console, "log").mockImplementation(() => {});
    gate.main("snapshot", `${folder}/./a//report.json/`);
    expect(readFileSync(join(folder, "a/report.json"), "utf8")).toStartWith("{");
    expect(console.log).toHaveBeenCalledWith(
      expect.stringContaining(`details: ${folder}/a/report.json`),
    );
  });

  test("a report path that is a folder fails as Python's write_text failed", () => {
    gate.ROOT = folder;
    spyOn(gate, "inspect").mockReturnValue(clone());
    expect(() => gate.main("snapshot", `${folder}/`)).toThrow(
      `[Errno 21] Is a directory: '${folder}'`,
    );
  });
});

describe("git checks", () => {
  test("a missing object is missing history to ancestor, and simply not included", () => {
    Bun.spawnSync(["git", "init", "-q", folder]);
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
        "x",
      ],
      { cwd: folder },
    );
    gate.ROOT = folder;
    const head = Bun.spawnSync(["git", "rev-parse", "HEAD"], { cwd: folder })
      .stdout.toString()
      .trim();
    expect(gate.ancestor(head, head)).toBe(true);
    expect(gate.included(head, head)).toBe(true);
    expect(() => gate.ancestor("f".repeat(40), head)).toThrow(
      "Missing Git history for incoming-work check",
    );
    expect(gate.included("f".repeat(40), head)).toBe(false);
  });

  test("the origin must be a GitHub URL without credentials", () => {
    const cases: [string, string | null][] = [
      ["git@github.com:owner/repo.git", "owner/repo"],
      ["ssh://git@github.com/owner/repo", "owner/repo"],
      ["https://github.com/owner/repo.git", "owner/repo"],
      ["https://user:pw@github.com/owner/repo.git", null],
      ["git@gitlab.com:owner/repo.git", null],
    ];
    for (const [url, expected] of cases) {
      spyOn(gate, "output").mockReturnValue(url);
      if (expected) expect(gate.repository()).toBe(expected);
      else expect(() => gate.repository()).toThrow("Incoming gate requires a GitHub origin");
    }
  });
});

describe("inspection", () => {
  test("the PR list must be the same after every PR was viewed", () => {
    spyOn(gate, "repository").mockReturnValue("owner/repo");
    spyOn(gate, "ancestor").mockReturnValue(true);
    let lists = 0;
    spyOn(gate, "output").mockImplementation((...args: string[]) => {
      if (args[0] === "gh" && args[1] === "api") {
        lists++;
        return lists === 1
          ? "[[]]"
          : JSON.stringify([[{ number: 5, head: { sha: C }, base: { ref: "develop" } }]]);
      }
      return "a".repeat(40);
    });
    expect(() => gate.inspect()).toThrow("Incoming PRs changed during inspection");
  });

  test("develop is fetched and read from FETCH_HEAD", () => {
    spyOn(gate, "repository").mockReturnValue("owner/repo");
    spyOn(gate, "ancestor").mockReturnValue(true);
    const calls: string[][] = [];
    spyOn(gate, "output").mockImplementation((...args: string[]) => {
      calls.push(args);
      if (args[0] === "gh") return "[[]]";
      return args.includes("FETCH_HEAD") ? "d".repeat(40) : "a".repeat(40);
    });
    expect(gate.inspect().develop).toBe("d".repeat(40));
    expect(calls).toContainEqual([
      "git",
      "fetch",
      "--quiet",
      "--no-tags",
      "origin",
      "refs/heads/develop",
    ]);
  });

  test("a PR that moves while it is inspected blocks", () => {
    spyOn(gate, "repository").mockReturnValue("owner/repo");
    spyOn(gate, "ancestor").mockReturnValue(true);
    const pages = JSON.stringify([[{ number: 3, head: { sha: C }, base: { ref: "develop" } }]]);
    let view = { headRefOid: C, baseRefName: "main" };
    spyOn(gate, "output").mockImplementation((...args: string[]) => {
      if (args[0] === "gh" && args[1] === "api") return pages;
      if (args[0] === "gh") return JSON.stringify(view);
      return "a".repeat(40);
    });
    expect(() => gate.inspect()).toThrow("PR #3 changed while being inspected");
    view = { headRefOid: C, baseRefName: "develop" };
    expect(gate.inspect()).toEqual({
      repository: "owner/repo",
      candidate: "a".repeat(40),
      develop: "a".repeat(40),
      prs: [[3, C, "develop"]],
      details: [view],
    });
  });

  test("a candidate without current develop blocks", () => {
    spyOn(gate, "repository").mockReturnValue("owner/repo");
    spyOn(gate, "output").mockReturnValue("a".repeat(40));
    spyOn(gate, "ancestor").mockReturnValue(false);
    expect(() => gate.inspect()).toThrow(
      "Candidate does not include current develop; integrate and requalify",
    );
  });
});
