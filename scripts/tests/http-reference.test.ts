// The HTTP reference lists every OpenAPI route once, and each route table
// states the edition that serves it, consistent with the server's list of
// Enterprise-only paths.
import { describe, expect, test } from "bun:test";
import { join, resolve } from "node:path";
import {
  checkReference,
  enterprisePrefixes,
  isEnterprisePath,
  openapiRoutes,
  referenceSections,
} from "../lib/http-reference";

const ROOT = resolve(import.meta.dir, "../..");

const RUST = `pub fn enterprise_path(path: &str) -> bool {
    [
        "/health/jobs",
        "/api/jobs",
    ]
    .iter()
    .any(|prefix| path == *prefix)
}`;

const OPENAPI = `
openapi: 3.0.3
paths:
  /health:
    get: {summary: health}
  /api/jobs:
    get: {summary: list}
    post: {summary: submit}
  /api/jobs/{id}:
    parameters: []
    get: {summary: read}
  /api/items/{key}/accept:
    post: {summary: a}
  /api/items/{key}/reject:
    post: {summary: r}
`;

const REFERENCE = `# HTTP API reference

### Health
**Edition:** Community and Enterprise

| Method | Path | Description |
|---|---|---|
| GET | \`/health\` | Health |

### Jobs (graph scopes)
**Edition:** Enterprise

| Method | Path | Description |
|---|---|---|
| GET | \`/api/jobs\` | List |
| POST | \`/api/jobs\` | Submit |
| GET | \`/api/jobs/{id}\` | Read |

### Items
**Edition:** Community and Enterprise

| Method | Path | Description |
|---|---|---|
| POST | \`/api/items/{key}/accept\\|reject\` | Transitions |

### Statuses
Prose without a route table needs no edition.
`;

describe("parsing", () => {
  test("Enterprise prefixes come from the server's list", () => {
    expect(enterprisePrefixes(RUST)).toEqual(["/health/jobs", "/api/jobs"]);
  });

  test("a prefix covers itself and the paths below it, not a longer name", () => {
    const prefixes = ["/api/jobs"];
    expect(isEnterprisePath("/api/jobs", prefixes)).toBe(true);
    expect(isEnterprisePath("/api/jobs/{id}", prefixes)).toBe(true);
    expect(isEnterprisePath("/api/jobsx", prefixes)).toBe(false);
  });

  test("OpenAPI routes are method and path, ignoring other keys", () => {
    expect([...openapiRoutes(OPENAPI)].sort()).toEqual([
      "GET /api/jobs",
      "GET /api/jobs/{id}",
      "GET /health",
      "POST /api/items/{key}/accept",
      "POST /api/items/{key}/reject",
      "POST /api/jobs",
    ]);
  });

  test("sections carry their edition and expand a|b alternatives", () => {
    const sections = referenceSections(REFERENCE);
    expect(sections.map((s) => [s.heading, s.edition, s.routes])).toEqual([
      ["Health", "both", ["GET /health"]],
      [
        "Jobs (graph scopes)",
        "enterprise",
        ["GET /api/jobs", "POST /api/jobs", "GET /api/jobs/{id}"],
      ],
      ["Items", "both", ["POST /api/items/{key}/accept", "POST /api/items/{key}/reject"]],
      ["Statuses", null, []],
    ]);
  });
});

describe("checking", () => {
  const prefixes = enterprisePrefixes(RUST);

  test("a consistent reference has no problems", () => {
    expect(checkReference(REFERENCE, OPENAPI, prefixes)).toEqual([]);
  });

  test("a route missing from the reference is named", () => {
    const reference = REFERENCE.replace("| GET | `/api/jobs/{id}` | Read |\n", "");
    expect(checkReference(reference, OPENAPI, prefixes)).toEqual([
      "GET /api/jobs/{id} is in openapi.yaml but not in the reference",
    ]);
  });

  test("a route the server does not have is named", () => {
    const reference = REFERENCE.replace(
      "| GET | `/health` | Health |",
      "| GET | `/health` | Health |\n| GET | `/healthz` | Gone |",
    );
    expect(checkReference(reference, OPENAPI, prefixes)).toEqual([
      "GET /healthz is in the reference but not in openapi.yaml",
    ]);
  });

  test("a route listed twice is named", () => {
    const reference = REFERENCE.replace(
      "| GET | `/health` | Health |",
      "| GET | `/health` | Health |\n| GET | `/health` | Again |",
    );
    expect(checkReference(reference, OPENAPI, prefixes)).toEqual(["GET /health is listed 2 times"]);
  });

  test("a route table without an edition is named", () => {
    const reference = REFERENCE.replace(
      "### Health\n**Edition:** Community and Enterprise\n",
      "### Health\n",
    );
    expect(checkReference(reference, OPENAPI, prefixes)).toEqual([
      'section "Health" lists routes but states no edition',
    ]);
  });

  test("an Enterprise-only route in a both-editions section is named, and the reverse", () => {
    const swapped = REFERENCE.replace(
      "**Edition:** Enterprise\n",
      "**Edition:** Community and Enterprise\n",
    ).replace(
      "### Health\n**Edition:** Community and Enterprise",
      "### Health\n**Edition:** Enterprise",
    );
    expect(checkReference(swapped, OPENAPI, prefixes)).toEqual([
      'GET /health is in both editions but section "Health" says Enterprise',
      'GET /api/jobs is Enterprise-only but section "Jobs (graph scopes)" says both editions',
      'POST /api/jobs is Enterprise-only but section "Jobs (graph scopes)" says both editions',
      'GET /api/jobs/{id} is Enterprise-only but section "Jobs (graph scopes)" says both editions',
    ]);
  });
});

test("the repository's HTTP reference matches openapi.yaml and the edition list", async () => {
  const problems = checkReference(
    await Bun.file(join(ROOT, "docs/reference/http-api.md")).text(),
    await Bun.file(join(ROOT, "crates/cognigraph-server/openapi.yaml")).text(),
    enterprisePrefixes(
      await Bun.file(join(ROOT, "crates/cognigraph-server/src/edition_paths.rs")).text(),
    ),
  );
  expect(problems).toEqual([]);
});
