import { afterEach, expect, test } from "bun:test";
import { CogniGraphApi, HEALTH_TIMEOUT_MS } from "./client.ts";

const realFetch = globalThis.fetch;
afterEach(() => {
  globalThis.fetch = realFetch;
});

const json = (status: number, body: unknown) =>
  new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } });

const service = json(200, {
  status: "ok",
  service: "cognigraph",
  version: "9.9.9",
  edition: "community",
});

/** Answers each path with the given response; `"stall"` never answers (but
 * fails like a browser when its signal aborts); `"drop"` fails at once. */
function server(answers: Record<string, Response | "stall" | "drop">) {
  const seen: { path: string; init: RequestInit }[] = [];
  globalThis.fetch = ((url: RequestInfo | URL, init: RequestInit = {}) => {
    const path = new URL(String(url)).pathname;
    seen.push({ path, init });
    const answer = answers[path];
    if (answer === "drop" || answer === undefined) {
      return Promise.reject(new TypeError("Failed to fetch"));
    }
    if (answer === "stall") {
      return new Promise<Response>((_, reject) =>
        init.signal?.addEventListener("abort", () => reject(init.signal?.reason), { once: true }),
      );
    }
    return Promise.resolve(answer.clone());
  }) as typeof fetch;
  return seen;
}

const api = (timeoutMs?: number) =>
  new CogniGraphApi({ baseUrl: "http://127.0.0.1:38473", token: "" }, timeoutMs);

test("a failed database ping keeps the server online with the database detail", async () => {
  server({
    "/health": service,
    "/health/database": json(503, {
      status: "error",
      database: "disconnected",
      error: "ping failed",
    }),
  });
  const health = await api().health();
  expect(health).toMatchObject({
    status: "online",
    version: "9.9.9",
    edition: "community",
    database: "disconnected",
  });
  expect(health.error).toBeUndefined();
});

test("a connected database is reported as such", async () => {
  server({
    "/health": service,
    "/health/database": json(200, { status: "ok", database: "connected" }),
  });
  expect(await api().health()).toMatchObject({ status: "online", database: "connected" });
});

test("a database probe that fails or stalls leaves the database unknown, not the server offline", async () => {
  server({ "/health": service, "/health/database": "drop" });
  expect(await api().health()).toMatchObject({ status: "online", database: "unknown" });

  server({ "/health": service, "/health/database": "stall" });
  const started = performance.now();
  expect(await api(30).health()).toMatchObject({ status: "online", database: "unknown" });
  expect(performance.now() - started).toBeLessThan(1_000);
});

test("an unreachable or failing service is offline", async () => {
  server({ "/health": "drop", "/health/database": "drop" });
  expect(await api().health()).toMatchObject({ status: "offline", error: "Failed to fetch" });

  server({ "/health": json(503, { status: "error" }), "/health/database": "drop" });
  expect(await api().health()).toMatchObject({
    status: "offline",
    error: "Health check answered 503",
  });
});

test("a stalled service probe ends at the health timeout and is aborted", async () => {
  const seen = server({ "/health": "stall", "/health/database": "stall" });
  const health = await api(25).health();
  expect(health.status).toBe("offline");
  expect(health.error).toContain("No answer from the server");
  expect(seen.map(({ init }) => init.signal?.aborted)).toEqual([true, true]);
});

test("health probes wait less than the poll interval even when other requests may wait longer", () => {
  expect(HEALTH_TIMEOUT_MS).toBeLessThan(15_000);
});

test("one failed poll followed by a good one reads online again", async () => {
  const client = api();
  server({ "/health": "drop", "/health/database": "drop" });
  expect((await client.health()).status).toBe("offline");
  server({ "/health": service, "/health/database": json(200, { database: "connected" }) });
  expect((await client.health()).status).toBe("online");
});
