// Publication boundaries must fail closed without requiring a private checkout:
// docs/ holds only the listed developer documentation, internal records,
// raw captures, real hostnames, credentials and internal references are
// refused, approved test inputs are pinned by digest, and the evidence
// catalog agrees with its descriptors and, when asked, the private originals.
import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import {
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  symlinkSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative } from "node:path";
import {
  CATALOG,
  candidateFiles,
  check,
  POLICY,
  PyError,
  safePath,
} from "../check-public-distribution";

const SCRIPT = join(import.meta.dir, "../check-public-distribution.ts");
const sha = (data: string | Uint8Array) => createHash("sha256").update(data).digest("hex");
// eslint-disable-next-line @typescript-eslint/no-explicit-any -- test fixtures are loose JSON.
type Loose = any;

let temp: string;
let root: string;
let priv: string;
let original: string;
let body: string;
let entry: Loose;
let catalog: Loose;

function write(name: string, value: string | Uint8Array | object) {
  const path = join(root, name);
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(
    path,
    typeof value === "string" || value instanceof Uint8Array ? value : JSON.stringify(value),
  );
}
function files(dir: string): string[] {
  return readdirSync(dir, { recursive: true })
    .map(String)
    .filter((name) => statSync(join(dir, name)).isFile())
    .map((name) => relative(dir, join(dir, name)).split("\\").join("/"));
}
/** As Git lists them: the private records checkout is ignored by the public repository. */
function run(withPrivate = false) {
  const names = files(root).filter((name) => !name.startsWith("docs/private/"));
  return check(root, names, withPrivate ? priv : undefined);
}
function descriptor(e: Loose, text = "") {
  return `# Trial\n\n## Artifact ${e.id}\n\n\`${e.original_path}\`\n\n- SHA-256: \`${e.sha256}\`\n- Bytes: ${e.bytes}\n${text}`;
}

beforeEach(() => {
  temp = mkdtempSync(join(tmpdir(), "public-distribution-"));
  root = join(temp, "code");
  priv = join(temp, "private");
  original = "fixtures/semantic-neurons/trial/provider-calls.json";
  body = "preserved capture";
  entry = {
    id: sha(original).slice(0, 20),
    original_path: original,
    package: "trial",
    access: "private",
    archive_path: `archives/2026-09-13-public-boundary/original/${original}`,
    sha256: sha(body),
    bytes: body.length,
  };
  write(POLICY, {
    max_file_bytes: 4096,
    size_exceptions: {},
    private_capture_prefixes: ["ui/audit/"],
    private_capture_filenames: ["provider-calls.json"],
    public_documentation: [
      "docs/README.md",
      "docs/reference/",
      "docs/architecture/",
      "docs/research/benchmarks/",
    ],
    internal_records: ["docs/architecture/design-notes/", "ui/TODO.md"],
    internal_reference_exempt: ["scripts/issue.ts", "scripts/tests/"],
    internal_path_exempt: [".gitignore", "AGENTS.md", "scripts/"],
    gcp_project_placeholders: ["synthetic-project"],
    gcp_project_exempt: [],
    ticket_number_fixed_bytes: {},
    semantic_neuron_test_inputs: {},
  });
  catalog = {
    schema: "cognigraph-private-evidence-catalog-v1",
    repository: "cognigraphdb/cognigraph-evidence",
    artifacts: [entry],
  };
  write(CATALOG, catalog);
  write("docs/private/evidence/trial.md", descriptor(entry));
  const p = join(priv, entry.archive_path);
  mkdirSync(dirname(p), { recursive: true });
  writeFileSync(p, body);
});
afterEach(() => {
  rmSync(temp, { recursive: true, force: true });
});

const policy = () => JSON.parse(readFileSync(join(root, POLICY), "utf8"));

describe("paths", () => {
  test("only relative, normalized, forward-slash paths are safe", () => {
    for (const name of ["a", "a/b.md", "docs/x y.md", ".github/ci.yml", "a/.b"])
      expect([name, safePath(name)]).toEqual([name, true]);
    for (const name of ["", "/a", "a\\b", "a//b", "a/", "./a", "a/./b", "a/../b", "..", null, 3])
      expect([name, safePath(name)]).toEqual([name, false]);
  });

  test("candidates are Git's cached and untracked files, ignored ones left out, by code point", () => {
    const repo = join(temp, "repo");
    mkdirSync(repo);
    const git = (...args: string[]) =>
      Bun.spawnSync(["git", ...args], { cwd: repo, stdout: "pipe", stderr: "pipe" });
    git("init", "-q");
    for (const [name, text] of [
      ["b.md", "b"],
      ["a.md", "a"],
      ["é.md", "e"],
      ["Z.md", "z"],
      // Above the surrogate range in UTF-16, below the emoji by code point.
      ["\uff5a.md", "fullwidth z"],
      ["\u{1f600}.md", "emoji"],
      [".gitignore", "ignored/\n"],
      ["ignored/x.md", "x"],
      ["gone.md", "g"],
    ] as const) {
      mkdirSync(dirname(join(repo, name)), { recursive: true });
      writeFileSync(join(repo, name), text);
    }
    git("add", "b.md", "gone.md");
    unlinkSync(join(repo, "gone.md"));
    expect(candidateFiles(repo)).toEqual([
      ".gitignore",
      "Z.md",
      "a.md",
      "b.md",
      "gone.md",
      "é.md",
      "\uff5a.md",
      "\u{1f600}.md",
    ]);
  });
});

describe("public tree", () => {
  test("a public checkout works without private access", () => {
    rmSync(join(priv, entry.archive_path));
    expect(run().errors).toEqual([]);
    expect(run(true).errors).toEqual([`${original}: missing or unsafe private original`]);
  });

  test("the report counts what it checked, in Python's key order", () => {
    write("docs/README.md", "page");
    write("src/a.rs", "fn main() {}");
    expect(Object.keys(run())).toEqual([
      "candidate_files",
      "public_test_inputs",
      "evidence_catalog_checked",
      "confidential_names",
      "errors",
      "private_artifact_descriptors",
      "private_originals_verified",
      "private_archive_check_requested",
    ]);
    // The policy file itself is a candidate too.
    expect(run()).toMatchObject({
      candidate_files: 3,
      public_test_inputs: 0,
      evidence_catalog_checked: true,
      private_artifact_descriptors: 1,
      private_originals_verified: 0,
      private_archive_check_requested: false,
    });
    expect(run(true)).toMatchObject({
      private_originals_verified: 1,
      private_archive_check_requested: true,
    });
  });

  test("names that are missing, directories or unsafe are handled as Python handled them", () => {
    mkdirSync(join(root, "a-directory"));
    const report = check(root, ["deleted.md", "a-directory", "../escape.md", POLICY]);
    expect(report.candidate_files).toBe(1);
    expect(report.errors).toEqual(["Unsafe candidate path"]);
  });

  test("a symlink needs an explicit review", () => {
    write("docs/README.md", "page");
    symlinkSync("README.md", join(root, "docs/link.md"));
    expect(check(root, ["docs/link.md"]).errors).toEqual([
      "docs/link.md: symlinks require an explicit distribution review",
    ]);
    symlinkSync("nowhere", join(root, "dangling"));
    expect(check(root, ["dangling"]).errors).toEqual([
      "dangling: symlinks require an explicit distribution review",
    ]);
  });

  test("raw captures cannot return under old or new locations", () => {
    for (const name of [
      "ui/audit/new/check.json",
      "docs/issues/evidence/result.json",
      "docs/research/benchmarks/provider-calls.json",
      "ui/screenshot.png",
    ]) {
      write(name, "small synthetic placeholder");
      expect([name, run().errors.length > 0]).toEqual([name, true]);
      unlinkSync(join(root, name));
    }
    write("ui/deep/screenshot.png", "fine: only top-level ui pictures are captures");
    write("ui/screenshot.png.txt", "fine");
    expect(run().errors).toEqual([]);
  });

  test("editor, patch and system leftovers are refused wherever they sit", () => {
    for (const name of [
      "crates/cache/src/memory.rs.new",
      "src/lib.rs.orig",
      "src/lib.rs.rej",
      "crates/a/README.md.bak",
      "ui/src/.App.tsx.swp",
      "ui/src/.App.tsx.swo",
      "scripts/check.ts~",
      "notes.tmp",
      ".DS_Store",
      "ui/src/.DS_Store",
    ]) {
      // Empty leftovers count too: the committed one that prompted this was empty.
      write(name, "");
      expect(run().errors).toEqual([`${name}: editor, patch or system leftover; remove it`]);
      unlinkSync(join(root, name));
    }
    // Only the suffix decides: names that merely contain those words are fine.
    for (const name of [
      "src/new.rs",
      "src/backup.rs",
      "docs/README.md",
      "src/temporary.rs",
      "DS_Store.md",
    ]) {
      write(name, "fine");
    }
    expect(run().errors).toEqual([]);
  });

  test("unreviewed test corpus and oversized files are rejected", () => {
    write("fixtures/semantic-neurons/new/labels.json", "{}");
    expect(run().errors).toEqual([
      "fixtures/semantic-neurons/new/labels.json: not an approved public test input",
    ]);
    unlinkSync(join(root, "fixtures/semantic-neurons/new/labels.json"));
    write("fixtures/semantic-neurons/new/README.md", "documentation needs no digest");
    // A file named only ".md" has no suffix, as Python reads it, so it needs approval.
    write("fixtures/semantic-neurons/new/.md", "x");
    expect(run().errors).toEqual([
      "fixtures/semantic-neurons/new/.md: not an approved public test input",
    ]);
    unlinkSync(join(root, "fixtures/semantic-neurons/new/.md"));
    write("docs/reference/results.bin", "x".repeat(4096));
    expect(run().errors).toEqual([]);
    write("docs/reference/results.bin", "x".repeat(4097));
    expect(run().errors).toEqual([
      "docs/reference/results.bin: 4097 bytes exceeds public size limit 4096",
    ]);
    // Bytes, not characters.
    write("docs/reference/results.bin", "é".repeat(2049));
    expect(run().errors).toEqual([
      "docs/reference/results.bin: 4098 bytes exceeds public size limit 4096",
    ]);
  });

  test("a size exception raises the limit and must give a reason", () => {
    const p = policy();
    p.size_exceptions["docs/reference/big.bin"] = { max_bytes: 5000, reason: "a reviewed corpus" };
    write(POLICY, p);
    write("docs/reference/big.bin", "x".repeat(5000));
    expect(run().errors).toEqual([]);
    write("docs/reference/big.bin", "x".repeat(5001));
    expect(run().errors).toEqual([
      "docs/reference/big.bin: 5001 bytes exceeds public size limit 5000",
    ]);
    p.size_exceptions["docs/reference/big.bin"] = { max_bytes: 6000 };
    write(POLICY, p);
    expect(run().errors).toEqual(["docs/reference/big.bin: size exception lacks rationale"]);
    // An empty exception is no exception, as in Python.
    p.size_exceptions["docs/reference/big.bin"] = {};
    write(POLICY, p);
    expect(run().errors).toEqual([
      "docs/reference/big.bin: 5001 bytes exceeds public size limit 4096",
    ]);
  });

  test("approved test inputs are pinned by digest and must exist", () => {
    const name = "fixtures/semantic-neurons/trial/chunks.jsonl";
    const p = policy();
    p.semantic_neuron_test_inputs[name] = { sha256: sha("{}\n") };
    write(POLICY, p);
    expect(run().errors).toEqual([`${name}: required public test input missing`]);
    write(name, "{}\n");
    expect(run()).toMatchObject({ errors: [], public_test_inputs: 1 });
    write(name, "{} \n");
    expect(run().errors).toEqual([`${name}: public test input changed; review its policy entry`]);
  });

  test("a compiler cache cannot be required as a public fixture", () => {
    const name = "fixtures/semantic-neurons/trial/__pycache__/score.pyc";
    const p = policy();
    p.semantic_neuron_test_inputs[name] = { sha256: sha("cache") };
    write(POLICY, p);
    write(name, "cache");
    expect(run().errors).toContain("Public test input policy contains an invalid fixture path");
  });

  test("real origins and credential shapes are rejected without echo", () => {
    for (const value of [
      `https://example-test.${"up.railway.app"}`,
      `ghp_${"A".repeat(36)}`,
      `github_pat_${"A".repeat(40)}`,
      `dckr_pat_${"A".repeat(20)}`,
      `sk-proj-${"A".repeat(30)}`,
      `-----BEGIN OPENSSH ${"PRIVATE KEY"}-----`,
    ]) {
      write("docs/reference/example.md", value);
      const errors = run().errors;
      expect([value, errors.length]).toEqual([value, 1]);
      expect(String(errors)).not.toContain(value);
    }
    for (const value of [
      "https://example.up.railway.application",
      `xghp_${"A".repeat(36)}`,
      `ghp_${"A".repeat(29)}`,
      `ask-${"A".repeat(30)}`,
    ]) {
      write("docs/reference/example.md", value);
      expect([value, run().errors]).toEqual([value, []]);
    }
  });

  test("configuration naming a home directory is rejected without echo", () => {
    const home = ["/Users/", "qz7/"].join("");
    for (const [name, value] of [
      ["ui/.npmrc", `cache=${home}work/ui/.npm-cache\n`],
      ["config/app.toml", `path = "/home/qz7/data"\n`],
      ["deploy/values.yaml", `dir: '/home/qz7/x'\n`],
      ["settings.json", JSON.stringify({ cache: "C:\\Users\\qz7\\cache" })],
      [".env.example", `DATA=${home}store\n`],
    ] as [string, string][]) {
      write(name, value);
      const errors = run().errors;
      expect([name, errors.length]).toEqual([name, 1]);
      expect(String(errors)).toContain(name);
      expect(String(errors)).not.toContain("qz7");
      rmSync(join(root, name));
    }
    for (const [name, value] of [
      ["ui/.npmrc", "fund=false\naudit=false\n"],
      ["config/app.toml", 'path = "./data" # or $HOME/data\n'],
      ["deploy/values.yaml", "dir: /var/lib/cognigraph\nhome: /home\n"],
      ["docs/reference/example.md", `run from ${home}work\n`],
    ] as [string, string][]) {
      write(name, value);
      expect([name, run().errors]).toEqual([name, []]);
      rmSync(join(root, name));
    }
  });

  test("docs/ holds only the listed developer documentation", () => {
    const allowed = [
      "docs/README.md",
      "docs/reference/cgql.md",
      "docs/reference/deep/er/page.md",
      "docs/research/benchmarks/run.md",
      "documentation/notes.md",
      "crates/docs/decisions/x.md",
    ];
    for (const name of allowed) write(name, "page");
    expect(run().errors).toEqual([]);
    const refused = [
      "docs/issues/CG-1.md",
      "docs/decisions/decision_x.md",
      "docs/changelog/2026-01-02-x.md",
      "docs/plans/roadmap.md",
      "docs/evidence/catalog.json",
      "docs/implementation-plan.md",
      "docs/research/experiments/run.md",
      "docs/research/benchmarks.md",
      "docs/README.mdx",
      "docs/reference.md",
      "docs/referenceX/page.md",
      "docs/notes.md",
    ];
    for (const name of refused) write(name, "record");
    const errors = run().errors;
    expect(errors.length).toBe(refused.length);
    for (const name of refused)
      expect(errors).toContain(
        `${name}: docs/ holds developer documentation only; internal records belong in the private records repository`,
      );
    // A private record force-added to the public index is refused too.
    const forced = check(root, files(root)).errors;
    expect(forced.some((e) => e.startsWith("docs/private/evidence/trial.md: docs/ holds"))).toBe(
      true,
    );
  });

  test("internal records are refused inside allowed folders and outside docs", () => {
    for (const name of [
      "docs/architecture/components.md",
      "docs/architecture/design-notes.md",
      "docs/architecture/design-notesX/page.md",
      "ui/TODO.md.tsx",
      "ui/src/TODO.md",
      "crates/ui/TODO.md",
      "TODO.md",
    ])
      write(name, "page");
    expect(run().errors).toEqual([]);
    const refused = [
      "docs/architecture/design-notes/README.md",
      "docs/architecture/design-notes/deep/er/note.md",
      "ui/TODO.md",
    ];
    for (const name of refused) write(name, "record");
    const errors = run().errors;
    expect(errors.length).toBe(refused.length);
    for (const name of refused)
      expect(errors).toContain(
        `${name}: internal record; it belongs in the private records repository`,
      );
  });

  test("source and documentation do not name tickets or decision records", () => {
    const allowed: Record<string, string> = {
      "crates/a/src/lib.rs":
        "// CG-N tickets are private; see ACG-1x, CG- 12 and CG-x9.\nlet expected_promotion_head_decision_id = decision_2;\n",
      "docs/reference/page.md":
        "The decision_index.md.bak and decision_.md names are not records.\n",
      "docs/reference/more.md": "decision_x.mdx and decision_x.md_old are other files.\n",
      "scripts/issue.ts": 'const ID = "CG-12";\n',
      "scripts/tests/issue-registry.test.ts": 'expect(rows).toContain("CG-7"); // decision_x.md\n',
    };
    for (const [name, text] of Object.entries(allowed)) write(name, text);
    expect(run().errors).toEqual([]);
    const refused: Record<string, string> = {
      "crates/a/src/gate.rs": "//! CG-104: the sandbox.\n",
      "crates/a/tests/t.rs": 'let reason = "kept by (CG-9)";\n',
      "docs/reference/guide.md": "See decision_cgql_v2.md.\n",
      "docs/reference/end.md": "the last word is decision_end.md",
      "deploy/values.yaml": "# fixed in CG-2817\n",
      "scripts/issue.tsx": "CG-1\n",
      "scripts/testsX/t.py": "# decision_a1_b.md\n",
      "crates/a/src/accent.rs": "// é CG-3 after a non-ASCII byte\n",
    };
    for (const [name, text] of Object.entries(refused)) write(name, text);
    const errors = run().errors;
    expect(errors.length).toBe(Object.keys(refused).length);
    for (const name of Object.keys(refused))
      expect(errors).toContain(`${name}: names an internal ticket or decision record`);
    expect(errors.some((e) => e.includes("CG-104") || e.includes("decision_cgql"))).toBe(false);
  });

  test("a ticket number in lower case or with an underscore is refused; cgql and the like are not", () => {
    write(
      "crates/a/src/words.rs",
      "// cgql, CGQL_2, cgroup, cg-x, acg12, xcg_5 and cg 12 are not ticket numbers.\n",
    );
    expect(run().errors).toEqual([]);
    const refused: Record<string, string> = {
      "clients/t/test/live.ts": 'const docs = "cg84_docs";\n',
      "crates/a/tests/ids.rs": 'let space = "cg112";\n',
      "scripts/probe.ts": 'mkdtempSync("cg45-live-");\n',
      "crates/a/tests/upper.rs": 'assert_eq!(title, "CG45");\n',
      "docs/reference/forms.md": "Named cg-12 and cg_7.\n",
      "crates/a/tests/glued.rs": 'let marker = "cg113_marker";\n',
    };
    for (const [name, text] of Object.entries(refused)) write(name, text);
    const errors = run().errors;
    expect(errors.length).toBe(Object.keys(refused).length);
    for (const name of Object.keys(refused))
      expect(errors).toContain(`${name}: names an internal ticket or decision record`);
  });

  test("fixed bytes carrying a ticket number pass only as listed, with a reason, while present", () => {
    const p = policy();
    p.ticket_number_fixed_bytes = {
      "crates/a/tests/legacy.rs": {
        literals: ["legacy-CG83-"],
        reason: "Argon2 0.5.3 hash fixture",
      },
    };
    write(POLICY, p);
    write("crates/a/tests/legacy.rs", 'verify("legacy-CG83-\u0394!");\n');
    expect(run().errors).toEqual([]);
    write("crates/a/tests/legacy.rs", 'verify("legacy-CG83-\u0394!"); let other = "cg84";\n');
    expect(run().errors).toEqual([
      "crates/a/tests/legacy.rs: names an internal ticket or decision record",
    ]);
    write("crates/a/tests/legacy.rs", 'verify("renamed");\n');
    expect(run().errors).toEqual([
      "crates/a/tests/legacy.rs: fixed ticket-number bytes `legacy-CG83-` are gone; remove the exemption",
    ]);
    p.ticket_number_fixed_bytes["crates/a/tests/legacy.rs"].reason = "";
    write(POLICY, p);
    write("crates/a/tests/legacy.rs", 'verify("legacy-CG83-\u0394!");\n');
    expect(run().errors).toEqual([
      "crates/a/tests/legacy.rs: fixed ticket-number bytes lack a rationale",
    ]);
    write("crates/a/tests/other.rs", 'verify("legacy-CG83-x");\n');
    expect(run().errors).toContain(
      "crates/a/tests/other.rs: names an internal ticket or decision record",
    );
  });

  test("binary content is searched as bytes", () => {
    write(
      "assets/blob.bin",
      new Uint8Array([0xff, 0xfe, ...new TextEncoder().encode("CG-77"), 0x00]),
    );
    expect(run().errors).toEqual(["assets/blob.bin: names an internal ticket or decision record"]);
  });

  test("a policy without a list it needs is not read as an empty one", () => {
    const p = policy();
    for (const key of [
      "internal_records",
      "internal_reference_exempt",
      "ticket_number_fixed_bytes",
      "semantic_neuron_test_inputs",
    ]) {
      const broken = Object.fromEntries(Object.entries(p).filter(([name]) => name !== key));
      write(POLICY, broken);
      let error: unknown;
      try {
        run();
      } catch (caught) {
        error = caught;
      }
      expect([key, error instanceof PyError && error.type]).toEqual([key, "KeyError"]);
    }
  });
});

describe("evidence catalog", () => {
  test("private byte tampering is detected", () => {
    expect(run(true).private_originals_verified).toBe(1);
    writeFileSync(join(priv, entry.archive_path), "altered capture!");
    expect(run(true).errors).toEqual([`${original}: private original disagrees with catalog`]);
    // The same length, other bytes.
    writeFileSync(join(priv, entry.archive_path), "preserved captura");
    expect(run(true).errors).toEqual([`${original}: private original disagrees with catalog`]);
  });

  test("a private original outside the private root is refused", () => {
    const outside = join(temp, "outside.json");
    writeFileSync(outside, body);
    rmSync(join(priv, entry.archive_path));
    symlinkSync(outside, join(priv, entry.archive_path));
    expect(run(true).errors).toEqual([`${original}: missing or unsafe private original`]);
    // A sibling folder whose name starts with the private root's is outside it too.
    const sibling = join(`${priv}-sibling`, "capture.json");
    mkdirSync(dirname(sibling), { recursive: true });
    writeFileSync(sibling, body);
    rmSync(join(priv, entry.archive_path));
    symlinkSync(sibling, join(priv, entry.archive_path));
    expect(run(true).errors).toEqual([`${original}: missing or unsafe private original`]);
  });

  test("catalog paths, duplicates and descriptors are checked", () => {
    entry.archive_path = "../outside";
    write(CATALOG, catalog);
    expect(run().errors).toEqual([`${original}: incorrect archive path or access classification`]);
    entry.archive_path = `archives/2026-09-13-public-boundary/original/${original}`;
    catalog.artifacts.push({ ...entry });
    write(CATALOG, catalog);
    expect(run().errors).toEqual([`${original}: incorrect or duplicate artifact identity`]);
    catalog.artifacts.pop();
    write(CATALOG, catalog);
    write("docs/private/evidence/trial.md", "# Unsupported success claim\n");
    expect(run().errors).toEqual([`${original}: package descriptor disagrees with catalog`]);
    rmSync(join(root, "docs/private/evidence/trial.md"));
    expect(run().errors).toEqual([`${original}: missing package descriptor`]);
  });

  test("a descriptor section ends at the next heading, and Windows line ends are read as Python reads text", () => {
    write("docs/private/evidence/trial.md", descriptor(entry).replaceAll("\n", "\r\n"));
    expect(run().errors).toEqual([]);
    const other = `## Artifact ${"0".repeat(20)}\n\n- Bytes: ${entry.bytes}\n`;
    const split = `# Trial\n\n## Artifact ${entry.id}\n\n\`${original}\`\n\n- SHA-256: \`${entry.sha256}\`\n${other}`;
    write("docs/private/evidence/trial.md", split);
    expect(run().errors).toEqual([`${original}: package descriptor disagrees with catalog`]);
    write("docs/private/evidence/trial.md", descriptor(entry).trimEnd());
    expect(run().errors).toEqual([`${original}: package descriptor disagrees with catalog`]);
  });

  test("identity, access, digest, size and package are validated", () => {
    const cases: [Loose, string[]][] = [
      [{ id: "0".repeat(20) }, [`${original}: incorrect or duplicate artifact identity`]],
      [{ access: "public" }, [`${original}: incorrect archive path or access classification`]],
      [
        { sha256: "A".repeat(64) },
        [`${original}: invalid SHA-256`, `${original}: package descriptor disagrees with catalog`],
      ],
      [
        { bytes: -1 },
        [
          `${original}: invalid byte length`,
          `${original}: package descriptor disagrees with catalog`,
        ],
      ],
      [{ package: "../trial" }, [`${original}: unsafe package name`]],
      [{ package: ".." }, [`${original}: unsafe package name`]],
      [{ original_path: "/abs" }, ["Unsafe original evidence path"]],
    ];
    for (const [change, errors] of cases) {
      catalog.artifacts = [{ ...entry, ...change }];
      write(CATALOG, catalog);
      expect([change, run().errors]).toEqual([change, errors]);
    }
  });

  test("a byte length must be a JSON integer, not a float or a boolean", () => {
    for (const bytes of ["17.0", "true", '"17"']) {
      const text = JSON.stringify({ ...catalog, artifacts: [{ ...entry, bytes: 0 }] }).replace(
        '"bytes":0',
        `"bytes":${bytes}`,
      );
      write(CATALOG, text);
      expect([bytes, run().errors[0]]).toEqual([bytes, `${original}: invalid byte length`]);
    }
  });

  test("a package that is not text stops the check, as Python's TypeError did", () => {
    catalog.artifacts = [{ ...entry, package: 7 }];
    write(CATALOG, catalog);
    let error: unknown;
    try {
      run();
    } catch (caught) {
      error = caught;
    }
    expect(error instanceof PyError && error.type).toBe("TypeError");
  });

  test("the schema and repository are checked", () => {
    write(CATALOG, { ...catalog, schema: "v0", repository: "someone/else" });
    expect(run().errors).toEqual([
      "Unknown evidence catalog schema",
      "Unexpected private evidence repository",
    ]);
  });

  test("the published variant is compared when the catalog names one", () => {
    const variant = join(priv, "archives/2026-09-13-public-boundary/published-v2.7.11", original);
    mkdirSync(dirname(variant), { recursive: true });
    writeFileSync(variant, "older capture");
    catalog.artifacts = [
      { ...entry, published_v2_7_11_variant: { bytes: 13, sha256: sha("older capture") } },
    ];
    write(CATALOG, catalog);
    expect(run(true).errors).toEqual([]);
    catalog.artifacts = [
      { ...entry, published_v2_7_11_variant: { bytes: 13, sha256: sha("other") } },
    ];
    write(CATALOG, catalog);
    expect(run(true).errors).toEqual([`${original}: published variant mismatch`]);
    rmSync(variant);
    expect(run(true).errors).toEqual([`${original}: published variant mismatch`]);
    // Without a private check the variant is not read.
    expect(run().errors).toEqual([]);
  });

  test("a checkout without the private records skips the catalog and still guards the tree", () => {
    rmSync(join(root, "docs/private"), { recursive: true });
    const report = run();
    expect(report).toEqual({
      candidate_files: 1,
      public_test_inputs: 0,
      evidence_catalog_checked: false,
      confidential_names: "skipped",
      errors: [],
    });
    write("docs/decisions/decision_x.md", "record");
    expect(run().errors.length).toBe(1);
    unlinkSync(join(root, "docs/decisions/decision_x.md"));
    // Verifying archived originals without the catalog that names them cannot pass.
    expect(run(true).errors).toEqual([
      "The private archive check needs the evidence catalog in docs/private/",
    ]);
  });
});

describe("command line", () => {
  function cli(args: string[], cwd = temp) {
    const result = Bun.spawnSync(["bun", SCRIPT, ...args], { cwd, stdout: "pipe", stderr: "pipe" });
    return { code: result.exitCode, out: result.stdout.toString(), err: result.stderr.toString() };
  }
  function gitRepo() {
    Bun.spawnSync(["git", "init", "-q"], { cwd: root });
    writeFileSync(join(root, ".gitignore"), "docs/private/\n");
  }

  test("prints Python's two-space JSON and exits 0 when clean", () => {
    gitRepo();
    const { code, out } = cli(["--root", root]);
    expect(code).toBe(0);
    expect(out).toBe(
      `${JSON.stringify(
        {
          candidate_files: 2,
          public_test_inputs: 0,
          evidence_catalog_checked: true,
          confidential_names: "skipped",
          errors: [],
          private_artifact_descriptors: 1,
          private_originals_verified: 0,
          private_archive_check_requested: false,
        },
        null,
        2,
      )}\n`,
    );
    expect(cli(["--root", root, "--private-root", priv]).out).toContain(
      '"private_originals_verified": 1',
    );
  });

  test("findings exit 1 and non-ASCII names are escaped as Python escapes them", () => {
    gitRepo();
    write("docs/notes-é.md", "record");
    const { code, out } = cli(["--root", root]);
    expect(code).toBe(1);
    expect(out).toContain('"docs/notes-\\u00e9.md: docs/ holds developer documentation only;');
  });

  test("a check that cannot complete names only the error type", () => {
    gitRepo();
    write(POLICY, "{not json");
    expect(cli(["--root", root])).toMatchObject({
      code: 1,
      out: `${JSON.stringify({ errors: ["Public distribution check could not complete: JSONDecodeError"] }, null, 2)}\n`,
    });
    rmSync(join(root, POLICY));
    expect(cli(["--root", root]).out).toContain("could not complete: FileNotFoundError");
    write(POLICY, { max_file_bytes: 1 });
    expect(cli(["--root", root]).out).toContain("could not complete: KeyError");
    const plain = join(temp, "not-a-repo");
    mkdirSync(join(plain, "scripts/policies"), { recursive: true });
    writeFileSync(join(plain, POLICY), JSON.stringify({ semantic_neuron_test_inputs: {} }));
    expect(cli(["--root", plain]).out).toContain("could not complete: CalledProcessError");
  });

  test("bad arguments exit 2 with argparse's message", () => {
    const result = cli(["--bogus"]);
    expect(result.code).toBe(2);
    expect(result.err.split("\n").at(-2)).toBe(
      "check-public-distribution.ts: error: unrecognized arguments: --bogus",
    );
    expect(cli(["--root"]).err).toContain("error: argument --root: expected one argument");
    const help = cli(["-h"]);
    expect(help.code).toBe(0);
    expect(help.out).toContain("Check the public working-tree candidate");
  });
});
