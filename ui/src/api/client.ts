import { parseSessionContext, type SessionContext } from "../lib/access.ts";
import { parseExactJson } from "../lib/exact-json.ts";
import type { ApiConfig, HealthSnapshot, JsonObject } from "../types.ts";

export class ApiError extends Error {
  /** The failing line of a script, and how the script got there. */
  readonly line?: number;
  readonly traceback?: string;

  constructor(
    message: string,
    readonly status: number,
    /** The server's error code, such as `tenant_required`, when it sent one. */
    readonly code?: string,
    place: { line?: number; traceback?: string } = {},
  ) {
    super(message);
    this.line = place.line;
    this.traceback = place.traceback;
  }
}

/** How long the console waits for any answer. The server ends a request at
 * its own timeout (30 s by default) first; this bounds a server that accepts
 * the connection and never answers. */
export const REQUEST_TIMEOUT_MS = 300_000;

/** How long one health probe waits; the console polls every 15 s. */
export const HEALTH_TIMEOUT_MS = 10_000;

/** A request path with a `.`, `..` or empty segment, refused before sending:
 * URLs drop or merge such a segment whatever its encoding, so the request
 * would reach another resource (a document keyed `..` would turn a delete
 * into a call on the collection list). */
export class UnsendablePathError extends Error {
  constructor(readonly segment: string) {
    super(
      `${JSON.stringify(segment)} cannot be sent as a path segment: URLs drop or merge it, so the request would reach another resource`,
    );
    this.name = "UnsendablePathError";
  }
}

/** Refuse a path whose segments a URL would rewrite. */
function assertSendable(path: string) {
  const pathname = path.split(/[?#]/, 1)[0] ?? "";
  for (const raw of pathname.split("/").slice(1)) {
    let segment = raw;
    try {
      segment = decodeURIComponent(raw);
    } catch {
      // Not valid percent-encoding: the server rejects it; no dot segment.
    }
    if (segment === "" || segment === "." || segment === "..") {
      throw new UnsendablePathError(segment);
    }
  }
}

export class RequestTimeoutError extends Error {
  constructor(readonly timeoutMs: number) {
    super(`No answer from the server within ${Math.round(timeoutMs / 1000)} s`);
    this.name = "RequestTimeoutError";
  }
}

/** A caller's signal declares the request safe to abort: pass one only for
 * reads. Reads are aborted when it fires or at the timeout. */
export type RequestOptions = { signal?: AbortSignal };

export class CogniGraphApi {
  /// Called when a request made WITH a bearer token gets a 401 — the session
  /// expired or was revoked. Lets the app shell drop back to the login
  /// screen instead of leaving the user clicking into errors.
  onUnauthorized?: () => void;

  constructor(
    private readonly config: ApiConfig,
    private readonly timeoutMs = REQUEST_TIMEOUT_MS,
    // A snapshot export streams the whole store.
    private readonly downloadTimeoutMs = timeoutMs * 6,
  ) {}

  // Application endpoints live under `/api` (the UI owns `/`). Feature code
  // calls `get("/documents")` etc.; the `/api` prefix is applied here, once.
  // Operational routes (`/health`) stay at the root — see `fetchAt`.
  async request<T>(path: string, init: RequestInit = {}): Promise<T> {
    return this.fetchAt<T>(`/api${path}`, init);
  }

  private fetchAt<T>(path: string, init: RequestInit = {}, exact = false): Promise<T> {
    return this.send(path, init, this.timeoutMs, async (response) => {
      const text = await response.text();
      const payload = text ? safeJson(text, exact) : undefined;
      if (!response.ok) this.fail(response, payload);
      return payload as T;
    });
  }

  // The response body exactly as served, never parsed. A JSON parse turns
  // integers past 2^53 into nearby doubles and `1.0` into `1`, so anything
  // saved for a later restore (the snapshot export) must not go through it.
  download(path: string): Promise<Blob> {
    return this.send(`/api${path}`, {}, this.downloadTimeoutMs, async (response) => {
      if (!response.ok) {
        const text = await response.text();
        this.fail(response, text ? safeJson(text) : undefined);
      }
      return response.blob();
    });
  }

  // One exchange, from the request to the end of `read`, bounded by
  // `timeoutMs`. A GET, or a request whose caller passed a signal, is aborted
  // by that signal or at the timeout. Any other request may write, so it is
  // never aborted: past the timeout the caller gets the error and the request
  // is left to finish or to meet the server's own timeout.
  private async send<T>(
    path: string,
    init: RequestInit,
    timeoutMs: number,
    read: (response: Response) => Promise<T>,
  ): Promise<T> {
    assertSendable(path);
    const headers = new Headers(init.headers);
    if (init.body) headers.set("Content-Type", "application/json");
    if (this.config.token) headers.set("Authorization", `Bearer ${this.config.token}`);
    const url = `${this.config.baseUrl.replace(/\/$/, "")}${path}`;
    const timeout = AbortSignal.timeout(timeoutMs);
    const abortable = (init.method ?? "GET").toUpperCase() === "GET" || init.signal != null;
    if (abortable) {
      const signal = init.signal ? AbortSignal.any([init.signal, timeout]) : timeout;
      try {
        return await read(await fetch(url, { ...init, headers, signal }));
      } catch (error) {
        if (timeout.aborted && !init.signal?.aborted) throw new RequestTimeoutError(timeoutMs);
        throw error;
      }
    }
    const exchange = fetch(url, { ...init, headers }).then(read);
    return new Promise<T>((resolve, reject) => {
      const expire = () => reject(new RequestTimeoutError(timeoutMs));
      timeout.addEventListener("abort", expire, { once: true });
      exchange.then(resolve, reject).finally(() => timeout.removeEventListener("abort", expire));
    });
  }

  private fail(response: Response, payload: unknown, endsSession = true): never {
    if (endsSession && response.status === 401 && this.config.token) this.onUnauthorized?.();
    const body = isObject(payload) ? payload : {};
    const detail = String(body.error ?? body.message ?? response.statusText);
    const text = (value: unknown) => (typeof value === "string" ? value : undefined);
    throw new ApiError(
      detail || `Request failed with ${response.status}`,
      response.status,
      text(body.code),
      {
        line: typeof body.line === "number" ? body.line : undefined,
        traceback: text(body.traceback),
      },
    );
  }

  get<T>(path: string, options: RequestOptions = {}) {
    return this.request<T>(path, options);
  }

  post<T>(path: string, body?: unknown, options: RequestOptions = {}) {
    return this.request<T>(path, {
      ...options,
      method: "POST",
      body: body ? JSON.stringify(body) : undefined,
    });
  }

  patch<T>(path: string, body: unknown) {
    return this.request<T>(path, { method: "PATCH", body: JSON.stringify(body) });
  }

  // Document data read with exact numbers (see `lib/exact-json.ts`): an
  // integer past 2^53 or a float such as `1.0` keeps the server's text, and
  // sending it back writes that text. Only for document content shown or
  // edited as JSON; other reads keep plain numbers for arithmetic.
  getExact<T>(path: string, options: RequestOptions = {}) {
    return this.fetchAt<T>(`/api${path}`, options, true);
  }

  postExact<T>(path: string, body: unknown, options: RequestOptions = {}) {
    return this.fetchAt<T>(
      `/api${path}`,
      { ...options, method: "POST", body: JSON.stringify(body) },
      true,
    );
  }

  patchExact<T>(path: string, body: unknown) {
    return this.fetchAt<T>(`/api${path}`, { method: "PATCH", body: JSON.stringify(body) }, true);
  }

  delete<T>(path: string) {
    return this.request<T>(path, { method: "DELETE" });
  }

  // Exchange credentials for a session token. POST /api/auth/login. A tenant
  // picks the account when the password opens one of this name in several
  // tenants; the server asks for it with the code `tenant_required`.
  async login(
    username: string,
    password: string,
    tenant?: string,
  ): Promise<{ token: string; role: string; tenant: string }> {
    const credentials = tenant ? { username, password, tenant } : { username, password };
    const res = await this.request<{
      token: string;
      role: string;
      tenant?: string;
      expires_in: number;
    }>("/auth/login", { method: "POST", body: JSON.stringify(credentials) });
    return { token: res.token, role: res.role, tenant: res.tenant ?? "default" };
  }

  // Change the signed-in user's own password. POST /api/auth/password.
  // A wrong current password answers 401 like an ended session, but the
  // session is still good, so this exchange never ends it; a session that
  // really ended is caught by the next identity check. A change ends every
  // session of the user, this one included.
  changeOwnPassword(body: {
    current_password: string;
    new_password: string;
  }): Promise<{ status: string; sessions_revoked: boolean }> {
    const init = { method: "POST", body: JSON.stringify(body) };
    return this.send("/api/auth/password", init, this.timeoutMs, async (response) => {
      const text = await response.text();
      const payload = text ? safeJson(text) : undefined;
      if (!response.ok) this.fail(response, payload, false);
      return payload as { status: string; sessions_revoked: boolean };
    });
  }

  // Verify identity independently of data scopes, including governance-only roles.
  // No fallback to HTML, denied catalogs or saved session metadata.
  async sessionContext(): Promise<SessionContext> {
    return parseSessionContext(
      await this.request<unknown>("/auth/session", {
        signal: AbortSignal.timeout(10_000),
      }),
    );
  }

  // Prometheus exposition text from the root `/metrics` (not `/api`, not
  // JSON). Auth headers ride along harmlessly when present.
  metricsText(): Promise<string> {
    return this.send("/metrics", {}, this.timeoutMs, async (response) => {
      if (!response.ok) {
        throw new ApiError(
          response.statusText || `Metrics failed with ${response.status}`,
          response.status,
        );
      }
      return response.text();
    });
  }

  // The two probes settle separately. `/health` decides whether the server
  // answers; `/health/database` only adds the database state, and its 503
  // (the ping failed) is read as "disconnected", not as an offline server.
  // Each probe gives up after `HEALTH_TIMEOUT_MS`, well inside the poll
  // interval, so a stalled server cannot pile up probes.
  async health(): Promise<HealthSnapshot> {
    const started = performance.now();
    const timeout = Math.min(this.timeoutMs, HEALTH_TIMEOUT_MS);
    const probe = (path: string) =>
      this.send(path, {}, timeout, async (response) => {
        const text = await response.text();
        const body = text ? safeJson(text) : undefined;
        return { ok: response.ok, status: response.status, body: isObject(body) ? body : {} };
      });
    // Health/ops routes are at the root, not under `/api`.
    const [service, database] = await Promise.allSettled([
      probe("/health"),
      probe("/health/database"),
    ]);
    const latencyMs = Math.round(performance.now() - started);
    if (service.status === "rejected" || !service.value.ok || service.value.body.status !== "ok") {
      const reason =
        service.status === "rejected"
          ? service.reason instanceof Error
            ? service.reason.message
            : "Server unavailable"
          : `Health check answered ${service.value.status}`;
      return { status: "offline", error: reason, latencyMs };
    }
    const body = service.value.body;
    return {
      status: "online",
      service: String(body.service ?? "cognigraph"),
      version: String(body.version ?? "unknown"),
      edition:
        body.edition === "community" || body.edition === "enterprise" ? body.edition : undefined,
      database:
        database.status === "fulfilled"
          ? String(database.value.body.database ?? database.value.body.status ?? "unknown")
          : "unknown",
      latencyMs,
    };
  }
}

function safeJson(text: string, exact = false): unknown {
  try {
    return exact ? parseExactJson(text) : JSON.parse(text);
  } catch {
    return text;
  }
}

function isObject(value: unknown): value is JsonObject {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}
