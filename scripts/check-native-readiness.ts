// Qualify Native release binaries with owned stores and a local embedding stub.
//
// Runs the Native runtime protocol in every storage mode, adding the current
// startup rejection probes. The output must be a new path. No existing data
// or environment file is changed.
//
// Usage: bun scripts/check-native-readiness.ts --binary PATH \
//   --edition community|enterprise --output NEW.json
import { existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { digest, HELPER, MODES, verify } from "../docs/verification/harnesses/native-runtime-http";
import { embeddings, strictEnv } from "./lib/probe";

const ROOT = resolve(import.meta.dir, "..");
const PROTOCOL = join(ROOT, "docs/verification/harnesses/native-runtime-http.ts");
type Edition = "community" | "enterprise";
export type Case = {
  name: string;
  config: Record<string, string>;
  message: string;
  refused: boolean;
};

/** The startup rejections each edition must show, in the order they run. */
export function cases(edition: Edition, root: string): Case[] {
  // A refused configuration exits with EX_CONFIG, the completion, side-view
  // and judge lanes included; only the CAS lanes may stop otherwise.
  const refused = (name: string, config: Record<string, string>, message: string): Case => ({
    name,
    config,
    message,
    refused: true,
  });
  const list: Case[] = [
    refused(
      "bootstrap-without-auth",
      { COGNIGRAPH_ADMIN_PASSWORD: "synthetic" },
      "COGNIGRAPH_AUTH_ENABLED=true",
    ),
    refused(
      "bootstrap-without-jwt",
      { COGNIGRAPH_AUTH_ENABLED: "true", COGNIGRAPH_ADMIN_PASSWORD: "synthetic" },
      "COGNIGRAPH_JWT_SECRET",
    ),
    refused(
      "invalid-listen-address",
      { COGNIGRAPH_PORT: "invalid" },
      "COGNIGRAPH_PORT must be a whole number",
    ),
    // Each of these used to start, with the control switched off.
    refused(
      "auth-wrong-case",
      { COGNIGRAPH_AUTH_ENABLED: "True" },
      'COGNIGRAPH_AUTH_ENABLED must be true or false, got "True"',
    ),
    refused(
      "auth-empty",
      { COGNIGRAPH_AUTH_ENABLED: "" },
      "COGNIGRAPH_AUTH_ENABLED is set but empty",
    ),
    refused(
      "token-lifetime-unit",
      { COGNIGRAPH_TOKEN_TTL_SECS: "90d" },
      "COGNIGRAPH_TOKEN_TTL_SECS must be a whole number",
    ),
    refused(
      "rate-limit-unit",
      { COGNIGRAPH_RATE_LIMIT_PER_MINUTE: "100/min" },
      "COGNIGRAPH_RATE_LIMIT_PER_MINUTE must be a whole number",
    ),
    refused(
      "row-cap-exponent",
      { COGNIGRAPH_CGQL_MAX_SOURCE_ROWS: "1e+06" },
      "COGNIGRAPH_CGQL_MAX_SOURCE_ROWS must be a whole number",
    ),
    refused(
      "time-budget-unit",
      { COGNIGRAPH_CGQL_TIME_BUDGET_MS: "5s" },
      "COGNIGRAPH_CGQL_TIME_BUDGET_MS must be a whole number",
    ),
    refused(
      "lua-limit-exponent",
      { COGNIGRAPH_LUA_INSTRUCTION_LIMIT: "1e6" },
      "COGNIGRAPH_LUA_INSTRUCTION_LIMIT must be a whole number",
    ),
    refused(
      "storage-mode-case",
      { COGNIGRAPH_STORAGE_MODE: "Paged" },
      "COGNIGRAPH_STORAGE_MODE must be one of resident, paged",
    ),
    refused(
      "cache-floor-not-a-number",
      { COGNIGRAPH_QUERY_CACHE_SIMILARITY_FLOOR: "nan" },
      "COGNIGRAPH_QUERY_CACHE_SIMILARITY_FLOOR must be a number from 0 to 1",
    ),
    refused(
      "cache-store-without-path",
      { COGNIGRAPH_QUERY_CACHE_BACKEND: "persistent" },
      "COGNIGRAPH_QUERY_CACHE_PATH is required",
    ),
    refused(
      "unknown-embedding-provider",
      { COGNIGRAPH_EMBEDDING_PROVIDER: "OpenAI" },
      "COGNIGRAPH_EMBEDDING_PROVIDER must be one of",
    ),
    // A name nothing reads, and a setting with no effect in the mode.
    refused(
      "misspelt-name",
      { COGNIGRAPH_AUTH_ENABLE: "true" },
      "COGNIGRAPH_AUTH_ENABLE is not read by any CogniGraph program",
    ),
    refused(
      "session-lifetime-without-secret",
      { COGNIGRAPH_JWT_TTL_SECS: "600" },
      "COGNIGRAPH_JWT_TTL_SECS has no effect",
    ),
    // Gemini: a key or Vertex AI, never both, and credentials that can be read.
    refused(
      "gemini-embeddings-without-credentials",
      { COGNIGRAPH_EMBEDDING_PROVIDER: "gemini" },
      "GEMINI_API_KEY is required by COGNIGRAPH_EMBEDDING_PROVIDER=gemini",
    ),
    refused(
      "gemini-key-with-vertex",
      { GEMINI_API_KEY: "synthetic", COGNIGRAPH_GEMINI_VERTEX_PROJECT: "synthetic-project" },
      "GEMINI_API_KEY cannot be used with COGNIGRAPH_GEMINI_VERTEX_PROJECT",
    ),
    refused(
      "vertex-location-without-project",
      { COGNIGRAPH_GEMINI_VERTEX_LOCATION: "us-central1" },
      "COGNIGRAPH_GEMINI_VERTEX_LOCATION has no effect without COGNIGRAPH_GEMINI_VERTEX_PROJECT",
    ),
    refused(
      "vertex-unreadable-credentials",
      {
        COGNIGRAPH_GEMINI_VERTEX_PROJECT: "synthetic-project",
        GOOGLE_APPLICATION_CREDENTIALS: join(root, "missing-credentials.json"),
      },
      "COGNIGRAPH_GEMINI_VERTEX_PROJECT: GOOGLE_APPLICATION_CREDENTIALS names",
    ),
  ];
  const tenants = join(root, "tenants");
  if (edition === "community") {
    // An Enterprise-only setting is refused with EX_CONFIG as well.
    list.push(
      refused(
        "enterprise-directory",
        { COGNIGRAPH_DATA_DIR: tenants },
        "enterprise_feature_required",
      ),
      refused(
        "enterprise-cas",
        { COGNIGRAPH_ARTIFACT_SOURCE: "local-cas" },
        "enterprise_feature_required",
      ),
      refused(
        "enterprise-job-setting",
        { COGNIGRAPH_JOB_MAX_ACTIVE_TOTAL: "10" },
        "enterprise_feature_required",
      ),
    );
  } else {
    const lane = (name: string, config: Record<string, string>, message: string): Case => ({
      name,
      config,
      message,
      refused: false,
    });
    list.push(
      refused(
        "invalid-completion-provider",
        { COGNIGRAPH_COMPLETION_PROVIDER: "invalid" },
        "COGNIGRAPH_COMPLETION_PROVIDER: unknown completion provider `invalid`",
      ),
      refused(
        "sideviews-provider-without-key",
        { COGNIGRAPH_SIDEVIEWS_PROVIDER: "gemini" },
        "COGNIGRAPH_SIDEVIEWS_PROVIDER: GEMINI_API_KEY required",
      ),
      refused(
        "judge-without-key",
        { COGNIGRAPH_JUDGE_MODEL: "synthetic-model" },
        "COGNIGRAPH_JUDGE_MODEL: OPENAI_API_KEY required",
      ),
      refused(
        "partner-judge-without-key",
        { COGNIGRAPH_JUDGE_PARTNER_MODEL: "synthetic-model" },
        "COGNIGRAPH_JUDGE_PARTNER_MODEL: OPENAI_API_KEY required",
      ),
      lane(
        "missing-cas-root",
        { COGNIGRAPH_ARTIFACT_SOURCE: "local-cas" },
        "COGNIGRAPH_ARTIFACT_CAS_ROOT",
      ),
      lane(
        "relative-cas-root",
        { COGNIGRAPH_ARTIFACT_SOURCE: "local-cas", COGNIGRAPH_ARTIFACT_CAS_ROOT: "relative" },
        "must be absolute",
      ),
      refused(
        "two-storage-roots",
        { COGNIGRAPH_DATA_DIR: tenants },
        "COGNIGRAPH_NATIVE_PATH cannot be used with COGNIGRAPH_DATA_DIR",
      ),
    );
  }
  return list;
}

/** Starts the binary once per case; each must fail as described and write nothing. */
export function rejectedConfiguration(
  binary: string,
  edition: Edition,
  root: string,
  env: Record<string, string> = strictEnv(),
) {
  const records: Record<string, unknown>[] = [];
  for (const { name, config, message, refused } of cases(edition, root)) {
    const directory = join(root, name);
    mkdirSync(directory);
    const result = Bun.spawnSync([binary], {
      cwd: directory,
      env: { ...env, COGNIGRAPH_NATIVE_PATH: join(directory, "store.redb"), ...config },
      stdout: "pipe",
      stderr: "pipe",
      timeout: 15_000,
    });
    const stderr = result.stderr.toString();
    if (result.exitCode === 0 || !stderr.includes(message)) {
      throw new Error(`${name}: exit ${result.exitCode}, expected "${message}" in: ${stderr}`);
    }
    if (refused) {
      if (result.exitCode !== 78)
        throw new Error(`${name}: expected exit 78, got ${result.exitCode}`);
      if (stderr.includes("panicked")) throw new Error(`${name}: refusal panicked: ${stderr}`);
    }
    if (readdirSync(directory).length > 0)
      throw new Error(`${name}: startup rejection wrote files`);
    if (existsSync(join(root, "tenants"))) {
      throw new Error(`${name}: rejected startup created tenant storage`);
    }
    records.push({
      case: name,
      exit_nonzero: true,
      expected_error: message,
      no_storage_created: true,
    });
  }
  return records;
}

function argument(name: string): string | undefined {
  const at = Bun.argv.indexOf(name);
  return at > 0 ? Bun.argv[at + 1] : undefined;
}

async function main() {
  const binaryArg = argument("--binary");
  const edition = argument("--edition");
  const outputArg = argument("--output");
  if (!binaryArg || !outputArg || (edition !== "community" && edition !== "enterprise")) {
    throw new Error("usage: --binary PATH --edition community|enterprise --output NEW.json");
  }
  const output = resolve(outputArg);
  if (existsSync(output)) throw new Error("output exists; choose a new capture path");
  const binary = resolve(binaryArg);
  const stub = embeddings();
  const report: Record<string, unknown> & {
    runs: { checks: number }[];
    configuration?: unknown[];
  } = {
    check: "native-readiness",
    edition,
    base_commit: Bun.spawnSync(["git", "rev-parse", "HEAD"], { cwd: ROOT })
      .stdout.toString()
      .trim(),
    binary_sha256: digest(binary),
    harness_sha256: digest(import.meta.path),
    protocol_sha256: digest(PROTOCOL),
    helper_sha256: digest(HELPER),
    provider: "deterministic loopback embedding stub; no hosted calls",
    runs: [],
  };
  const root = mkdtempSync(join(tmpdir(), "native-readiness-"));
  try {
    report.configuration = rejectedConfiguration(binary, edition, root);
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
  const checks = report.runs.reduce((sum, run) => sum + run.checks, 0);
  console.log(
    "PASS",
    edition,
    checks,
    "runtime checks,",
    report.configuration.length,
    "startup rejection cases;",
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
