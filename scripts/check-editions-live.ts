// Exercise Community and Enterprise release binaries on disposable Native stores.
//
// Build each edition into its own directory first. No external services or
// model calls: embeddings come from a local deterministic stub. Existing
// environment files are not loaded.
//
// Usage: bun scripts/check-editions-live.ts --community DIR --enterprise DIR
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import {
  cli,
  embeddings,
  filteredEnv,
  http,
  type Json,
  login,
  PASSWORD,
  rejectedStart,
  withServer,
} from "./lib/probe";

function require(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

export async function check(community: string, enterprise: string) {
  const env = filteredEnv();
  const stub = embeddings();
  const directory = mkdtempSync(join(tmpdir(), "editions-live-"));
  const communityServer = join(community, "cognigraph-server");
  const enterpriseServer = join(enterprise, "cognigraph-server");
  try {
    const store = join(directory, "ordinary.redb");
    const config = {
      COGNIGRAPH_NATIVE_PATH: store,
      COGNIGRAPH_EMBEDDING_PROVIDER: "openai",
      OPENAI_API_KEY: "synthetic",
      OPENAI_BASE_URL: stub.url,
    };
    let spec: Json;
    let before: Json;
    const bad = {
      collections: { side_views: { type: "document", documents: { x: { _key: "x" } } } },
    };
    await withServer(communityServer, directory, config, env, async (base) => {
      require((await http(base, "/health")).edition === "community", "Community edition identity");
      const token = await login(base);
      const host = await login(base, "host-admin");
      for (const key of ["one", "two"]) {
        await http(
          base,
          "/api/documents",
          {
            collection: "notes",
            _key: key,
            content: "synthetic cognigraph evidence",
            embedding: [1.0, 0.0],
          },
          token,
        );
      }
      await http(base, "/api/documents/notes/one", { title: "updated" }, token, "PATCH");
      require((await http(base, "/api/documents/notes/one", undefined, token)).title ===
        "updated", "update read back");
      require((
        await http(base, "/api/search/text", { collection: "notes", query: "synthetic" }, token)
      ).count === 2, "text search");
      require((
        await http(base, "/api/search/vector", { collection: "notes", vector: [1, 0] }, token)
      ).count === 2, "vector search");
      await http(
        base,
        "/api/graph/relationships",
        { from: "notes/one", to: "notes/two", relation_type: "SUPPLIES" },
        token,
      );
      require((await http(base, "/api/graph/traverse", { start_vertex: "notes/one" }, token))
        .count >= 1, "traversal");
      const facts = await http(
        base,
        "/api/search/graph-augmented",
        { query: "synthetic", collection: "notes", threshold: 0 },
        token,
      );
      require(facts.graph_facts[0].relation ===
        "SUPPLIES", `graph facts: ${JSON.stringify(facts)}`);
      // Community has no neuron semantics.
      require(!("warnings" in facts), `Community warnings: ${JSON.stringify(facts)}`);
      const lua = await http(
        base,
        "/api/lua/execute",
        { script: 'return graph.query("FOR n IN [1,2] RETURN n")' },
        token,
      );
      require(JSON.stringify(lua.result) === "[1,2]", "Lua query");
      await http(
        base,
        "/api/query",
        { query: 'INSERT { _key: "three", title: "Editions probe" } INTO notes' },
        token,
      );
      require((await http(base, "/api/documents/notes/three", undefined, token)).title ===
        "Editions probe", "CGQL insert");
      await http(base, "/api/documents/notes/three", undefined, token, "DELETE");
      for (const path of ["/api/neurons", "/api/jobs", "/api/governance/status", "/health/jobs"]) {
        await http(base, path, undefined, token, undefined, 404);
      }
      for (const [method, path, body] of [
        ["GET", "/api/tenants", undefined],
        ["POST", "/api/tenants", { name: "acme" }],
        ["DELETE", "/api/tenants/acme", undefined],
      ] as [string, string, unknown][]) {
        const refused = await http(base, path, body, host, method, 403);
        require(refused.code === "enterprise_feature_required", `${method} ${path}`);
      }
      const foreign = await http(
        base,
        "/api/users",
        { username: "foreign", password: PASSWORD, role: "viewer", tenant: "acme" },
        token,
        undefined,
        403,
      );
      require(foreign.code === "enterprise_feature_required", "tenant user refusal");
      spec = await http(base, "/openapi.yaml");
      require(!("/api/neurons" in spec.paths) &&
        !("/api/tenants" in spec.paths), "Community spec has no Enterprise paths");
      require(spec.info.version === (await http(base, "/health")).version, "spec version");
      before = await http(base, "/api/admin/export", undefined, token);
      const imported = await http(base, "/api/admin/import", bad, token, undefined, 403);
      require(imported.code === "enterprise_feature_required", "governed import refusal");
      require(JSON.stringify(await http(base, "/api/admin/export", undefined, token)) ===
        JSON.stringify(before), "refused import left the store unchanged");
      cli(join(community, "cognigraph"), base, ["query", "RETURN 45"], { token, env });
      for (const command of [
        ["tenant", "list"],
        ["governance", "status"],
        ["job", "list"],
      ]) {
        cli(join(community, "cognigraph"), "http://127.0.0.1:1", command, { success: false, env });
      }
    });
    console.log(
      "PASS: Community CRUD, CGQL, Lua, text/vector/graph search, auth, rejection, snapshot safety and CLI",
    );
    // Enterprise opens the same ordinary file without conversion.
    let enterpriseSpec: Json;
    await withServer(enterpriseServer, directory, config, env, async (base) => {
      const token = await login(base);
      require((await http(base, "/health")).edition ===
        "enterprise", "Enterprise edition identity");
      require((await http(base, "/api/documents/notes/one", undefined, token)).title ===
        "updated", "Enterprise reads the Community store");
      enterpriseSpec = await http(base, "/openapi.yaml");
      require("/api/neurons" in enterpriseSpec.paths, "Enterprise spec has neurons");
      await http(base, "/health/jobs");
      cli(join(enterprise, "cognigraph"), base, ["governance", "status"], { token, env });
      await http(base, "/api/admin/import", before, token);
    });
    let missing: string[] = [];
    await withServer(communityServer, directory, config, env, async (base) => {
      const token = await login(base);
      require((await http(base, "/api/documents/notes/one", undefined, token)).title ===
        "updated", "Community reads the store back");
      missing = Object.keys(enterpriseSpec.paths)
        .filter((path) => !(path in spec.paths))
        .sort();
      for (const path of missing) {
        // Explicit rejection stubs are covered above.
        if (path.startsWith("/api/tenants")) continue;
        const method = (Object.keys(enterpriseSpec.paths[path])[0] as string).toUpperCase();
        await http(base, path, {}, token, method, 404);
      }
    });
    console.log(
      `PASS: ordinary file/snapshot interoperability and ${missing.length} Enterprise-only spec paths`,
    );
    for (const setting of [
      { COGNIGRAPH_DATA_DIR: join(directory, "forbidden") },
      { COGNIGRAPH_GOVERNANCE_ROOT_PUBLIC_KEY: "synthetic" },
      { COGNIGRAPH_ARTIFACT_CAS_ROOT: join(directory, "cas") },
    ] as Record<string, string>[]) {
      rejectedStart(communityServer, directory, setting, env);
    }
    require(!existsSync(
      join(directory, "forbidden"),
    ), "refused Community start created tenant storage");
    // Import generated state using Enterprise, then refuse Community startup.
    await withServer(enterpriseServer, directory, config, env, async (base) => {
      const token = await login(base);
      await http(base, "/api/admin/import", bad, token);
      // An accepted rank hint cannot reweight the default document_relations
      // trace; Enterprise says so, and traversing facts (absent here) silences it.
      const hint = {
        _key: "boost",
        id: "boost",
        type: "relation_rank_hint",
        status: "accepted",
        confidence: 0.9,
        evidence: ["trace review"],
        relation: "SUPPLIES",
        boost: 25.0,
      };
      await http(
        base,
        "/api/admin/import",
        { collections: { neurons: { type: "document", documents: { boost: hint } } } },
        token,
      );
      const search = { query: "synthetic", collection: "notes", threshold: 0 };
      const warned = await http(base, "/api/search/graph-augmented", search, token);
      require(warned.warnings[0].code ===
        "inert_rank_hints", `warnings: ${JSON.stringify(warned)}`);
      require(warned.warnings[0].accepted_rank_hints === 1, `warnings: ${JSON.stringify(warned)}`);
      const facts = await http(
        base,
        "/api/search/graph-augmented",
        { ...search, edge_collection: "facts" },
        token,
      );
      require(!("warnings" in facts), "facts traversal silences the rank hint warning");
    });
    rejectedStart(communityServer, directory, { COGNIGRAPH_NATIVE_PATH: store }, env);
    await withServer(enterpriseServer, directory, config, env, async (base) => {
      const exported = await http(base, "/api/admin/export", undefined, await login(base));
      require(exported.collections.side_views.documents.x._key === "x", "governed data preserved");
    });
    // Enterprise tenant data remains isolated and usable.
    const multi = { COGNIGRAPH_DATA_DIR: join(directory, "multi") };
    await withServer(enterpriseServer, directory, multi, env, async (base) => {
      const host = await login(base, "host-admin");
      await http(base, "/api/tenants", { name: "acme" }, host);
      await http(
        base,
        "/api/tenants/acme/admin",
        { username: "acme-admin", password: PASSWORD },
        host,
      );
      const token = await login(base, "acme-admin");
      await http(base, "/api/documents", { collection: "notes", _key: "tenant-only" }, token);
      require((await http(base, "/api/documents?collection=notes", undefined, token)).count ===
        1, "tenant document listed");
      await http(
        base,
        "/api/documents?collection=notes",
        undefined,
        await login(base),
        undefined,
        404,
      );
    });
    console.log(
      "PASS: Community configuration/store refusal, preserved governed data, Enterprise tenant isolation",
    );
  } finally {
    stub.stop();
    rmSync(directory, { recursive: true, force: true });
  }
}

function argument(name: string): string | undefined {
  const at = Bun.argv.indexOf(name);
  return at > 0 ? Bun.argv[at + 1] : undefined;
}

if (import.meta.main) {
  const community = argument("--community");
  const enterprise = argument("--enterprise");
  if (!community || !enterprise) {
    console.error("usage: bun scripts/check-editions-live.ts --community DIR --enterprise DIR");
    process.exit(2);
  }
  try {
    await check(resolve(community), resolve(enterprise));
  } catch (error) {
    console.error((error as Error).message);
    process.exit(1);
  }
}
