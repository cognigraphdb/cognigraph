import { afterEach, describe, expect, mock, test } from "bun:test";
import type { SessionContext } from "../lib/access.ts";
import { ApiError, CogniGraphApi } from "./client.ts";

const realFetch = globalThis.fetch;
afterEach(() => {
  globalThis.fetch = realFetch;
});

function respond(status: number, body: unknown, contentType = "application/json") {
  const fetchMock = mock(
    async (_url: RequestInfo | URL, _init?: RequestInit) =>
      new Response(typeof body === "string" ? body : JSON.stringify(body), {
        status,
        headers: { "Content-Type": contentType },
      }),
  );
  globalThis.fetch = fetchMock as unknown as typeof fetch;
  return fetchMock;
}
const api = (token = "") => new CogniGraphApi({ baseUrl: "http://127.0.0.1:38471", token });

test("health carries only recognized product editions for provisioning choices", async () => {
  for (const edition of ["community", "enterprise", "unknown", undefined]) {
    respond(200, { status: "ok", database: "connected", edition });
    expect((await api().health()).edition).toBe(
      edition === "community" || edition === "enterprise" ? edition : undefined,
    );
  }
});

describe("verified session context", () => {
  const context: SessionContext = {
    auth_enabled: true,
    edition: "enterprise",
    scopes: ["promotion-read", "policy-author"],
    user: { key: "qa", username: "qa-author", role: "policy-author", tenant: "qa-tenant" },
  };
  test("verifies governance identity without needing a tenant-data catalog", async () => {
    const fetchMock = respond(200, context);
    expect(await api("synthetic-token").sessionContext()).toEqual(context);
    expect(fetchMock.mock.calls).toHaveLength(1);
    expect(fetchMock.mock.calls[0]?.[0]).toBe("http://127.0.0.1:38471/api/auth/session");
  });
  test("accepts explicit anonymous mode without inventing a role", async () => {
    const anonymous: SessionContext = {
      auth_enabled: false,
      edition: "community",
      scopes: [],
      user: null,
    };
    respond(200, anonymous);
    expect(await api().sessionContext()).toEqual(anonymous);
  });
  test("401 invalidates an expired bearer session", async () => {
    respond(401, { error: "Authentication required" });
    const client = api("synthetic-token");
    const expired = mock(() => {});
    client.onUnauthorized = expired;
    await expect(client.sessionContext()).rejects.toThrow("Authentication required");
    expect(expired).toHaveBeenCalledTimes(1);
  });
  test("denied, missing, limited, and failing endpoints never imply anonymous access", async () => {
    for (const status of [403, 404, 429, 500, 503]) {
      respond(status, { error: "Unavailable" });
      await expect(api().sessionContext()).rejects.toThrow("Unavailable");
    }
  });
  test("HTML, unverified identity and malformed scope/edition responses stay closed", async () => {
    for (const body of [
      "<!doctype html><title>UI</title>",
      null,
      [],
      {},
      { collections: [] },
      { ...context, edition: "unknown" },
      { ...context, user: null },
      { ...context, user: { ...context.user, tenant: "" } },
      { ...context, scopes: "admin" },
      { ...context, scopes: [1] },
      { ...context, auth_enabled: false },
      { ...context, auth_enabled: false, user: null },
    ]) {
      respond(200, body);
      await expect(api().sessionContext()).rejects.toThrow("valid CogniGraph session response");
    }
  });
  test("connection failure and timeout propagate, with a bounded probe signal", async () => {
    let signal: AbortSignal | undefined;
    globalThis.fetch = mock(async (_url: unknown, init?: RequestInit) => {
      signal = init?.signal ?? undefined;
      throw new TypeError("Failed to fetch");
    }) as unknown as typeof fetch;
    await expect(api().sessionContext()).rejects.toThrow("Failed to fetch");
    expect(signal).toBeInstanceOf(AbortSignal);
    globalThis.fetch = mock(async () => {
      throw new DOMException("Probe timed out", "TimeoutError");
    }) as unknown as typeof fetch;
    await expect(api().sessionContext()).rejects.toThrow("Probe timed out");
  });
});

describe("raw download", () => {
  // Integers past 2^53, a negative one, a float with a zero fraction and
  // spacing that JSON.stringify would not reproduce.
  const served = '{\n  "big": 9007199254740993, "negative": -9007199254740993,\n  "ratio": 1.0 }';
  test("returns the served bytes unchanged, under /api, with the bearer token", async () => {
    const fetchMock = respond(200, served);
    const blob = await api("synthetic-token").download("/admin/export");
    expect(await blob.text()).toBe(served);
    expect(blob.size).toBe(new TextEncoder().encode(served).length);
    expect(fetchMock.mock.calls[0]?.[0]).toBe("http://127.0.0.1:38471/api/admin/export");
    const headers = new Headers(fetchMock.mock.calls[0]?.[1]?.headers);
    expect(headers.get("Authorization")).toBe("Bearer synthetic-token");
  });
  test("an empty body is an empty file, not an error", async () => {
    respond(200, "");
    expect((await api().download("/admin/export")).size).toBe(0);
  });
  test("errors carry the server's message and status, and 401 ends the session", async () => {
    respond(403, { error: "Admin required" });
    const denied = api().download("/admin/export");
    await expect(denied).rejects.toThrow("Admin required");
    await expect(denied).rejects.toMatchObject({ status: 403 });
    respond(401, { error: "Authentication required" });
    const client = api("synthetic-token");
    const expired = mock(() => {});
    client.onUnauthorized = expired;
    await expect(client.download("/admin/export")).rejects.toThrow("Authentication required");
    expect(expired).toHaveBeenCalledTimes(1);
    respond(502, "<html>bad gateway</html>", "text/html");
    await expect(api().download("/admin/export")).rejects.toMatchObject({ status: 502 });
  });
});

describe("exact document reads", () => {
  const stored =
    '{"_key":"wide","big":9007199254740993,"negative":-9007199254740993,"ratio":1.0,"score":0.5}';

  test("exact reads keep the server's number text", async () => {
    respond(200, stored);
    const client = api();
    expect(JSON.stringify(await client.getExact("/documents/qa/wide"))).toBe(stored);
    respond(200, stored);
    expect(JSON.stringify(await client.postExact("/search/query", { query: "q" }))).toBe(stored);
  });

  test("an exact patch sends the numbers as read and reads the answer exactly", async () => {
    const fetchMock = respond(200, stored);
    const client = api();
    const document = (await client.getExact<Record<string, unknown>>("/documents/qa/wide")) ?? {};
    const answer = await client.patchExact("/documents/qa/wide", {
      big: document.big,
      ratio: document.ratio,
    });
    expect(fetchMock.mock.calls[1]?.[1]?.body).toBe('{"big":9007199254740993,"ratio":1.0}');
    expect(JSON.stringify(answer)).toBe(stored);
  });

  test("other reads keep plain numbers", async () => {
    respond(200, stored);
    const read = await api().get<Record<string, unknown>>("/documents/qa/wide");
    expect(read.ratio).toBe(1);
    expect(typeof read.big).toBe("number");
  });

  test("an exact read of an error answer still fails with its message", async () => {
    respond(404, { error: "document not found" });
    await expect(api().getExact("/documents/qa/missing")).rejects.toThrow("document not found");
  });
});

describe("changing the signed-in user's own password", () => {
  test("a wrong current password is refused with the server's words and keeps the session", async () => {
    const fetchMock = respond(401, {
      error: "Authentication error: the current password is not correct",
    });
    const client = api("synthetic-token");
    const expired = mock(() => {});
    client.onUnauthorized = expired;
    await expect(
      client.changeOwnPassword({ current_password: "wrong", new_password: "next" }),
    ).rejects.toThrow("the current password is not correct");
    expect(expired).not.toHaveBeenCalled();
    expect(fetchMock.mock.calls[0]?.[0]).toBe("http://127.0.0.1:38471/api/auth/password");
    const init = fetchMock.mock.calls[0]?.[1];
    expect(init?.method).toBe("POST");
    expect(JSON.parse(String(init?.body))).toEqual({
      current_password: "wrong",
      new_password: "next",
    });
    expect(new Headers(init?.headers).get("Authorization")).toBe("Bearer synthetic-token");
  });

  test("a change answers with the revoked sessions", async () => {
    respond(200, { status: "changed", sessions_revoked: true });
    expect(
      await api("synthetic-token").changeOwnPassword({ current_password: "a", new_password: "b" }),
    ).toEqual({ status: "changed", sessions_revoked: true });
  });

  test("other requests still end the session on 401", async () => {
    respond(401, { error: "Authentication required" });
    const client = api("synthetic-token");
    const expired = mock(() => {});
    client.onUnauthorized = expired;
    await expect(client.post("/auth/password", {})).rejects.toThrow("Authentication required");
    expect(expired).toHaveBeenCalledTimes(1);
  });
});

describe("sign-in", () => {
  test("a tenant is sent only when one is given", async () => {
    const fetchMock = respond(200, {
      token: "jwt",
      role: "editor",
      tenant: "acme",
      expires_in: 900,
    });
    expect(await api().login("ann", "shared", "acme")).toEqual({
      token: "jwt",
      role: "editor",
      tenant: "acme",
    });
    await api().login("ann", "shared");
    await api().login("ann", "shared", "");
    const bodies = fetchMock.mock.calls.map((call) => JSON.parse(String(call[1]?.body)));
    expect(bodies).toEqual([
      { username: "ann", password: "shared", tenant: "acme" },
      { username: "ann", password: "shared" },
      { username: "ann", password: "shared" },
    ]);
  });

  test("the server's request for a tenant keeps its code; a wrong password has none", async () => {
    const error =
      "Authentication error: these credentials open accounts in more than one tenant; sign in with `tenant`";
    respond(401, { error, code: "tenant_required" });
    const ambiguous = await api()
      .login("ann", "shared")
      .catch((reason: unknown) => reason);
    expect(ambiguous).toBeInstanceOf(ApiError);
    expect([(ambiguous as ApiError).status, (ambiguous as ApiError).code]).toEqual([
      401,
      "tenant_required",
    ]);
    respond(401, { error: "Authentication error: invalid credentials" });
    const wrong = await api()
      .login("ann", "nope")
      .catch((reason: unknown) => reason);
    expect([(wrong as ApiError).status, (wrong as ApiError).code]).toEqual([401, undefined]);
  });
});
