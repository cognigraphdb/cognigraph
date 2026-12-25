// HTTP probe shared by the live checks: release binaries on disposable Native
// stores, a loopback embedding stub, and no external services or model calls.
// Existing environment files are not loaded.
import { closeSync, mkdtempSync, openSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

export const PASSWORD = "synthetic-probe-password";
export const SECRET = "synthetic-probe-jwt-secret-of-at-least-32-bytes";
const DROPPED = ["COGNIGRAPH_", "OPENAI_", "GEMINI_", "DEEPSEEK_", "ZHIPU_", "OLLAMA_", "ARANGO_"];

// Responses are checked field by field by the callers' assertions.
// eslint-disable-next-line @typescript-eslint/no-explicit-any -- parsed JSON of any shape
export type Json = any;
type Env = Record<string, string>;
type Source = Record<string, string | undefined>;

/** The caller's environment without any product, provider or database setting. */
export function filteredEnv(source: Source = process.env): Env {
  const env: Env = {};
  for (const [key, value] of Object.entries(source)) {
    if (value !== undefined && !DROPPED.some((prefix) => key.startsWith(prefix))) env[key] = value;
  }
  return env;
}

/** Only what a binary needs to run: the path, home and temporary folder. */
export function strictEnv(source: Source = process.env): Env {
  const env: Env = {};
  for (const key of ["PATH", "HOME", "TMPDIR"]) {
    const value = source[key];
    if (value !== undefined) env[key] = value;
  }
  return env;
}

export class StatusError extends Error {}

export async function http(
  base: string,
  path: string,
  body?: unknown,
  token?: string,
  method?: string,
  status = 200,
): Promise<Json> {
  return request(base, path, body, token, method, status, JSON.parse);
}

async function request(
  base: string,
  path: string,
  body: unknown,
  token: string | undefined,
  method: string | undefined,
  status: number,
  parse: (text: string) => Json,
): Promise<Json> {
  const headers: Env = { "Content-Type": "application/json" };
  if (token) headers.Authorization = `Bearer ${token}`;
  const verb = method ?? (body === undefined ? "GET" : "POST");
  // A GET or HEAD carries no body; the probes only send one to methods that read it.
  const payload =
    body === undefined || verb === "GET" || verb === "HEAD" ? undefined : JSON.stringify(body);
  const response = await fetch(base + path, {
    method: verb,
    headers,
    body: payload,
    signal: AbortSignal.timeout(10_000),
  });
  const text = await response.text();
  if (response.status !== status) {
    throw new StatusError(`${path} answered ${response.status}, expected ${status}: ${text}`);
  }
  return text ? parse(text) : null;
}

/**
 * Parses JSON keeping integers past 2^53 exact, as BigInt; every other number
 * stays a number. The reviver sees each number's source text.
 */
export function parseExact(text: string): Json {
  return JSON.parse(text, (_key, value, context?: { source?: string }) => {
    const source = context?.source;
    if (typeof value === "number" && source !== undefined && /^-?\d+$/.test(source)) {
      return Number.isSafeInteger(value) ? value : BigInt(source);
    }
    return value;
  });
}

/** `http`, with the response parsed by `parseExact`. */
export async function httpExact(
  base: string,
  path: string,
  body?: unknown,
  token?: string,
  method?: string,
  status = 200,
): Promise<Json> {
  return request(base, path, body, token, method, status, parseExact);
}

/**
 * Equality of parsed JSON values as Python compares them: objects by their
 * entries in any order, arrays in order, an integer and a float by value.
 */
export function equalJson(a: unknown, b: unknown): boolean {
  const numeric = (x: unknown) => typeof x === "number" || typeof x === "bigint";
  if (numeric(a) && numeric(b)) {
    if (typeof a === typeof b) return a === b;
    const [big, num] = (typeof a === "bigint" ? [a, b] : [b, a]) as [bigint, number];
    return Number.isInteger(num) && BigInt(num) === big;
  }
  if (Array.isArray(a) || Array.isArray(b)) {
    return (
      Array.isArray(a) &&
      Array.isArray(b) &&
      a.length === b.length &&
      a.every((item, i) => equalJson(item, b[i]))
    );
  }
  if (a && b && typeof a === "object" && typeof b === "object") {
    const left = Object.keys(a);
    const right = Object.keys(b);
    return (
      left.length === right.length &&
      left.every(
        (key) =>
          Object.hasOwn(b, key) &&
          equalJson((a as Record<string, unknown>)[key], (b as Record<string, unknown>)[key]),
      )
    );
  }
  return a === b;
}

/** A path segment encoded as Python's `quote(text, safe="")` encodes it. */
export function quote(text: string): string {
  return encodeURIComponent(text).replace(
    /[!'()*]/g,
    (c) => `%${c.charCodeAt(0).toString(16).toUpperCase()}`,
  );
}

/** The status of one write, for races where either 200 or 409 is expected. */
export async function statusOf(base: string, path: string, body: unknown, token: string) {
  const response = await fetch(base + path, {
    method: "POST",
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` },
    body: JSON.stringify(body),
    signal: AbortSignal.timeout(10_000),
  });
  await response.arrayBuffer();
  return response.status;
}

/** A deterministic OpenAI-compatible embedding stub on a loopback port. */
export function embeddings() {
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    async fetch(request) {
      const body = (await request.json()) as { input: string | string[] };
      const inputs = typeof body.input === "string" ? [body.input] : body.input;
      return Response.json({
        data: inputs.map((_, index) => ({ embedding: [1.0, 0.0], index })),
        usage: { prompt_tokens: 1, total_tokens: 1 },
      });
    },
  });
  return { url: `http://127.0.0.1:${server.port}/v1`, stop: () => server.stop(true) };
}

export function freePort(): number {
  const server = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch: () => new Response() });
  const port = server.port as number;
  server.stop(true);
  return port;
}

const DEFAULTS: Env = {
  COGNIGRAPH_AUTH_ENABLED: "true",
  COGNIGRAPH_ADMIN_PASSWORD: PASSWORD,
  COGNIGRAPH_HOST_ADMIN_PASSWORD: PASSWORD,
  COGNIGRAPH_JWT_SECRET: SECRET,
  COGNIGRAPH_CGQL_MUTATIONS_ENABLED: "true",
};

type ServerOptions = {
  /** Settings in place of the defaults above; the configuration still wins. */
  defaults?: Env;
  /** Readiness polls, 100 ms apart. */
  attempts?: number;
  /** Stop with SIGKILL and expect death by that signal, to test recovery. */
  crash?: boolean;
};

/**
 * Starts the server with authentication on, runs `check` against it and stops
 * it. The server must become ready within ten seconds and, once the check
 * passes, stop on SIGTERM within fifteen with exit status 0.
 */
export async function withServer<T>(
  binary: string,
  directory: string,
  config: Env,
  base: Env,
  check: (url: string, pid: number) => Promise<T>,
  options: ServerOptions = {},
): Promise<T> {
  const { defaults = DEFAULTS, attempts = 100, crash = false } = options;
  const listen = freePort();
  const env: Env = {
    ...base,
    COGNIGRAPH_PORT: String(listen),
    COGNIGRAPH_HOST: "127.0.0.1",
    ...defaults,
    ...config,
  };
  const logs = mkdtempSync(join(tmpdir(), "cg-probe-"));
  const logPath = join(logs, "server.log");
  const log = openSync(logPath, "w");
  const process_ = Bun.spawn([binary], { cwd: directory, env, stdout: log, stderr: log });
  const url = `http://127.0.0.1:${listen}`;
  let outcome: { passed: true; value: T } | { passed: false; error: unknown };
  try {
    let ready = false;
    for (let attempt = 0; attempt < attempts && !ready; attempt++) {
      if (process_.exitCode !== null) throw new Error(readFileSync(logPath, "utf8"));
      try {
        await http(url, "/health/database");
        ready = true;
      } catch (error) {
        if (error instanceof StatusError) throw error;
        await Bun.sleep(100);
      }
    }
    if (!ready) throw new Error("server readiness timed out");
    outcome = { passed: true, value: await check(url, process_.pid) };
  } catch (error) {
    outcome = { passed: false, error };
  }
  let stopped = true;
  if (process_.exitCode === null) {
    process_.kill(crash ? "SIGKILL" : "SIGTERM");
    stopped = await Promise.race([
      process_.exited.then(() => true),
      Bun.sleep(15_000).then(() => false),
    ]);
    if (!stopped) {
      process_.kill("SIGKILL");
      await process_.exited;
    }
  }
  closeSync(log);
  const output = readFileSync(logPath, "utf8");
  rmSync(logs, { recursive: true, force: true });
  // A failure in the check is the one to report; how the server stopped only
  // matters once the check passed.
  if (!outcome.passed) throw outcome.error;
  if (!stopped) throw new Error("server did not shut down cleanly");
  if (crash) {
    if (process_.signalCode !== "SIGKILL") {
      throw new Error(
        `server was not killed: exit ${process_.exitCode}, signal ${process_.signalCode}`,
      );
    }
  } else if (process_.exitCode !== 0) {
    throw new Error(`server exited ${process_.exitCode}: ${output}`);
  }
  return outcome.value;
}

export async function login(base: string, username = "admin"): Promise<string> {
  return (await http(base, "/api/auth/login", { username, password: PASSWORD })).token;
}

/** A Community start that must be refused for an Enterprise-only setting. */
export function rejectedStart(binary: string, directory: string, config: Env, base: Env) {
  const result = Bun.spawnSync([binary], {
    cwd: directory,
    env: { ...base, ...config },
    stdout: "pipe",
    stderr: "pipe",
    timeout: 15_000,
  });
  const stderr = result.stderr.toString();
  if (result.exitCode === 0)
    throw new Error(`server started with ${Object.keys(config).join(", ")}`);
  if (!stderr.includes("enterprise_feature_required")) {
    throw new Error(`refusal does not name enterprise_feature_required: ${stderr}`);
  }
}

export function cli(
  binary: string,
  base: string,
  command: string[],
  options: { token?: string; success?: boolean; env?: Env } = {},
): string {
  const { token, success = true, env = filteredEnv() } = options;
  const args = [binary, "--url", base, ...(token ? ["--token", token] : []), ...command];
  const result = Bun.spawnSync(args, { env, stdout: "pipe", stderr: "pipe", timeout: 15_000 });
  const stdout = result.stdout.toString();
  const stderr = result.stderr.toString();
  if ((result.exitCode === 0) !== success) {
    throw new Error(`CLI ${command.join(" ")} exited ${result.exitCode}: ${stdout} ${stderr}`);
  }
  if (!success && !stderr.includes("enterprise_feature_required")) {
    throw new Error(
      `CLI ${command.join(" ")} refusal does not name enterprise_feature_required: ${stderr}`,
    );
  }
  return stdout;
}
