// Native runtime checks on disposable stores with a loopback embedding stub.
//
// Run once per release edition. Captures contain assertions and hashes, never
// passwords, bearer tokens or exported authentication records. Existing
// captures are not overwritten. No backend selector or external database is
// configured.
//
// Usage: bun docs/verification/harnesses/native-runtime-http.ts \
//   --binary PATH --edition community|enterprise --output NEW.json
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import {
  embeddings,
  http,
  type Json,
  login,
  PASSWORD,
  statusOf,
  strictEnv,
  withServer,
} from "../../../scripts/lib/probe";

const REPO = resolve(import.meta.dir, "../../..");
export const HELPER = join(REPO, "scripts/lib/probe.ts");
export const MODES = ["memory", "resident-embedded", "resident-sidecar", "paged-sidecar"];

type Event = Record<string, unknown>;

export function digest(path: string): string {
  return createHash("sha256").update(readFileSync(path)).digest("hex");
}

export async function verify(
  binary: string,
  edition: string,
  mode: string,
  directory: string,
  providerUrl: string,
  env: Record<string, string> = strictEnv(),
) {
  const config: Record<string, string> = {
    COGNIGRAPH_EMBEDDING_PROVIDER: "openai",
    OPENAI_API_KEY: "synthetic",
    OPENAI_BASE_URL: providerUrl,
    COGNIGRAPH_QUERY_CACHE_ENABLED: "true",
    COGNIGRAPH_CGQL_MAX_SOURCE_ROWS: "4",
  };
  if (mode !== "memory") {
    const [storage, vector] = mode.split("-") as [string, string];
    Object.assign(config, {
      COGNIGRAPH_NATIVE_PATH: join(directory, "store.redb"),
      COGNIGRAPH_STORAGE_MODE: storage,
      COGNIGRAPH_VECTOR_MODE: vector,
    });
    // Only paged storage keeps a document cache; the server refuses it otherwise.
    if (storage === "paged") config.COGNIGRAPH_CACHE_BYTES = "1024";
  }
  const events: Event[] = [];

  function expect(label: string, condition: unknown) {
    if (!condition) throw new Error(`${mode}: ${label}`);
    events.push({ assertion: label, passed: true });
  }

  const query = "FOR d IN notes SORT d._key RETURN d._key";
  await withServer(binary, directory, config, env, async (base) => {
    const tokens: Record<string, string> = { admin: await login(base) };

    async function call(
      path: string,
      body?: unknown,
      method?: string,
      status = 200,
      actor = "admin",
    ): Promise<Json> {
      const value = await http(base, path, body, tokens[actor], method, status);
      events.push({
        path,
        method: method ?? (body !== undefined ? "POST" : "GET"),
        actor,
        expected_status: status,
        passed: true,
      });
      return value;
    }

    const health = await call("/health", undefined, undefined, 200, "anonymous");
    expect("Edition identity", health.edition === edition);
    await call("/api/documents?collection=notes", undefined, undefined, 401, "anonymous");
    for (const role of ["viewer", "script-runner"]) {
      await call("/api/users", { username: role, password: PASSWORD, role });
      tokens[role] = await login(base, role);
    }
    for (const [key, vector] of [
      ["a", [1, 0]],
      ["b", [0, 1]],
    ] as [string, number[]][]) {
      await call("/api/documents", {
        collection: "notes",
        _key: key,
        obsolete: true,
        title: key,
        content: key === "a" ? "anchor evidence" : "unrelated prose",
        embedding: vector,
      });
    }
    await call("/api/documents/notes/a", { title: "updated" }, "PATCH");
    const replaced = await call(
      "/api/documents/notes/b",
      { title: "replacement", content: "unrelated prose", embedding: [0, 1] },
      "PUT",
    );
    expect("Replacement removes omitted user fields", !("obsolete" in replaced));
    expect(
      "Viewer reads persisted update",
      (await call("/api/documents/notes/a", undefined, undefined, 200, "viewer")).title ===
        "updated",
    );
    await call("/api/documents/notes/a", { title: "forbidden" }, "PATCH", 403, "viewer");
    await call("/api/documents/_users/admin", undefined, undefined, 403);

    expect(
      "Parsed query rows",
      same((await call("/api/search/query", { query }, undefined, 200, "viewer")).results, [
        "a",
        "b",
      ]),
    );
    for (const language of ["aql", "unknown"]) {
      await call("/api/search/query", { query: "RETURN 1", language }, undefined, 403);
    }
    const denied = await call(
      "/api/search/query",
      { query: 'INSERT { _key: "forbidden" } INTO notes' },
      undefined,
      403,
    );
    expect(
      "Read endpoint rejects mutation before persistence",
      String(denied.error).includes("mutations are not allowed"),
    );
    await call("/api/documents/notes/forbidden", undefined, undefined, 404);
    await call("/api/query", { query: 'INSERT { _key: "q" } INTO work' });
    expect("Mutation persisted", (await call("/api/documents/work/q"))._key === "q");
    await call("/api/query", { query: "INSERT {} INTO work" }, undefined, 403, "viewer");
    expect(
      "Lua language identity",
      same(
        (await call("/api/lua/execute", { script: "return {graph.backend, graph.query_language}" }))
          .result,
        ["native", "cgql"],
      ),
    );
    expect(
      "Read-only Lua query",
      same(
        (
          await call(
            "/api/lua/execute",
            { script: "return graph.query('FOR d IN notes SORT d._key RETURN d._key')" },
            undefined,
            200,
            "script-runner",
          )
        ).result,
        ["a", "b"],
      ),
    );
    await call(
      "/api/lua/execute",
      { script: "return graph.create_document('work', {_key='denied'})" },
      undefined,
      403,
      "script-runner",
    );
    await call("/api/lua/execute", {
      script: "return graph.create_document('work', {_key='lua'})",
    });
    expect("Lua write persisted", (await call("/api/documents/work/lua"))._key === "lua");
    for (const path of ["/api/search/query", "/api/query"]) {
      const exhausted = await call(
        path,
        { query: "FOR n IN [1,2,3,4,5] RETURN n" },
        undefined,
        422,
      );
      expect(
        "HTTP source-row budget enforced",
        String(exhausted.error).includes("source row budget (4 rows)"),
      );
      expect(
        "HTTP budget refusal is typed",
        same(
          [exhausted.code, exhausted.budget, exhausted.limit, exhausted.unit],
          ["query_budget_exceeded", "source_rows", 4, "rows"],
        ),
      );
    }
    // graph.query() refusals keep the status and typed body of the query routes.
    const exhausted = await call(
      "/api/lua/execute",
      { script: "return graph.query('FOR n IN [1,2,3,4,5] RETURN n')" },
      undefined,
      422,
    );
    expect(
      "Lua source-row budget enforced",
      String(exhausted.error).includes("source row budget (4 rows)"),
    );
    expect(
      "Lua budget refusal is typed",
      same(
        [exhausted.code, exhausted.budget, exhausted.limit, exhausted.unit],
        ["query_budget_exceeded", "source_rows", 4, "rows"],
      ),
    );
    await call(
      "/api/batch",
      {
        ops: [
          { op: "insert", collection: "notes", doc: { _key: "rollback" } },
          { op: "insert", collection: "notes", doc: { _key: "a" } },
        ],
      },
      undefined,
      409,
    );
    await call("/api/documents/notes/rollback", undefined, undefined, 404);

    // Unique constraints hold on every write path and under races.
    const declared = await call("/api/collections/notes/indexes", { fields: ["title"] });
    expect(
      "Unique index declared",
      declared.index.name === "title_unique" && declared.index.unique === true,
    );
    expect("Unique index listed", (await call("/api/collections/notes/indexes")).count === 1);
    const violation = await call(
      "/api/documents",
      { collection: "notes", _key: "dup", title: "updated" },
      undefined,
      409,
    );
    expect(
      "Unique violation code",
      violation.code === "unique_violation" && String(violation.error).includes("title_unique"),
    );
    await call("/api/documents/notes/dup", undefined, undefined, 404);
    const cgql = await call(
      "/api/query",
      { query: 'INSERT { _key: "dup", title: "updated" } INTO notes' },
      undefined,
      409,
    );
    expect("CGQL unique violation is 409", cgql.code === "unique_violation");
    await call(
      "/api/batch",
      {
        ops: [
          { op: "insert", collection: "notes", doc: { _key: "batch1", title: "batch" } },
          { op: "insert", collection: "notes", doc: { _key: "batch2", title: "batch" } },
        ],
      },
      undefined,
      409,
    );
    await call("/api/documents/notes/batch1", undefined, undefined, 404);
    const statuses = await Promise.all(
      Array.from({ length: 6 }, (_, i) =>
        statusOf(
          base,
          "/api/documents",
          { collection: "notes", _key: `race${i}`, title: "race" },
          tokens.admin as string,
        ),
      ),
    );
    expect(
      "Concurrent violating writes admit exactly one",
      same(
        [...statuses].sort((x, y) => x - y),
        [200, 409, 409, 409, 409, 409],
      ),
    );
    events.push({
      path: "/api/documents",
      method: "POST",
      actor: "admin",
      expected_status: "one 200, five 409",
      passed: true,
    });
    const winners = (
      await call("/api/search/query", {
        query: 'FOR d IN notes FILTER d.title == "race" RETURN d._key',
      })
    ).results as string[];
    expect("Exactly one race winner stored", winners.length === 1);
    await call(`/api/documents/notes/${winners[0]}`, undefined, "DELETE");
    await call("/api/collections/notes/indexes/title_unique", undefined, "DELETE");
    expect("Dropped index is gone", (await call("/api/collections/notes/indexes")).count === 0);
    await call("/api/collections/notes/indexes", { fields: ["title"] });

    await call("/api/graph/relationships", {
      collection: "links",
      from: "notes/a",
      to: "notes/b",
      relation_type: "RELATES",
      confidence: 0.9,
    });
    const paths = await call("/api/graph/traverse", {
      start_vertex: "notes/a",
      edge_collection: "links",
      direction: "outbound",
      min_depth: 1,
      max_depth: 1,
      path_decay: 0.8,
    });
    expect(
      "Traversal depth and confidence",
      paths.count === 1 && paths.results[0].depth === 1 && close(paths.results[0].score, 0.72),
    );
    expect(
      "CGQL traversal",
      same(
        (
          await call("/api/search/query", {
            query: 'FOR v IN 1..1 OUTBOUND "notes/a" links RETURN v._key',
          })
        ).results,
        ["b"],
      ),
    );
    const text = await call("/api/search/text", {
      collection: "notes",
      query: "anchor",
      fields: ["content"],
    });
    expect("Native BM25", text.count === 1 && text.results[0].document._key === "a");
    const vector = await call("/api/search/vector", {
      collection: "notes",
      vector: [1, 0],
      threshold: 0.5,
    });
    expect(
      "Native vector retrieval",
      vector.count === 1 && vector.results[0].document._key === "a",
    );
    const hybrid = {
      query: "anchor",
      documents_collection: "notes",
      embeddings_collection: "notes",
      search_fields: ["content"],
      threshold: 0.5,
      limit: 1,
    };
    const result = await call("/api/search/hybrid", hybrid);
    expect(
      "Native hybrid retrieval",
      result.count === 1 && result.results[0].document_id === "notes/a" && !("bm25" in result),
    );
    expect("Hybrid cache reuse", (await call("/api/search/hybrid", hybrid)).cached === true);
    const snapshot = await call("/api/admin/export");
    expect(
      "Snapshot retains vectors",
      same(snapshot.collections.notes.documents.a.embedding, [1, 0]),
    );
    await call("/api/documents/notes/a", undefined, "DELETE");
    await call("/api/documents/notes/a", undefined, undefined, 404);
    await call("/api/admin/import", snapshot);
    tokens.admin = await login(base);
    expect("Snapshot restore", (await call("/api/documents/notes/a")).title === "updated");
  });

  await withServer(binary, directory, config, env, async (base) => {
    const token = await login(base);
    if (mode === "memory") {
      await http(base, "/api/documents/notes/a", undefined, token, undefined, 404);
      expect("Memory store is ephemeral", !existsSync(join(directory, "store.redb")));
    } else {
      const rows = (await http(base, "/api/search/query", { query }, token)).results;
      expect("Rows survive restart", same(rows, ["a", "b"]));
      expect(
        "Update survives restart",
        (await http(base, "/api/documents/notes/a", undefined, token)).title === "updated",
      );
      const found = await http(
        base,
        "/api/search/vector",
        { collection: "notes", vector: [1, 0], threshold: 0.5 },
        token,
      );
      expect(
        "Vectors survive restart",
        found.count === 1 && found.results[0].document._key === "a",
      );
      const edges = await http(
        base,
        "/api/search/query",
        { query: 'FOR v IN 1..1 OUTBOUND "notes/a" links RETURN v._key' },
        token,
      );
      expect("Edges survive restart", same(edges.results, ["b"]));
      expect(
        "Unique index survives restart",
        (await http(base, "/api/collections/notes/indexes", undefined, token)).count === 1,
      );
      await http(
        base,
        "/api/documents",
        { collection: "notes", _key: "dup2", title: "updated" },
        token,
        undefined,
        409,
      );
    }
  });
  return { mode, checks: events.length, events };
}

/** Equal within a relative 1e-9 or an absolute 1e-12, whichever is larger. */
export function close(a: number, b: number): boolean {
  return Math.abs(a - b) <= Math.max(1e-9 * Math.max(Math.abs(a), Math.abs(b)), 1e-12);
}

/** Structural equality of two JSON values. */
function same(a: unknown, b: unknown): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

function argument(name: string): string | undefined {
  const at = Bun.argv.indexOf(name);
  return at > 0 ? Bun.argv[at + 1] : undefined;
}

function gitHead(): string {
  return Bun.spawnSync(["git", "rev-parse", "HEAD"], { cwd: REPO }).stdout.toString().trim();
}

async function main() {
  const binaryArg = argument("--binary");
  const edition = argument("--edition");
  const outputArg = argument("--output");
  if (!binaryArg || !outputArg || (edition !== "community" && edition !== "enterprise")) {
    throw new Error("usage: --binary PATH --edition community|enterprise --output NEW.json");
  }
  const output = resolve(outputArg);
  if (existsSync(output)) throw new Error("output already exists; choose a new capture path");
  const binary = resolve(binaryArg);
  const stub = embeddings();
  const report: Record<string, unknown> & { runs: { checks: number }[] } = {
    check: "native-runtime",
    edition,
    binary_sha256: digest(binary),
    harness_sha256: digest(import.meta.path),
    helper_sha256: digest(HELPER),
    base_commit: gitHead(),
    provider: "deterministic loopback embedding stub; no hosted model calls",
    runs: [],
  };
  const root = mkdtempSync(join(tmpdir(), "native-runtime-"));
  try {
    for (const mode of MODES) {
      const directory = join(root, mode);
      mkdirSync(directory);
      const result = await verify(binary, edition, mode, directory, stub.url);
      report.runs.push(result);
      console.log(edition, mode, result.checks, "checks passed");
    }
  } finally {
    stub.stop();
    rmSync(root, { recursive: true, force: true });
  }
  writeFileSync(output, `${JSON.stringify(report, null, 2)}\n`, { flag: "wx" });
  console.log(
    "PASS",
    report.runs.reduce((sum, run) => sum + run.checks, 0),
    "checks;",
    output,
  );
}

if (import.meta.main) {
  try {
    await main();
  } catch (error) {
    console.error((error as Error).message);
    process.exit(1);
  }
}
