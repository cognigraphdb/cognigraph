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
import { join } from "node:path";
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
  /** How long to wait for `/health/database`, in milliseconds; defaults to ten seconds. */
  readyTimeoutMs?: number;
}

async function stopChild(child: Subprocess): Promise<void> {
  if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
  await child.exited;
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
    child = Bun.spawn([binary], {
      cwd: directory,
      env,
      stdin: "ignore",
      stdout: "ignore",
      stderr: "pipe",
    });
    const baseUrl = `http://127.0.0.1:${port}`;
    const deadline = Date.now() + (options.readyTimeoutMs ?? 10_000);
    for (;;) {
      if (child.exitCode !== null || child.signalCode !== null) {
        throw new Error(`server exited: ${await new Response(child.stderr).text()}`);
      }
      try {
        if ((await fetch(`${baseUrl}/health/database`)).ok) break;
      } catch {
        // not listening yet
      }
      if (Date.now() > deadline) throw new Error("server did not become ready");
      await Bun.sleep(50);
    }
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
