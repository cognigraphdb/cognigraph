/** Login is one attempt, whatever call options it is given; a raw request can still opt in. */
import { describe, expect, test } from "bun:test";
import {
  BadGatewayError,
  CogniGraph,
  GatewayTimeoutError,
  NetworkError,
  RateLimitError,
  TimeoutError,
  UnavailableError,
} from "../../src/index.js";
import type { LoginOptions } from "../../src/types.js";
import { fakeFetch, type Reply } from "./fake.js";

const BASE = "http://db.test:3000/";
const fast = { attempts: 3, baseMs: 1, maxMs: 5 };
const session = { status: 200, json: { token: "jwt", expires_in: 900 } };

/** Every retryable failure, each followed by a valid login a retry would reach. */
const RETRYABLE: { name: string; reply: Reply; error: unknown }[] = [
  { name: "408", reply: { status: 408, json: { error: "slow" } }, error: TimeoutError },
  { name: "429", reply: { status: 429, json: { error: "busy" } }, error: RateLimitError },
  { name: "502", reply: { status: 502, text: "bad gateway" }, error: BadGatewayError },
  { name: "503", reply: { status: 503, json: { error: "down" } }, error: UnavailableError },
  { name: "504", reply: { status: 504, text: "gateway timeout" }, error: GatewayTimeoutError },
  { name: "network", reply: new TypeError("connection refused"), error: NetworkError },
];

/** Login options that ask for retries in every way a caller can combine them. */
const OPTIONS: { name: string; options: LoginOptions }[] = [
  { name: "idempotent", options: { idempotent: true } },
  { name: "idempotent with a tenant", options: { idempotent: true, tenant: "acme" } },
  { name: "idempotent with a timeout", options: { idempotent: true, timeoutMs: 1000 } },
  {
    name: "idempotent with a signal",
    options: { idempotent: true, signal: new AbortController().signal },
  },
];

describe("login is a single attempt", () => {
  for (const { name, options } of OPTIONS) {
    test(`${name}: every retryable failure is raised after one request`, async () => {
      for (const failure of RETRYABLE) {
        const fake = fakeFetch(failure.reply, session);
        const db = new CogniGraph({ baseUrl: BASE, fetch: fake.fetch, retry: fast });
        const error = await db.login("ann", "secret", options).catch((e: unknown) => e);
        expect([failure.name, error]).toEqual([failure.name, expect.any(failure.error as never)]);
        expect([failure.name, fake.calls.length]).toEqual([failure.name, 1]);
      }
    });
  }

  test("a timeout is raised after one request, even with idempotent set", async () => {
    const fake = fakeFetch("hang", session);
    const db = new CogniGraph({ baseUrl: BASE, fetch: fake.fetch, retry: fast });
    const error = await db
      .login("ann", "secret", { idempotent: true, timeoutMs: 20 })
      .catch((e: unknown) => e);
    expect(error).toBeInstanceOf(TimeoutError);
    expect(fake.calls).toHaveLength(1);
  });

  test("the tenant is still sent, and only it is added to the credentials", async () => {
    const fake = fakeFetch(session);
    const db = new CogniGraph({ baseUrl: BASE, fetch: fake.fetch, retry: fast });
    await db.login("ann", "secret", { idempotent: true, tenant: "acme", timeoutMs: 1000 });
    expect(fake.calls[0]?.body).toEqual({ username: "ann", password: "secret", tenant: "acme" });
  });

  test("one shared options object: a read retries, login does not", async () => {
    const shared = { idempotent: true, timeoutMs: 1000 };
    const fake = fakeFetch(
      { status: 503, json: { error: "down" } },
      { status: 200, json: { results: [1] } },
      { status: 503, json: { error: "down" } },
      session,
    );
    const db = new CogniGraph({ baseUrl: BASE, fetch: fake.fetch, retry: fast });
    expect(await db.query("RETURN 1", {}, shared)).toEqual([1]);
    expect(fake.calls).toHaveLength(2);
    await db.login("ann", "secret", shared).catch(() => undefined);
    expect(fake.calls).toHaveLength(3);
  });

  test("a raw request to the login route can still opt in", async () => {
    const fake = fakeFetch({ status: 503, json: { error: "down" } }, session);
    const db = new CogniGraph({ baseUrl: BASE, fetch: fake.fetch, retry: fast });
    const body = await db.request<{ token: string }>(
      "POST",
      "/api/auth/login",
      { username: "ann", password: "secret" },
      { idempotent: true },
    );
    expect(body.token).toBe("jwt");
    expect(fake.calls).toHaveLength(2);
  });
});
