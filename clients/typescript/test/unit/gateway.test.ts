import { describe, expect, test } from "bun:test";
import {
  BadGatewayError,
  CogniGraph,
  CogniGraphError,
  GatewayTimeoutError,
  ProtocolError,
  ServerError,
} from "../../src/index.js";
import { fakeFetch, type Reply } from "./fake.js";

// A server behind a reverse proxy or platform router: during a restart the
// proxy answers 502 or 504, or its own 503 page.

const BASE = "http://db.test:3000/";
const fast = { attempts: 3, baseMs: 1, maxMs: 5 };
const ok = (json: unknown) => ({ status: 200, json });

function retrying(...replies: Reply[]) {
  const fake = fakeFetch(...replies);
  const db = new CogniGraph({ baseUrl: BASE, fetch: fake.fetch, retry: fast });
  return { db, calls: fake.calls };
}

/** The error a call rejects with; fails the test if it resolves. */
async function failure(promise: Promise<unknown>): Promise<unknown> {
  try {
    await promise;
  } catch (error) {
    return error;
  }
  throw new Error("expected the call to fail");
}

describe("gateway statuses", () => {
  for (const [status, kind] of [
    [502, BadGatewayError],
    [504, GatewayTimeoutError],
  ] as const) {
    test(`${status} is a retryable server error with the proxy's text`, async () => {
      const { db } = retrying({ status, text: "<html><h1>Bad gateway</h1></html>" });
      const error = await failure(db.mutate("RETURN 1"));
      expect(error).toBeInstanceOf(kind);
      expect(error).toBeInstanceOf(ServerError);
      expect(error).toBeInstanceOf(CogniGraphError);
      const typed = error as CogniGraphError;
      expect(typed.status).toBe(status);
      expect(typed.retryable).toBe(true);
      expect(typed.message).toContain("Bad gateway");
    });

    test(`a read that gets ${status} is retried and then succeeds`, async () => {
      const { db, calls } = retrying({ status, text: "proxy" }, ok({ results: [1] }));
      expect(await db.query("RETURN 1")).toEqual([1]);
      expect(calls).toHaveLength(2);
    });

    test(`a read that keeps getting ${status} stops after the configured attempts`, async () => {
      const { db, calls } = retrying({ status, text: "proxy" });
      expect(await failure(db.documents.get("notes", "a"))).toBeInstanceOf(kind);
      expect(calls).toHaveLength(fast.attempts);
    });

    test(`a write that gets ${status} is not retried`, async () => {
      const { db, calls } = retrying({ status, text: "proxy" });
      expect(await failure(db.documents.create("notes", {}))).toBeInstanceOf(kind);
      expect(await failure(db.mutate("INSERT {} INTO notes"))).toBeInstanceOf(kind);
      expect(calls).toHaveLength(2);
    });

    test(`without a retry policy a ${status} read is tried once`, async () => {
      const fake = fakeFetch({ status, text: "proxy" }, ok({ results: [] }));
      const db = new CogniGraph({ baseUrl: BASE, fetch: fake.fetch });
      expect(await failure(db.query("RETURN 1"))).toBeInstanceOf(kind);
      expect(fake.calls).toHaveLength(1);
    });
  }

  test("other 5xx statuses stay plain server errors and are not retried", async () => {
    for (const status of [500, 501, 505]) {
      const { db, calls } = retrying({ status, text: "x" });
      const error = await failure(db.query("RETURN 1"));
      expect(error).toBeInstanceOf(ServerError);
      expect(error).not.toBeInstanceOf(BadGatewayError);
      expect(error).not.toBeInstanceOf(GatewayTimeoutError);
      expect((error as CogniGraphError).retryable).toBe(false);
      expect(calls).toHaveLength(1);
    }
  });
});

describe("database health behind a proxy", () => {
  test("a 503 HTML page is reported as down with its text, not thrown", async () => {
    const page = "<html><body>503 Service Temporarily Unavailable</body></html>";
    const { db } = retrying({ status: 503, text: page });
    expect(await db.databaseHealth()).toEqual({ ok: false, status: 503, body: page });
  });

  test("a 503 with an empty body is reported as down", async () => {
    const { db } = retrying({ status: 503, text: "" });
    expect(await db.databaseHealth()).toEqual({ ok: false, status: 503, body: null });
  });

  test("the server's own JSON 503 is still reported with its body", async () => {
    const body = { status: "error", database: "disconnected", error: "ping failed" };
    const { db, calls } = retrying({ status: 503, json: body });
    expect(await db.databaseHealth()).toEqual({ ok: false, status: 503, body });
    // Reported, not retried: a 503 is the answer this call asks for.
    expect(calls).toHaveLength(1);
  });

  test("a 200 that is not JSON is still a protocol error", async () => {
    const { db } = retrying({ status: 200, text: "<html>" });
    expect(await failure(db.databaseHealth())).toBeInstanceOf(ProtocolError);
  });

  test("a non-JSON 503 from any other call is still an error", async () => {
    const { db } = retrying({ status: 503, text: "<html>down</html>" });
    const error = await failure(db.health());
    expect(error).toBeInstanceOf(CogniGraphError);
    expect(error).not.toBeInstanceOf(ProtocolError);
    expect((error as CogniGraphError).status).toBe(503);
  });

  test("a 502 or 504 from the proxy while checking database health is retried", async () => {
    const { db, calls } = retrying(
      { status: 502, text: "proxy" },
      { status: 504, text: "proxy" },
      ok({ status: "ok", database: "connected" }),
    );
    expect(await db.databaseHealth()).toEqual({
      ok: true,
      status: 200,
      body: { status: "ok", database: "connected" },
    });
    expect(calls).toHaveLength(3);
  });
});
