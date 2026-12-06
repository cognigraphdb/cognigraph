// Qualify old-to-new Native stores using two explicitly supplied server binaries.
//
// All data is synthetic and disposable. No provider or hosted service is used.
// The previous binary must be the same edition as the candidate.
//
// Usage: bun scripts/check-dependency-upgrade.ts --previous BIN --candidate BIN --output NEW.json
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import {
  equalJson,
  http,
  type Json,
  login,
  PASSWORD,
  SECRET,
  strictEnv,
  withServer,
} from "./lib/probe";

export const MODES = ["resident-embedded", "resident-sidecar", "paged-sidecar"];
const DEFAULTS = {
  COGNIGRAPH_AUTH_ENABLED: "true",
  COGNIGRAPH_ADMIN_PASSWORD: PASSWORD,
  COGNIGRAPH_JWT_SECRET: SECRET,
  COGNIGRAPH_EMBEDDING_PROVIDER: "none",
};

function require(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

function server<T>(
  binary: string,
  work: string,
  config: Record<string, string>,
  check: (o: string) => Promise<T>,
  crash = false,
) {
  return withServer(binary, work, config, strictEnv(), check, {
    defaults: DEFAULTS,
    attempts: 200,
    crash,
  });
}

async function verify(previous: string, current: string, mode: string, work: string) {
  const [storage, vector] = mode.split("-") as [string, string];
  const config = {
    COGNIGRAPH_NATIVE_PATH: join(work, "store.redb"),
    COGNIGRAPH_STORAGE_MODE: storage,
    COGNIGRAPH_VECTOR_MODE: vector,
  };
  const versions: Json[] = [];
  const search = { collection: "upgrade", query: "provenance" };
  await server(previous, work, config, async (origin) => {
    versions.push(await http(origin, "/health"));
    const admin = await login(origin);
    await http(
      origin,
      "/api/users",
      { username: "legacy", password: PASSWORD, role: "viewer" },
      admin,
    );
    await http(
      origin,
      "/api/documents",
      {
        collection: "upgrade",
        _key: "old",
        content: "café provenance evidence",
        nested: { exact: [1, null, true] },
      },
      admin,
    );
    require((await http(origin, "/api/search/text", search, admin)).count ===
      1, "previous text index");
  });
  await server(current, work, config, async (origin) => {
    versions.push(await http(origin, "/health"));
    require(versions[0].edition === versions[1].edition, "previous and candidate editions differ");
    require(versions[0].version !==
      versions[1].version, "previous and candidate report one version");
    const admin = await login(origin);
    const viewer = await login(origin, "legacy");
    await http(
      origin,
      "/api/auth/login",
      { username: "legacy", password: "wrong" },
      undefined,
      undefined,
      401,
    );
    const old = await http(origin, "/api/documents/upgrade/old", undefined, viewer);
    require(old.content === "café provenance evidence", "stored text");
    require(equalJson(old.nested, { exact: [1, null, true] }), "stored JSON");
    require((await http(origin, "/api/search/text", search, admin)).count ===
      1, "text index after upgrade");
    await http(origin, "/api/documents/upgrade/old", { updated: true }, admin, "PATCH");
    await http(
      origin,
      "/api/documents",
      { collection: "upgrade", _key: "new", content: "new provenance evidence" },
      admin,
    );
    await http(
      origin,
      "/api/users",
      { username: "current", password: PASSWORD, role: "viewer" },
      admin,
    );
  });
  // Abrupt process termination after reopening an already committed store;
  // this exercises recovery, not power-loss durability or interrupted commits.
  await server(
    current,
    work,
    config,
    async (origin) => {
      const token = await login(origin, "current");
      const old = await http(origin, "/api/documents/upgrade/old", undefined, token);
      require(old.updated === true, "update before the crash");
    },
    true,
  );
  await server(current, work, config, async (origin) => {
    const token = await login(origin, "legacy");
    await login(origin, "current");
    const fresh = await http(origin, "/api/documents/upgrade/new", undefined, token);
    require(fresh.content === "new provenance evidence", "write after the upgrade");
    require((await http(origin, "/api/search/text", search, token)).count ===
      2, "text index after the crash");
  });
  return {
    mode,
    previous: versions[0],
    candidate: versions[1],
    legacy_login: true,
    new_login: true,
    stored_json_and_text_index: true,
    write_restart_and_process_crash_reopen: true,
    passed: true,
  };
}

/** The two builds' hashes; refuses an existing output and two identical builds. */
export function prepare(previous: string, candidate: string, output: string) {
  if (existsSync(output)) throw new Error("Choose a new evidence output path");
  const hash = (path: string) => createHash("sha256").update(readFileSync(path)).digest("hex");
  const hashes = { previous: hash(previous), candidate: hash(candidate) };
  if (hashes.previous === hashes.candidate) throw new Error("Supply distinct builds");
  return hashes;
}

async function main() {
  const argument = (name: string) => {
    const at = Bun.argv.indexOf(name);
    return at > 0 ? Bun.argv[at + 1] : undefined;
  };
  const [previousArg, candidateArg, outputArg] = ["--previous", "--candidate", "--output"].map(
    argument,
  );
  if (!previousArg || !candidateArg || !outputArg) {
    throw new Error("usage: --previous BIN --candidate BIN --output NEW.json");
  }
  const previous = resolve(previousArg);
  const current = resolve(candidateArg);
  const output = resolve(outputArg);
  const hashes = prepare(previous, current, output);
  const runs = [];
  const folder = mkdtempSync(join(tmpdir(), "cognigraph-upgrade-"));
  try {
    for (const mode of MODES) {
      const work = join(folder, mode);
      mkdirSync(work);
      runs.push(await verify(previous, current, mode, work));
      console.log(`PASS dependency upgrade: ${mode}`);
    }
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
  writeFileSync(
    output,
    `${JSON.stringify({ binary_sha256: hashes, runs, temporary_stores_removed: true }, null, 2)}\n`,
    { flag: "wx" },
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
