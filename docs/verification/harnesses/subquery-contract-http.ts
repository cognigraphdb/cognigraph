// Release verification of checked-in subquery examples.
//
// Uses disposable authenticated Native resident/paged stores, the shared query
// corpus, and no providers. --expect-collisions reproduces the old name
// collisions on a saved old binary; the default requires the corrected results.
//
// Requests carry JSON exactly as written in the corpus (an integral float stays
// a float), results compare by value as JSON numbers do, and the evidence keeps
// the text form of every value.
//
// Usage: bun docs/verification/harnesses/subquery-contract-http.ts --output FILE \
//   [--binary target/release/cognigraph-server] [--expect-collisions] [--expect-plan-errors-500]
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, relative, resolve } from "node:path";
import { equalJson, strictEnv, withServer } from "../../../scripts/lib/probe";
import { byCodePoint, dumps, type Json, parseTyped, plain } from "../../../scripts/lib/pyjson";

const REPO = resolve(import.meta.dir, "../../..");
export const CORPUS = join(REPO, "crates/cognigraph-query/tests/corpus");
export const DATASET = join(CORPUS, "dataset.json");
const PASSWORD = "synthetic-subquery-password";
export const REJECTED: Record<string, string> = {
  "parse_err/sq_mutation_return.cgql": "a subquery in a mutation's RETURN is not supported",
  "parse_err/sq_contains_mutation.cgql": "parse error",
  "validate_err/sq_into_inline.cgql": "subqueries are only allowed as LET values",
  "validate_err/sq_mutation_operand.cgql": "subqueries are only allowed as LET values",
  "validate_err/sq_mutation_document.cgql": "DOCUMENT() is not supported in mutation queries",
};
export const COLLISIONS = new Set([
  "sq_nested_binding_collision",
  "sq_nested_correlated",
  "sq_nested_binds",
  "sq_nested_siblings",
  "sq_nested_document",
]);
export const MUTATIONS: Record<string, Json> = {
  "parse_ok/sq_mutation_let.cgql": [["a", "b", "c", "d"]],
  "parse_ok/sq_mutation_for.cgql": ["a", "b", "c", "d"],
};

/** Bind variables from every `// binds:` line, later keys winning. */
export function bindVars(query: string): Record<string, Json> {
  const binds: Record<string, Json> = {};
  for (const line of query.split("\n")) {
    const text = line.trim();
    if (text.startsWith("// binds:"))
      Object.assign(binds, parseTyped(text.slice("// binds:".length)));
  }
  return binds;
}

/** A Lua literal for a JSON value, as the Python harness wrote it. */
export function luaValue(value: Json): string {
  if (value === null) return "graph.null";
  if (Array.isArray(value)) return `{${value.map(luaValue).join(",")}}`;
  if (typeof value === "object" && value.constructor === Object) {
    // An empty table is a list in a script.
    if (Object.keys(value).length === 0) return "graph.object()";
    return `{${Object.entries(value)
      .map(([k, v]) => `[${luaValue(k)}]=${luaValue(v)}`)
      .join(",")}}`;
  }
  return dumps(value);
}

/** SHA-256 of Python's json.dumps(value, sort_keys=True). */
export function snapshotHash(value: Json): string {
  return createHash("sha256")
    .update(dumps(value, { sortKeys: true, ensureAscii: true }))
    .digest("hex");
}

const sha256 = (path: string) => createHash("sha256").update(readFileSync(path)).digest("hex");

/** The dataset, then every subquery file in path order, with their hashes. */
export function fixtures(): Record<string, string> {
  const files = readdirSync(CORPUS, { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    .flatMap((entry) =>
      readdirSync(join(CORPUS, entry.name))
        .filter((name) => name.startsWith("sq_"))
        .map((name) => [entry.name, name] as const),
    )
    .sort(([a, x], [b, y]) => byCodePoint(a, b) || byCodePoint(x, y))
    .map(([folder, name]) => join(CORPUS, folder, name));
  return Object.fromEntries(
    [DATASET, ...files].map((path) => [relative(REPO, path), sha256(path)]),
  );
}

class CallError extends Error {
  constructor(
    readonly status: number,
    readonly text: string,
  ) {
    super(`HTTP ${status}: ${text}`);
  }
}

async function call(
  base: string,
  token: string | null,
  path: string,
  body?: Json,
  method?: string,
) {
  const headers: Record<string, string> = { "Content-Type": "application/json" };
  if (token) headers.Authorization = `Bearer ${token}`;
  const response = await fetch(base + path, {
    method: method ?? (body === undefined ? "GET" : "POST"),
    headers,
    body: body === undefined ? undefined : dumps(body),
    signal: AbortSignal.timeout(20_000),
  });
  const text = await response.text();
  if (response.status < 200 || response.status >= 300) throw new CallError(response.status, text);
  return parseTyped(text);
}

/** [ok, value, status] of one query on one surface. */
export async function invoke(
  base: string,
  token: string,
  surface: string,
  query: string,
): Promise<[boolean, Json, number]> {
  if (surface === "lua") {
    const script =
      "local ok,value=pcall(function() return graph.query([==[" +
      query +
      "]==]," +
      luaValue(bindVars(query)) +
      ") end); if not ok then value=tostring(value) end; return {ok=ok,value=value}";
    const response = (await call(base, token, "/api/lua/execute", { script })).result;
    return [response.ok, response.value, 200];
  }
  try {
    const rows = await call(base, token, surface, { query, bind_vars: bindVars(query) });
    return [true, rows.results, 200];
  } catch (failure) {
    if (!(failure instanceof CallError)) throw failure;
    return [false, parseTyped(failure.text), failure.status];
  }
}

// Values keep their text form for the evidence; comparisons go through `same`.
const same = (a: Json, b: Json) => equalJson(plain(a), plain(b));
const mentions = (value: Json, text: string) => dumps(value).includes(text);

function assert(condition: unknown, ...context: Json[]): asserts condition {
  if (!condition) throw new Error(`check failed: ${dumps(context)}`);
}

export async function verify(
  binary: string,
  root: string,
  mode: string,
  expectCollisions: boolean,
  expectPlanErrors500: boolean,
) {
  const directory = join(root, mode);
  mkdirSync(directory);
  const settings = {
    COGNIGRAPH_NATIVE_PATH: join(directory, "db.redb"),
    COGNIGRAPH_STORAGE_MODE: mode,
    COGNIGRAPH_VECTOR_MODE: "sidecar",
    COGNIGRAPH_EMBEDDING_PROVIDER: "none",
  };
  const defaults = {
    COGNIGRAPH_AUTH_ENABLED: "true",
    COGNIGRAPH_CGQL_MUTATIONS_ENABLED: "true",
    COGNIGRAPH_ADMIN_PASSWORD: PASSWORD,
    COGNIGRAPH_JWT_SECRET: "synthetic-loopback-subquery-secret",
  };
  return withServer(
    binary,
    directory,
    settings,
    strictEnv(),
    async (base) => {
      const token: string = (
        await call(base, null, "/api/auth/login", { username: "admin", password: PASSWORD })
      ).token;
      const api = (path: string, body?: Json, method?: string) =>
        call(base, token, path, body, method);
      const dataset = parseTyped(readFileSync(DATASET, "utf8"));
      for (const [name, collection] of Object.entries(
        dataset.collections as Record<string, Json>,
      )) {
        await api("/api/collections", { name, collection_type: collection.type });
        for (const document of Object.values(collection.documents as Record<string, Json>)) {
          if (collection.type === "edge") {
            await api("/api/graph/relationships", {
              collection: name,
              from: document._from,
              to: document._to,
              relation_type: document.relation_type,
              confidence: document.confidence,
            });
          } else {
            await api("/api/documents", { collection: name, ...document });
          }
        }
      }
      const events: Json[] = [];
      const run = (surface: string, query: string) => invoke(base, token, surface, query);
      const rows = async (query: string) =>
        (await api("/api/query", { query, bind_vars: bindVars(query) })).results;
      const resetResults = async () => {
        await api("/api/collections/sq_results", undefined, "DELETE");
        await api("/api/collections", { name: "sq_results" });
      };
      const snapshot = async () => {
        const result: Record<string, Json> = {};
        for (const name of ["documents", "sq_results"])
          result[name] = await rows(`FOR d IN ${name} SORT d._key RETURN d`);
        return result;
      };

      await api("/api/collections", { name: "sq_results" });
      const executed = readdirSync(join(CORPUS, "exec"))
        .filter((n) => n.startsWith("sq_") && n.endsWith(".cgql"))
        .sort(byCodePoint);
      for (const file of executed) {
        const stem = file.slice(0, -5);
        const query = readFileSync(join(CORPUS, "exec", file), "utf8");
        const expected = parseTyped(readFileSync(join(CORPUS, "exec", `${stem}.json`), "utf8"));
        for (const surface of ["/api/query", "/api/search/query", "lua"]) {
          const [ok, actual, status] = await run(surface, query);
          if (expectCollisions && COLLISIONS.has(stem)) {
            assert(!ok && mentions(actual, "is declared more than once"), file, actual);
            assert(
              status ===
                (
                  { lua: 200, "/api/query": 400, "/api/search/query": 500 } as Record<
                    string,
                    number
                  >
                )[surface],
            );
            events.push({ kind: "baseline_collision", case: stem, surface, status, error: actual });
            continue;
          }
          assert(ok && same(actual, expected), file, surface, actual, expected);
          events.push({ kind: "read", case: stem, surface, status, expected, actual });
        }
        if (expectCollisions && COLLISIONS.has(stem)) {
          const [ok, error, status] = await run("/api/query", `EXPLAIN ANALYZE\n${query}`);
          assert(!ok && status === 400 && mentions(error, "is declared more than once"));
          events.push({ kind: "baseline_analysis_collision", case: stem, status, error });
          continue;
        }
        const report = (await rows(`EXPLAIN ANALYZE\n${query}`))[0];
        assert(plain(report.stats.result_rows) === expected.length, report);
        events.push({ kind: "analysis", case: stem, result_rows: report.stats.result_rows });
      }

      for (const [name, expectedError] of Object.entries(REJECTED)) {
        const query = readFileSync(join(CORPUS, name), "utf8");
        for (const surface of ["/api/query", "lua"]) {
          const before = await snapshot();
          const [ok, error, status] = await run(surface, query);
          assert(!ok && (surface === "lua" || status === 400), name, surface, error);
          assert(mentions(error, expectedError), name, error);
          events.push({ kind: "rejected", case: name, surface, status, error });
          const after = await snapshot();
          assert(same(after, before), name, "unexpected write");
          events.push({
            kind: "unchanged",
            case: name,
            surface,
            snapshot_sha256: snapshotHash(after),
          });
        }
      }

      for (const [name, expected] of Object.entries(MUTATIONS)) {
        const query = readFileSync(join(CORPUS, name), "utf8");
        for (const surface of ["/api/query", "lua"]) {
          await resetResults();
          const [ok, actual] = await run(surface, query);
          assert(ok && same(actual, expected), name, surface, actual);
          events.push({ kind: "mutation", case: name, surface, expected, actual });
          const field = name.endsWith("_let.cgql") ? "r.keys" : "r._key";
          const stored = await rows(`FOR r IN sq_results SORT r._key RETURN ${field}`);
          assert(same(stored, expected), name, stored);
          events.push({ kind: "persisted", case: name, surface, actual: stored });
        }
      }

      // Default runs require 400 and identical diagnostics on both routes. The
      // explicit baseline option preserves the old defect.
      const planErrors: [string, string, string][] = [
        ["syntax", "RETURN", "parse error"],
        ["scope", "RETURN unknown", "identifier `unknown` is not in scope"],
        ...["parse_err/sq_mutation_return.cgql", "validate_err/sq_into_inline.cgql"].map(
          (name) =>
            [name, readFileSync(join(CORPUS, name), "utf8"), REJECTED[name] as string] as [
              string,
              string,
              string,
            ],
        ),
      ];
      for (const [name, query, detail] of planErrors) {
        for (const prefix of ["", "EXPLAIN ", "EXPLAIN ANALYZE "]) {
          const responses: Json[] = [];
          for (const surface of ["/api/query", "/api/search/query"]) {
            const before = await snapshot();
            const [ok, error, status] = await run(surface, prefix + query);
            const expectedStatus =
              expectPlanErrors500 && surface === "/api/search/query" ? 500 : 400;
            assert(!ok && status === expectedStatus, name, prefix, surface, status, error);
            assert(String(error.error).includes(detail), error);
            const lead = expectedStatus === 500 ? "Query execution error:" : "Validation error:";
            assert(String(error.error).startsWith(lead), error);
            responses.push(error);
            events.push({
              kind: "client_plan_error",
              case: name,
              prefix,
              surface,
              desired_status: 400,
              actual_status: status,
              error,
            });
            const after = await snapshot();
            assert(same(after, before), name, "unexpected write");
            events.push({
              kind: "plan_error_unchanged",
              case: name,
              prefix,
              surface,
              snapshot_sha256: snapshotHash(after),
            });
          }
          if (!expectPlanErrors500) assert(same(responses[0], responses[1]), responses);
        }
      }

      for (const [name, query, expectedStatus, detail] of [
        ["forbidden", 'RETURN DOCUMENT("_users/subquery-missing")', 403, "system-reserved"],
        ["runtime", "FOR x IN 1 RETURN x", 400, "FOR source must be an array"],
      ] as [string, string, number, string][]) {
        for (const prefix of ["", "EXPLAIN ANALYZE "]) {
          for (const surface of ["/api/query", "/api/search/query"]) {
            const [ok, error, status] = await run(surface, prefix + query);
            assert(
              !ok && status === expectedStatus && String(error.error).includes(detail),
              name,
              status,
              error,
            );
            events.push({
              kind: "error_class_control",
              case: name,
              prefix,
              surface,
              status,
              error,
            });
          }
        }
      }
      return { checks: events.length, events };
    },
    { defaults, attempts: 200 },
  );
}

function usage(): never {
  console.error(
    "usage: bun subquery-contract-http.ts --output FILE [--binary PATH] [--expect-collisions] [--expect-plan-errors-500]",
  );
  process.exit(2);
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  let binary = join(REPO, "target/release/cognigraph-server");
  let output: string | undefined;
  let expectCollisions = false;
  let expectPlanErrors500 = false;
  for (let i = 0; i < args.length; i++) {
    const flag = args[i];
    if (flag === "--expect-collisions") expectCollisions = true;
    else if (flag === "--expect-plan-errors-500") expectPlanErrors500 = true;
    else if ((flag === "--binary" || flag === "--output") && args[i + 1] !== undefined) {
      const value = args[++i] as string;
      if (flag === "--binary") binary = resolve(value);
      else output = value;
    } else usage();
  }
  if (!output) usage();
  const root = mkdtempSync(join(tmpdir(), "cognigraph-subquery-"));
  console.log(`Temporary evidence: ${root}`);
  expectPlanErrors500 ||= expectCollisions;
  const revision = Bun.spawnSync(["git", "rev-parse", "HEAD"], { cwd: REPO })
    .stdout.toString()
    .trim();
  const modes: Record<string, Json> = {};
  for (const mode of ["resident", "paged"]) {
    modes[mode] = await verify(binary, root, mode, expectCollisions, expectPlanErrors500);
  }
  const evidence = {
    check: "subquery-contract",
    known_defects: expectPlanErrors500 ? ["plan-errors-500"] : [],
    expect_collisions: expectCollisions,
    expect_plan_errors_500: expectPlanErrors500,
    revision,
    binary_profile: "release",
    binary_sha256: sha256(binary),
    harness_sha256: sha256(import.meta.path),
    fixtures: fixtures(),
    provider: "none",
    modes,
  };
  writeFileSync(output, `${dumps(evidence, { indent: 2 })}\n`);
  const checks = Object.values(modes).reduce((total, mode) => total + mode.checks, 0);
  console.log(`Passed ${checks} checks`);
}
