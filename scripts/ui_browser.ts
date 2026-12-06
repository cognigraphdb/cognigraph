// Build both server editions and run Chromium against disposable Native stores.
//
// Requires the built ui/dist candidate and installed Playwright Chromium. No
// existing server, database, credentials or provider configuration is reused.
// Usage: bun scripts/ui_browser.ts [--edition community|enterprise|both] [--dist DIR]
import { createHash, randomBytes } from "node:crypto";
import {
  closeSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { serverBuild, serverExecutable } from "./lib/cargo";

const root = resolve(import.meta.dir, "..");
const KEPT = [
  "PATH",
  "HOME",
  "USER",
  "LOGNAME",
  "TMPDIR",
  "TMP",
  "TEMP",
  "SYSTEMROOT",
  "CI",
  "PLAYWRIGHT_BROWSERS_PATH",
];

/** An allowlist rather than an attempt to enumerate every provider variable. */
export function isolatedEnv(source: Record<string, string | undefined> = process.env) {
  const env: Record<string, string> = {};
  for (const key of KEPT) {
    const value = source[key];
    if (value !== undefined) env[key] = value;
  }
  return env;
}

/**
 * Where the server keeps its data. Community has one store file. Enterprise
 * keeps a store per tenant under a data directory, as a multi-tenant
 * deployment does, so tests can create a tenant and sign in to it.
 */
export function storeEnv(edition: string, work: string): Record<string, string> {
  return edition === "enterprise"
    ? { COGNIGRAPH_DATA_DIR: join(work, "tenants") }
    : { COGNIGRAPH_NATIVE_PATH: join(work, "store.redb") };
}

const token = (bytes: number) => randomBytes(bytes).toString("base64url");
const sha256 = (path: string) => createHash("sha256").update(readFileSync(path)).digest("hex");

function freePort(): number {
  const server = Bun.serve({ port: 0, hostname: "127.0.0.1", fetch: () => new Response() });
  const port = server.port as number;
  server.stop(true);
  return port;
}

function buildBinary(edition: string, work: string): string {
  // Cargo reports the actual executable path, respecting CARGO_TARGET_DIR.
  const result = Bun.spawnSync(serverBuild(edition, false), { cwd: root, stderr: "inherit" });
  if (result.exitCode !== 0) throw new Error(`cargo build exited ${result.exitCode}`);
  const binary = join(work, "cognigraph-server");
  copyFileSync(serverExecutable(result.stdout.toString()), binary);
  return binary;
}

async function ready(process: Bun.Subprocess, origin: string, password: string, edition: string) {
  const deadline = Date.now() + 30_000;
  while (Date.now() < deadline) {
    if (process.exitCode !== null) throw new Error(`${edition} server exited during startup`);
    try {
      const login = await fetch(`${origin}/api/auth/login`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ username: "admin", password }),
        signal: AbortSignal.timeout(1000),
      });
      if (login.ok) {
        const { token: bearer } = (await login.json()) as { token: string };
        const session = (await (
          await fetch(`${origin}/api/auth/session`, {
            headers: { Authorization: `Bearer ${bearer}` },
            signal: AbortSignal.timeout(1000),
          })
        ).json()) as { edition: string; auth_enabled: boolean };
        if (session.edition !== edition || !session.auth_enabled) {
          throw new Error("Unexpected server edition or authentication state");
        }
        return;
      }
    } catch (error) {
      if ((error as Error).message.startsWith("Unexpected server")) throw error;
    }
    await Bun.sleep(100);
  }
  throw new Error(`${edition} server did not become ready`);
}

async function runEdition(edition: string, dist: string) {
  const output = join(root, "ui/test-results", edition);
  mkdirSync(output, { recursive: true });
  const work = mkdtempSync(join(tmpdir(), `cognigraph-ui-${edition}-`));
  try {
    const binary = buildBinary(edition, work);
    const port = freePort();
    const origin = `http://127.0.0.1:${port}`;
    const password = token(24);
    const hostPassword = token(24);
    const env: Record<string, string> = {
      ...isolatedEnv(),
      COGNIGRAPH_HOST: "127.0.0.1",
      COGNIGRAPH_PORT: String(port),
      ...storeEnv(edition, work),
      COGNIGRAPH_UI_DIST: dist,
      COGNIGRAPH_AUTH_ENABLED: "true",
      COGNIGRAPH_ADMIN_PASSWORD: password,
      COGNIGRAPH_JWT_SECRET: token(48),
      COGNIGRAPH_EMBEDDING_PROVIDER: "none",
    };
    if (edition === "enterprise") env.COGNIGRAPH_HOST_ADMIN_PASSWORD = hostPassword;
    console.log(`BROWSER [${edition}] ${origin}; disposable Native store; providers disabled`);
    const log = openSync(join(output, "server.log"), "w");
    const server = Bun.spawn([binary], { cwd: work, env, stdout: log, stderr: log });
    try {
      await ready(server, origin, password, edition);
      const tests = Bun.spawnSync(["bun", "--no-env-file", "--bun", "run", "test:browser"], {
        cwd: join(root, "ui"),
        env: {
          ...isolatedEnv(),
          CG_UI_TEST_ORIGIN: origin,
          CG_UI_TEST_EDITION: edition,
          CG_UI_TEST_PASSWORD: password,
          CG_UI_TEST_HOST_PASSWORD: hostPassword,
        },
        stdout: "inherit",
        stderr: "inherit",
      });
      if (tests.exitCode !== 0) {
        throw new Error(`${edition} browser regressions failed (exit ${tests.exitCode})`);
      }
    } finally {
      server.kill("SIGTERM");
      const stopped = await Promise.race([
        server.exited.then(() => true),
        Bun.sleep(10_000).then(() => false),
      ]);
      if (!stopped) {
        server.kill("SIGKILL");
        await server.exited;
      }
      closeSync(log);
      writeFileSync(
        join(output, "runtime.json"),
        `${JSON.stringify(
          {
            edition,
            origin,
            backend: "native",
            binary_sha256: sha256(binary),
            html_sha256: sha256(join(dist, "index.html")),
            server_stopped: server.exitCode !== null || server.signalCode !== null,
            temporary_store_removed_on_exit: true,
          },
          null,
          2,
        )}\n`,
      );
    }
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
  console.log(`PASS browser [${edition}]; server stopped and temporary store removed`);
}

/** Parse the arguments and refuse a missing candidate before building anything. */
export function plan(argv: string[]): { editions: string[]; dist: string } {
  const value = (flag: string) => {
    const at = argv.indexOf(flag);
    return at >= 0 ? argv[at + 1] : undefined;
  };
  const edition = value("--edition") ?? "both";
  if (!["community", "enterprise", "both"].includes(edition)) {
    throw new Error("--edition must be community, enterprise or both");
  }
  const dist = resolve(value("--dist") ?? join(root, "ui/dist"));
  const index = join(dist, "index.html");
  if (!existsSync(index) || !statSync(index).isFile()) {
    throw new Error("Build the production UI first: task ui");
  }
  return { editions: edition === "both" ? ["community", "enterprise"] : [edition], dist };
}

if (import.meta.main) {
  try {
    const { editions, dist } = plan(Bun.argv.slice(2));
    for (const edition of editions) await runEdition(edition, dist);
    console.log("Not included: external providers, model benchmarks or research holdouts.");
  } catch (error) {
    console.error((error as Error).message);
    process.exit(1);
  }
}
