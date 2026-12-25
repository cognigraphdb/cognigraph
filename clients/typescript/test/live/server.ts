/**
 * A disposable CogniGraph server for live client tests: fresh store, fresh
 * credentials, loopback only. The binary comes from CG_CLIENT_SERVER_BIN;
 * a missing binary fails the run instead of skipping it. A start that fails
 * leaves nothing behind: the child, if one was started, is stopped and the
 * directory holding its store is removed before the error is thrown.
 */
import { mkdtempSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import type { Subprocess } from "bun";

export const PASSWORD = "synthetic-client-password";

async function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const probe = createServer();
    probe.once("error", reject);
    probe.listen(0, "127.0.0.1", () => {
      const address = probe.address();
      probe.close(() => resolve(typeof address === "object" && address ? address.port : 0));
    });
  });
}

export interface LiveServer {
  baseUrl: string;
  stop(): Promise<void>;
}

export interface StartOptions {
  /** The server binary; defaults to CG_CLIENT_SERVER_BIN. */
  binary?: string;
  /** Where the server's directory is created; defaults to the system temporary directory. */
  parent?: string;
  /**
   * How long the server has to answer `/health/database` with a success, in
   * milliseconds; defaults to ten seconds. A success after that is refused.
   */
  readyTimeoutMs?: number;
  /** Called with the server's process ID as soon as it is spawned. */
  onSpawn?: (pid: number) => void;
}

/** How long a server that exited has to close its error output before it is reported without it. */
const STDERR_GRACE_MS = 1_000;

async function stopChild(child: Subprocess): Promise<void> {
  if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
  await child.exited;
}

/**
 * Waits until `url` answers with a success. Throws when the child exits or
 * `timeoutMs` has passed, even if a health request never settles, ignores
 * its signal or succeeds late.
 */
async function untilReady(
  child: Subprocess<"ignore", "ignore", "pipe">,
  url: string,
  timeoutMs: number,
): Promise<void> {
  const deadline = performance.now() + timeoutMs;
  const expiry = new AbortController();
  const expired = new Promise<false>((resolve) => {
    expiry.signal.addEventListener("abort", () => resolve(false));
  });
  const timer = setTimeout(() => expiry.abort(), timeoutMs);
  try {
    for (;;) {
      if (child.exitCode !== null || child.signalCode !== null) {
        const output = await Promise.race([
          new Response(child.stderr).text(),
          Bun.sleep(STDERR_GRACE_MS).then(() => "(its error output stayed open)"),
        ]);
        throw new Error(`server exited: ${output}`);
      }
      const answered = fetch(url, { signal: expiry.signal }).then(
        (response) => response.ok,
        () => false, // not listening yet
      );
      const ok = await Promise.race([answered, expired]);
      // The clock is read as well: a busy process can run the timer late.
      if (expiry.signal.aborted || performance.now() >= deadline) {
        throw new Error("server did not become ready");
      }
      if (ok) return;
      await Promise.race([Bun.sleep(50), expired]);
    }
  } finally {
    clearTimeout(timer);
  }
}

export async function startServer(options: StartOptions = {}): Promise<LiveServer> {
  const binary = options.binary ?? process.env.CG_CLIENT_SERVER_BIN;
  if (!binary) throw new Error("CG_CLIENT_SERVER_BIN must name a cognigraph-server binary");
  const directory = mkdtempSync(join(options.parent ?? tmpdir(), "client-live-"));
  let child: Subprocess<"ignore", "ignore", "pipe"> | undefined;
  try {
    const port = await freePort();
    const env: Record<string, string> = {
      PATH: process.env.PATH ?? "",
      HOME: directory,
      COGNIGRAPH_HOST: "127.0.0.1",
      COGNIGRAPH_PORT: String(port),
      COGNIGRAPH_AUTH_ENABLED: "true",
      COGNIGRAPH_ADMIN_PASSWORD: PASSWORD,
      COGNIGRAPH_HOST_ADMIN_PASSWORD: PASSWORD,
      COGNIGRAPH_JWT_SECRET: "synthetic-client-jwt-secret-with-enough-length",
      COGNIGRAPH_CGQL_MUTATIONS_ENABLED: "true",
      COGNIGRAPH_EMBEDDING_PROVIDER: "none",
      COGNIGRAPH_NATIVE_PATH: join(directory, "store.redb"),
    };
    // It runs in a directory of its own, where a relative path means another file.
    child = Bun.spawn([resolve(binary)], {
      cwd: directory,
      env,
      stdin: "ignore",
      stdout: "ignore",
      stderr: "pipe",
    });
    options.onSpawn?.(child.pid);
    const baseUrl = `http://127.0.0.1:${port}`;
    await untilReady(child, `${baseUrl}/health/database`, options.readyTimeoutMs ?? 10_000);
    const running = child;
    return {
      baseUrl,
      async stop() {
        running.kill("SIGTERM");
        await running.exited;
        rmSync(directory, { recursive: true, force: true });
      },
    };
  } catch (error) {
    if (child) await stopChild(child);
    rmSync(directory, { recursive: true, force: true });
    throw error;
  }
}
