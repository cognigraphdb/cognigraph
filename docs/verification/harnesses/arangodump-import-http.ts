// Acceptance: stores built by `cognigraph import --from-arangodump` serve the
// exact source data through a real server, in every persistent storage mode,
// before and after a restart.
//
// Imports the 3.12 gzip and 3.11 envelope `shop` fixtures with the given CLI,
// then starts the given server on copies of each store with fresh credentials
// (the dump carries none) and checks documents with every key punctuation
// class, integer and float precision, collection types including empty ones,
// CGQL reads, traversal over both edge collections, carried unique
// constraints (enforced and listed) and the absence of stamped fields.
//
// Usage: bun docs/verification/harnesses/arangodump-import-http.ts \
//   --bin DIR_WITH_cognigraph_AND_cognigraph-server --edition community [--output FILE]
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import {
  equalJson,
  http,
  httpExact,
  type Json,
  login,
  parseExact,
  quote,
  strictEnv,
  withServer,
} from "../../../scripts/lib/probe";

const REPO = resolve(import.meta.dir, "../../..");
const FIXTURES = join(REPO, "fixtures/arangodump");
export const SOURCES = ["3.12/shop-gzip", "3.11/shop-envelope"];
export const MODES = ["resident-embedded", "resident-sidecar", "paged-sidecar"];
const STAMPED = ["created_at", "updated_at", "relation_type", "confidence"];

function expected(): Json {
  return parseExact(readFileSync(join(FIXTURES, "expected/shop.json"), "utf8"));
}

function importStore(cli: string, source: string, directory: string) {
  const store = join(directory, "imported.redb");
  const result = Bun.spawnSync(
    [cli, "import", "--from-arangodump", join(FIXTURES, source), "--output", store],
    { env: strictEnv(), stdout: "pipe", stderr: "pipe", timeout: 120_000 },
  );
  if (result.exitCode !== 0) throw new Error(`${source}: ${result.stderr.toString()}`);
  const report = JSON.parse(result.stdout.toString());
  if (report.status !== "published") throw new Error(`${source}: ${JSON.stringify(report)}`);
  return { store, report };
}

export async function check(
  server: string,
  store: string,
  edition: string,
  mode: string,
  directory: string,
) {
  const oracle = expected();
  const [storage, vector] = mode.split("-") as [string, string];
  const config: Record<string, string> = {
    COGNIGRAPH_NATIVE_PATH: store,
    COGNIGRAPH_STORAGE_MODE: storage,
    COGNIGRAPH_VECTOR_MODE: vector,
    COGNIGRAPH_EMBEDDING_PROVIDER: "none",
  };
  // Only paged storage keeps a document cache; the server refuses it otherwise.
  if (storage === "paged") config.COGNIGRAPH_CACHE_BYTES = "4096";
  let checks = 0;
  const expect = (condition: unknown, label: string) => {
    if (!condition) throw new Error(`${edition} ${mode}: ${label}`);
    checks++;
  };
  for (const phase of ["first start", "after restart"]) {
    const initial = phase[0] as string;
    await withServer(server, directory, config, strictEnv(), async (base) => {
      expect((await http(base, "/health")).edition === edition, `${phase}: edition`);
      const token = await login(base);
      const listed = new Map<string, Json>(
        (await http(base, "/api/collections", undefined, token)).collections.map((c: Json) => [
          c.name,
          c,
        ]),
      );
      for (const [name, collection] of Object.entries(oracle.collections as Record<string, Json>)) {
        expect(listed.has(name), `${phase}: collection ${name} exists`);
        const rows = (
          await http(base, "/api/search/query", { query: `FOR d IN ${name} RETURN d` }, token)
        ).results;
        expect(rows.length === Object.keys(collection.documents).length, `${phase}: ${name} count`);
        for (const [key, document] of Object.entries(
          collection.documents as Record<string, Json>,
        )) {
          const stored = await httpExact(
            base,
            `/api/documents/${name}/${quote(key)}`,
            undefined,
            token,
          );
          const id = stored._id;
          delete stored._id;
          expect(id === `${name}/${key}`, `${phase}: ${name}/${key} id`);
          expect(equalJson(stored, document), `${phase}: ${name}/${key} exact body`);
          expect(
            !STAMPED.some((field) => field in stored && !(field in document)),
            `${phase}: ${name}/${key} not stamped`,
          );
        }
      }
      const numbers = (
        await httpExact(base, `/api/documents/customers/${quote("c@3")}`, undefined, token)
      ).numbers;
      expect(
        equalJson(numbers.big, 9007199254740993n) && equalJson(numbers.huge, 1e300),
        `${phase}: number precision`,
      );
      const orders = (
        await http(
          base,
          "/api/search/query",
          {
            query: "FOR v IN 1..1 OUTBOUND @start orders RETURN v._key",
            bind_vars: { start: "customers/c-1" },
          },
          token,
        )
      ).results;
      expect(equalJson(orders, ["p1"]), `${phase}: traversal over orders`);
      const chain = (
        await http(
          base,
          "/api/search/query",
          {
            query: "FOR v IN 1..2 OUTBOUND @start referrals RETURN v._key",
            bind_vars: { start: "customers/c-1" },
          },
          token,
        )
      ).results as string[];
      expect(
        equalJson([...chain].sort(), ["c.4", "c@3"]),
        `${phase}: two-hop traversal over referrals`,
      );
      const indexes = (await http(base, "/api/collections/customers/indexes", undefined, token))
        .indexes as Json[];
      const unique = new Set(indexes.filter((i) => i.unique).map((i) => JSON.stringify(i.fields)));
      expect(
        unique.size === 2 && unique.has('["email"]') && unique.has('["loyalty.id"]'),
        `${phase}: carried constraints listed`,
      );
      const duplicate = await http(
        base,
        "/api/documents",
        { collection: "customers", _key: `dup-${initial}`, email: "ana@example.test" },
        token,
        undefined,
        409,
      );
      expect(duplicate.code === "unique_violation", `${phase}: carried constraint enforced`);
      const compound = await http(
        base,
        "/api/documents",
        { collection: "products", _key: `dup-${initial}`, sku: "A-1", region: "eu" },
        token,
        undefined,
        409,
      );
      expect(compound.code === "unique_violation", `${phase}: compound constraint enforced`);
      await http(
        base,
        "/api/documents",
        { collection: "customers", _key: `new-${initial}`, email: `new-${initial}@example.test` },
        token,
      );
      expect(true, `${phase}: sparse constraint admits a document without loyalty.id`);
      await http(base, `/api/documents/customers/new-${initial}`, undefined, token, "DELETE");
    });
  }
  return checks;
}

export async function run(binDir: string, edition: string) {
  const cli = join(binDir, "cognigraph");
  const server = join(binDir, "cognigraph-server");
  const results = [];
  const root = mkdtempSync(join(tmpdir(), "arangodump-live-"));
  try {
    for (const source of SOURCES) {
      const label = source.replaceAll("/", "-");
      const target = join(root, label);
      mkdirSync(target);
      const { store: imported, report } = importStore(cli, source, target);
      for (const mode of MODES) {
        const directory = join(root, `${label}-${mode}`);
        mkdirSync(directory);
        const store = join(directory, "store.redb");
        copyFileSync(imported, store);
        const checks = await check(server, store, edition, mode, directory);
        results.push({
          source,
          mode,
          checks,
          constraints: report.constraints.length,
          not_carried: report.not_carried.length,
        });
        console.log(`PASS ${edition} ${source} ${mode}: ${checks} checks`);
      }
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
  return results;
}

if (import.meta.main) {
  const argument = (name: string) => {
    const at = Bun.argv.indexOf(name);
    return at > 0 ? Bun.argv[at + 1] : undefined;
  };
  const bin = argument("--bin");
  const edition = argument("--edition");
  const output = argument("--output");
  if (!bin || (edition !== "community" && edition !== "enterprise")) {
    console.error("usage: --bin DIR --edition community|enterprise [--output FILE]");
    process.exit(2);
  }
  try {
    const results = await run(resolve(bin), edition);
    const summary = {
      check: "arangodump-import",
      edition,
      runs: results,
      checks: results.reduce((sum, r) => sum + r.checks, 0),
    };
    if (output) writeFileSync(resolve(output), `${JSON.stringify(summary, null, 2)}\n`);
    console.log(`PASS ${edition}: ${summary.checks} checks over ${results.length} store/mode runs`);
  } catch (error) {
    console.error((error as Error).message);
    process.exit(1);
  }
}
