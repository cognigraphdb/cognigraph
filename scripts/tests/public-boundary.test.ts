// The public-boundary rules shared by the three public repositories: ticket and
// decision-record names, paths into the private records, Google Cloud project ids
// and the private list of confidential names. The list lives only in the records
// checkout; without it the name check reports "skipped", never "passed".
import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative } from "node:path";
import { checkSiblings, checkTree, EXEMPTIONS, PLACEHOLDERS } from "../check-public-boundary";
import { check, POLICY } from "../check-public-distribution";
import {
  CONFIDENTIAL_LIST,
  CONFIDENTIAL_SCHEMA,
  type Confidential,
  confidentialHits,
  gcpProjectIds,
  INTERNAL_REFERENCE,
  isBinary,
  loadConfidential,
  PRIVATE_PATH,
} from "../lib/public-boundary";

const LIST: Confidential = { names: ["Acme Pharma", "Zentrix"], projects: ["acme-prod-42"] };

let temp: string;
beforeEach(() => {
  temp = mkdtempSync(join(tmpdir(), "public-boundary-"));
});
afterEach(() => {
  rmSync(temp, { recursive: true, force: true });
});

function write(root: string, name: string, value: string | Uint8Array) {
  const path = join(root, name);
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, value);
}
const files = (dir: string) =>
  readdirSync(dir, { recursive: true })
    .map(String)
    .filter((name) => statSync(join(dir, name)).isFile())
    .map((name) => relative(dir, join(dir, name)).split("\\").join("/"));

describe("rules", () => {
  test("ticket numbers and decision-record names, but not words like cgql", () => {
    for (const text of ["see CG-12", "cg_7", "Cg9 fixed", "decision_x_y.md"]) {
      expect(INTERNAL_REFERENCE.test(text), text).toBe(true);
    }
    for (const text of ["cgql query", "CGQL", "abcg-1", "decision_x.mdx"]) {
      expect(INTERNAL_REFERENCE.test(text), text).toBe(false);
    }
  });

  test("paths into the private records and the withdrawn design notes", () => {
    for (const text of [
      "docs/private/issues/README.md",
      "(../docs/decisions/x.md)",
      "docs/architecture/design-notes/read-replicas.md",
    ]) {
      expect(PRIVATE_PATH.test(text), text).toBe(true);
    }
    for (const text of ["docs/architecture/native-storage.md", "private/docs", "design notes"]) {
      expect(PRIVATE_PATH.test(text), text).toBe(false);
    }
  });

  test("project ids are read only in a project position, and placeholders pass", () => {
    const text = [
      "https://aiplatform.googleapis.com/v1/projects/acme-prod-42/locations/eu",
      "COGNIGRAPH_GEMINI_VERTEX_PROJECT=team-ml-7",
      'VERTEX_PROJECT: "other-one"',
      "gcloud config set --project=billing-xyz",
      "gcloud run deploy --project  third-proj",
      '{"project_id": "fourth-proj"}',
      '{"projectId": "fifth-proj"}',
      "projects/synthetic-project and projects/{project} and projects/p1",
      "a well-known hyphenated-word on its own",
    ].join("\n");
    expect(gcpProjectIds(text, ["synthetic-project"])).toEqual([
      "acme-prod-42",
      "team-ml-7",
      "other-one",
      "billing-xyz",
      "third-proj",
      "fourth-proj",
      "fifth-proj",
    ]);
    // An id must look like one: 6 to 30 characters, starting with a letter.
    expect(gcpProjectIds("projects/abc projects/9starts projects/trailing-", [])).toEqual([]);
  });

  test("names match whole words in any case and across spaces or hyphens; ids match exactly", () => {
    expect(confidentialHits("Work for ACME   pharma began", LIST)).toEqual(["name #1"]);
    expect(confidentialHits("acme-pharma", LIST)).toEqual(["name #1"]);
    expect(confidentialHits("Zentrix.", LIST)).toEqual(["name #2"]);
    expect(confidentialHits("Zentrixes AcmePharma xZentrix", LIST)).toEqual([]);
    expect(confidentialHits("bucket acme-prod-42-logs", LIST)).toEqual(["project #1"]);
  });

  test("a NUL byte in the first 8 KiB marks a file binary", () => {
    expect(isBinary(new Uint8Array([0x89, 0x50, 0x00, 0x47]))).toBe(true);
    expect(isBinary(new TextEncoder().encode("plain text"))).toBe(false);
  });
});

describe("the private list", () => {
  const list = (value: object | string) =>
    write(temp, CONFIDENTIAL_LIST, typeof value === "string" ? value : JSON.stringify(value));

  test("absent means skipped, not an empty list", () => {
    expect(loadConfidential(temp)).toBeNull();
  });

  test("a readable list loads", () => {
    list({ schema: CONFIDENTIAL_SCHEMA, names: ["Zentrix"], gcp_projects: ["acme-prod-42"] });
    expect(loadConfidential(temp)).toEqual({ names: ["Zentrix"], projects: ["acme-prod-42"] });
  });

  test("a list that cannot be trusted fails instead of passing", () => {
    for (const [value, message] of [
      ["{not json", /JSON|Unexpected|parse/i],
      [{ schema: "other", names: [], gcp_projects: [] }, /schema/],
      [{ schema: CONFIDENTIAL_SCHEMA, names: "Zentrix", gcp_projects: [] }, /names/],
      [{ schema: CONFIDENTIAL_SCHEMA, names: [" Zentrix"], gcp_projects: [] }, /names/],
      [{ schema: CONFIDENTIAL_SCHEMA, names: ["Zentrix"] }, /gcp_projects/],
      [{ schema: CONFIDENTIAL_SCHEMA, names: ["BI"], gcp_projects: [] }, /shorter than 4/],
    ] as const) {
      list(value);
      expect(() => loadConfidential(temp)).toThrow(message);
    }
  });
});

describe("this repository", () => {
  let root: string;
  beforeEach(() => {
    root = join(temp, "code");
    write(
      root,
      POLICY,
      JSON.stringify({
        max_file_bytes: 4096,
        size_exceptions: {},
        private_capture_prefixes: [],
        private_capture_filenames: [],
        public_documentation: ["docs/README.md"],
        internal_records: [],
        internal_reference_exempt: ["scripts/tests/issue-registry.test.ts"],
        internal_path_exempt: ["AGENTS.md", "scripts/"],
        gcp_project_placeholders: ["synthetic-project"],
        gcp_project_exempt: ["scripts/tests/rules.test.ts"],
        ticket_number_fixed_bytes: {},
        semantic_neuron_test_inputs: {},
      }),
    );
  });
  const run = (confidential: Confidential | null) =>
    check(root, files(root), undefined, confidential);

  test("a private path is refused in product files and allowed in contributor files", () => {
    write(root, "deploy/values.yaml", "# see docs/architecture/design-notes/x.md\n");
    write(root, "AGENTS.md", "Records live in docs/private/.\n");
    write(root, "scripts/check.ts", '"docs/private/"\n');
    expect(run(null).errors).toEqual([
      "deploy/values.yaml: points into the private records or withdrawn design notes",
    ]);
  });

  test("ticket numbers are allowed only in the listed tests, not in any file under scripts/tests/", () => {
    write(root, "scripts/tests/issue-registry.test.ts", "CG-7\n");
    write(root, "scripts/tests/other.test.ts", "CG-7\n");
    expect(run(null).errors).toEqual([
      "scripts/tests/other.test.ts: names an internal ticket or decision record",
    ]);
  });

  test("a real project id is refused, a placeholder passes, and only the listed test is exempt", () => {
    write(root, "docs/README.md", "VERTEX_PROJECT=synthetic-project\nprojects/acme-prod-42/\n");
    write(root, "scripts/tests/rules.test.ts", "projects/acme-prod-42/\n");
    expect(run(null).errors).toEqual([
      "docs/README.md: names a Google Cloud project (acme-prod-42); use a placeholder",
    ]);
  });

  test("confidential names are checked with the list and reported skipped without it", () => {
    write(root, "src/a.rs", "// pilot for Zentrix\n");
    const without = run(null);
    expect(without.confidential_names).toBe("skipped");
    expect(without.errors).toEqual([]);
    const withList = run(LIST);
    expect(withList.confidential_names).toBe("checked");
    expect(withList.errors).toEqual([
      "src/a.rs: contains confidential name #2 of the private list",
    ]);
  });

  test("the default reads the list from the records checkout", () => {
    write(root, "src/a.rs", "Acme Pharma\n");
    write(
      root,
      CONFIDENTIAL_LIST,
      JSON.stringify({ schema: CONFIDENTIAL_SCHEMA, names: ["Acme Pharma"], gcp_projects: [] }),
    );
    const names = files(root).filter((name) => !name.startsWith("docs/private/"));
    const report = check(root, names);
    expect(report.confidential_names).toBe("checked");
    expect(report.errors).toEqual(["src/a.rs: contains confidential name #1 of the private list"]);
  });
});

describe("the website and profile trees", () => {
  let site: string;
  beforeEach(() => {
    site = join(temp, "website");
    write(site, "src/page.tsx", "<p>An evidence-linked database</p>\n");
  });
  const tree = (confidential: Confidential | null = null) =>
    checkTree(site, confidential, files(site));

  test("a clean tree passes and says whether names were checked", () => {
    expect(tree()).toEqual({
      root: "website",
      status: "checked",
      files: 1,
      confidential_names: "skipped",
      errors: [],
    });
    expect(tree(LIST).confidential_names).toBe("checked");
  });

  test("every rule applies", () => {
    write(site, "design/a.md", "[record](../docs/decisions/decision_cgql_design.md)\n");
    write(site, "src/b.ts", 'const p = "projects/acme-prod-42";\n');
    write(site, "src/c.tsx", "Built with Zentrix\n");
    expect(tree(LIST).errors).toEqual([
      "design/a.md: names an internal ticket or decision record",
      "design/a.md: points into the private records or withdrawn design notes",
      "src/b.ts: names a Google Cloud project (acme-prod-42); use a placeholder",
      "src/b.ts: contains confidential project #1 of the private list",
      "src/c.tsx: contains confidential name #2 of the private list",
    ]);
  });

  test("the report lists files in path order, whatever order they are found in", () => {
    write(site, "src/c.tsx", "Built with Zentrix\n");
    write(site, "design/a.md", "CG-4\n");
    expect(checkTree(site, LIST, ["src/c.tsx", "design/a.md"]).errors).toEqual([
      "design/a.md: names an internal ticket or decision record",
      "src/c.tsx: contains confidential name #2 of the private list",
    ]);
  });

  test("binary files are not read as text", () => {
    write(site, "public/a.png", new Uint8Array([0x89, 0x00, ...new TextEncoder().encode("CG-1")]));
    expect(tree().errors).toEqual([]);
  });

  test("an exemption covers the rules a file tests, never confidential names", () => {
    write(site, "tests/links.test.ts", '"docs/private/issues/README.md" CG-3 Zentrix\n');
    write(
      site,
      EXEMPTIONS,
      JSON.stringify({ exempt: { "tests/links.test.ts": "tests the rule" } }),
    );
    expect(tree(LIST).errors).toEqual([
      "tests/links.test.ts: contains confidential name #2 of the private list",
    ]);
  });

  test("an exemption needs a reason and a file that exists", () => {
    write(site, EXEMPTIONS, JSON.stringify({ exempt: { "src/page.tsx": " ", "gone.ts": "x" } }));
    expect(tree().errors).toEqual([
      `${EXEMPTIONS}: src/page.tsx lacks a reason`,
      `${EXEMPTIONS}: gone.ts is not in the tree`,
    ]);
    write(site, EXEMPTIONS, JSON.stringify({ exempt: ["src/page.tsx"] }));
    expect(tree().errors).toEqual([`${EXEMPTIONS}: "exempt" must map paths to reasons`]);
  });

  test("siblings that are not checked out are reported skipped", () => {
    const code = join(temp, "code");
    mkdirSync(code);
    Bun.spawnSync(["git", "init", "-q"], { cwd: site });
    const reports = checkSiblings(code, null);
    expect(reports.map((r) => [r.root, r.status])).toEqual([
      ["website", "checked"],
      ["github-profile", "skipped"],
    ]);
  });

  test("the placeholders are this repository's policy list", () => {
    expect(PLACEHOLDERS).toContain("synthetic-project");
    expect(PLACEHOLDERS.every((id) => /^[a-z][a-z0-9-]{4,28}[a-z0-9]$/.test(id))).toBe(true);
  });
});
