import { parseSessionContext, type SessionContext } from "../lib/access.ts";
import { parseExactJson } from "../lib/exact-json.ts";
import type { ApiConfig, HealthSnapshot, JsonObject } from "../types.ts";

export class ApiError extends Error {
  constructor(
    message: string,
    readonly status: number,
  ) {
    super(message);
  }
}

export class CogniGraphApi {
  /// Called when a request made WITH a bearer token gets a 401 — the session
  /// expired or was revoked. Lets the app shell drop back to the login
  /// screen instead of leaving the user clicking into errors.
  onUnauthorized?: () => void;

  constructor(private readonly config: ApiConfig) {}

  // Application endpoints live under `/api` (the UI owns `/`). Feature code
  // calls `get("/documents")` etc.; the `/api` prefix is applied here, once.
  // Operational routes (`/health`) stay at the root — see `fetchAt`.
  async request<T>(path: string, init: RequestInit = {}): Promise<T> {
    return this.fetchAt<T>(`/api${path}`, init);
  }

  private async fetchAt<T>(path: string, init: RequestInit = {}, exact = false): Promise<T> {
    const response = await this.send(path, init);
    const text = await response.text();
    const payload = text ? safeJson(text, exact) : undefined;
    if (!response.ok) this.fail(response, payload);
    return payload as T;
  }

  // The response body exactly as served, never parsed. A JSON parse turns
  // integers past 2^53 into nearby doubles and `1.0` into `1`, so anything
  // saved for a later restore (the snapshot export) must not go through it.
  async download(path: string): Promise<Blob> {
    const response = await this.send(`/api${path}`);
    if (!response.ok) {
      const text = await response.text();
      this.fail(response, text ? safeJson(text) : undefined);
    }
    return response.blob();
  }

  private send(path: string, init: RequestInit = {}): Promise<Response> {
    const headers = new Headers(init.headers);
    if (init.body) headers.set("Content-Type", "application/json");
    if (this.config.token) headers.set("Authorization", `Bearer ${this.config.token}`);
    return fetch(`${this.config.baseUrl.replace(/\/$/, "")}${path}`, { ...init, headers });
  }

  private fail(response: Response, payload: unknown): never {
    if (response.status === 401 && this.config.token) this.onUnauthorized?.();
    const detail = isObject(payload)
      ? String(payload.error ?? payload.message ?? response.statusText)
      : response.statusText;
    throw new ApiError(detail || `Request failed with ${response.status}`, response.status);
  }

  get<T>(path: string) {
    return this.request<T>(path);
  }

  post<T>(path: string, body?: unknown) {
    return this.request<T>(path, { method: "POST", body: body ? JSON.stringify(body) : undefined });
  }

  patch<T>(path: string, body: unknown) {
    return this.request<T>(path, { method: "PATCH", body: JSON.stringify(body) });
  }

  // Document data read with exact numbers (see `lib/exact-json.ts`): an
  // integer past 2^53 or a float such as `1.0` keeps the server's text, and
  // sending it back writes that text. Only for document content shown or
  // edited as JSON; other reads keep plain numbers for arithmetic.
  getExact<T>(path: string) {
    return this.fetchAt<T>(`/api${path}`, {}, true);
  }

  postExact<T>(path: string, body: unknown) {
    return this.fetchAt<T>(`/api${path}`, { method: "POST", body: JSON.stringify(body) }, true);
  }

  patchExact<T>(path: string, body: unknown) {
    return this.fetchAt<T>(`/api${path}`, { method: "PATCH", body: JSON.stringify(body) }, true);
  }

  delete<T>(path: string) {
    return this.request<T>(path, { method: "DELETE" });
  }

  // Exchange credentials for a session token. POST /api/auth/login.
  async login(
    username: string,
    password: string,
  ): Promise<{ token: string; role: string; tenant: string }> {
    const res = await this.request<{
      token: string;
      role: string;
      tenant?: string;
      expires_in: number;
    }>("/auth/login", { method: "POST", body: JSON.stringify({ username, password }) });
    return { token: res.token, role: res.role, tenant: res.tenant ?? "default" };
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
  async metricsText(): Promise<string> {
    const headers = new Headers();
    if (this.config.token) headers.set("Authorization", `Bearer ${this.config.token}`);
    const response = await fetch(`${this.config.baseUrl.replace(/\/$/, "")}/metrics`, { headers });
    if (!response.ok) {
      throw new ApiError(
        response.statusText || `Metrics failed with ${response.status}`,
        response.status,
      );
    }
    return response.text();
  }

  async health(): Promise<HealthSnapshot> {
    const started = performance.now();
    try {
      // Health/ops routes are at the root, not under `/api`.
      const [service, database] = await Promise.all([
        this.fetchAt<JsonObject>("/health"),
        this.fetchAt<JsonObject>("/health/database"),
      ]);
      return {
        status: service.status === "ok" ? "online" : "offline",
        service: String(service.service ?? "cognigraph"),
        version: String(service.version ?? "unknown"),
        edition:
          service.edition === "community" || service.edition === "enterprise"
            ? service.edition
            : undefined,
        database: String(database.database ?? database.status ?? "unknown"),
        latencyMs: Math.round(performance.now() - started),
      };
    } catch (error) {
      return {
        status: "offline",
        error: error instanceof Error ? error.message : "Server unavailable",
        latencyMs: Math.round(performance.now() - started),
      };
    }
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
