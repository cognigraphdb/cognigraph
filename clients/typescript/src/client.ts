import {
  CogniGraphError,
  errorForStatus,
  NetworkError,
  ProtocolError,
  TimeoutError,
} from "./errors.js";
import { backoff, parseRetryAfter, type RetryOptions, retryPolicy, sleep } from "./retry.js";
import {
  arrayOf,
  boolean,
  count,
  indexDescription,
  nonEmptyString,
  objectWith,
  optional,
  present,
  shaped,
  string,
} from "./shape.js";
import type {
  BatchOp,
  BindVars,
  CallOptions,
  CreatedDocument,
  DatabaseHealth,
  DeletedDocument,
  DocumentPage,
  IndexDefinition,
  IndexDescription,
  IterateOptions,
  ListOptions,
  LoginOptions,
  LoginResult,
  StoredDocument,
} from "./types.js";

export interface ClientOptions {
  /** Server origin, optionally with a path prefix, e.g. `http://127.0.0.1:3000`. */
  baseUrl: string;
  /** Bearer token: a login JWT or an API token. */
  token?: string;
  /** Per-attempt timeout in milliseconds (default 30000). */
  timeoutMs?: number;
  /** Opt-in retries for idempotent calls; off when omitted. */
  retry?: RetryOptions;
  /** Extra headers sent with every request. */
  headers?: Record<string, string>;
  /** `fetch` implementation (defaults to the global one). */
  fetch?: typeof globalThis.fetch;
}

interface Send extends CallOptions {
  /** A status that is returned instead of thrown. */
  accept?: number;
}

interface Received {
  status: number;
  body: unknown;
}

type Method = "GET" | "POST" | "PUT" | "PATCH" | "DELETE";

/**
 * One path segment, percent-encoded. A key of `.` or `..`, or an empty one,
 * is refused: the URL rules every HTTP client follows drop or merge such a
 * segment, whatever its encoding, so the request would reach another
 * resource.
 */
function segment(value: string): string {
  if (value === "" || value === "." || value === "..") {
    throw new RangeError(
      `${JSON.stringify(value)} cannot be sent as a path segment: URLs drop or merge it, so the request would reach another resource`,
    );
  }
  return encodeURIComponent(value);
}

/**
 * A CogniGraph HTTP client for Bun and Node (20.3+). Stateless: a token is
 * fixed per instance; `withToken` derives a new one. Reads can be retried
 * (`retry` option); mutations, batches and other writes never are.
 */
export class CogniGraph {
  readonly options: Readonly<ClientOptions>;
  private readonly base: string;
  private readonly policy;
  private readonly timeoutMs: number;
  private readonly doFetch: typeof globalThis.fetch;

  constructor(options: ClientOptions) {
    const url = new URL(options.baseUrl);
    this.base = url.href.replace(/\/+$/, "");
    this.timeoutMs = options.timeoutMs ?? 30_000;
    if (!Number.isFinite(this.timeoutMs) || this.timeoutMs <= 0) {
      throw new RangeError("timeoutMs must be a positive finite number");
    }
    this.policy = retryPolicy(options.retry);
    this.doFetch = options.fetch ?? globalThis.fetch.bind(globalThis);
    this.options = Object.freeze({ ...options });
  }

  /** The same client authenticated with `token`. */
  withToken(token: string): CogniGraph {
    return new CogniGraph({ ...this.options, token });
  }

  /**
   * Exchange credentials for a short-lived JWT. The client itself is
   * unchanged. One attempt, never retried, even when `options` carries
   * `idempotent: true` (a flag for raw `request` calls only).
   */
  async login(username: string, password: string, options?: LoginOptions): Promise<LoginResult> {
    const { tenant, ...call } = options ?? {};
    const credentials =
      tenant === undefined ? { username, password } : { username, password, tenant };
    const reply = await this.send("POST", "/api/auth/login", credentials, noRetry(call));
    const body = shaped<{ token: string; expires_in: number }>("login", reply.status, reply.body, {
      token: nonEmptyString,
      expires_in: count,
    });
    return { token: body.token, expiresIn: body.expires_in };
  }

  /** Read-only CGQL (`POST /api/search/query`); retried under the retry policy. */
  async query<T = unknown>(query: string, bindVars: BindVars = {}, options?: CallOptions) {
    const body = { query, bind_vars: bindVars };
    return results<T>(
      await this.send("POST", "/api/search/query", body, { ...options, idempotent: true }),
    );
  }

  /** CGQL mutations (`POST /api/query`); never retried automatically. */
  async mutate<T = unknown>(query: string, bindVars: BindVars = {}, options?: CallOptions) {
    const body = { query, bind_vars: bindVars };
    return results<T>(await this.send("POST", "/api/query", body, noRetry(options)));
  }

  /**
   * Run a Lua script (`POST /api/lua/execute`) and return what it returned.
   * The script reads `params`, any JSON value, as its global of that name.
   * Never retried automatically: a script may write.
   */
  async lua<T = unknown>(script: string, params: unknown = {}, options?: CallOptions): Promise<T> {
    const reply = await this.send("POST", "/api/lua/execute", { script, params }, noRetry(options));
    return shaped<{ result: T }>("lua", reply.status, reply.body, { result: present }).result;
  }

  /** Atomic multi-operation write: every op applies or none does. */
  async batch<T = unknown>(ops: BatchOp[], options?: CallOptions) {
    return results<T>(await this.send("POST", "/api/batch", { ops }, noRetry(options)));
  }

  readonly documents = {
    /** The document, or `null` when it does not exist. */
    get: async <T extends object = Record<string, unknown>>(
      collection: string,
      key: string,
      options?: CallOptions,
    ): Promise<StoredDocument<T> | null> => {
      const path = `/api/documents/${segment(collection)}/${segment(key)}`;
      const reply = await this.send("GET", path, undefined, {
        ...options,
        idempotent: true,
        accept: 404,
      });
      if (reply.status === 404) return null;
      return shaped<StoredDocument<T>>("documents.get", reply.status, reply.body, STORED);
    },
    /** One page; the server sends 100 documents when `limit` is omitted. */
    list: async <T extends object = Record<string, unknown>>(
      collection: string,
      page: ListOptions = {},
      options?: CallOptions,
    ): Promise<DocumentPage<T>> => {
      const query = new URLSearchParams({ collection });
      if (page.limit !== undefined) query.set("limit", String(page.limit));
      if (page.offset !== undefined) query.set("offset", String(page.offset));
      const reply = await this.send("GET", `/api/documents?${query}`, undefined, {
        ...options,
        idempotent: true,
      });
      const rows = results<StoredDocument<T>>(reply);
      // The whole page is checked before any row is returned, so a walk never
      // yields part of a page it then refuses.
      const bad = rows.findIndex((row) => !isStored(row));
      if (bad !== -1) {
        throw new ProtocolError(
          `documents.list: row ${bad} is not a document with a string \`_id\` and \`_key\``,
          reply,
        );
      }
      const next = (reply.body as { next_offset?: unknown }).next_offset;
      if (next !== null && !Number.isSafeInteger(next)) {
        throw new ProtocolError("list response has no `next_offset`", reply);
      }
      // The server sends a next offset only after a full page, as the
      // requested offset plus its rows. Anything else would make a walk
      // repeat, skip or go back, so it is refused before another request.
      const start = page.offset ?? 0;
      if (next !== null && (rows.length === 0 || next !== start + rows.length)) {
        throw new ProtocolError(
          `list response's \`next_offset\` ${next} does not follow offset ${start} and its ${rows.length} rows`,
          reply,
        );
      }
      return { results: rows, count: rows.length, nextOffset: next as number | null };
    },
    /** Every document from `offset` on, fetched one bounded page at a time. */
    iterate: <T extends object = Record<string, unknown>>(
      collection: string,
      walk: IterateOptions = {},
      options?: CallOptions,
    ): AsyncGenerator<StoredDocument<T>> => {
      const list = this.documents.list;
      return (async function* () {
        const limit = walk.pageSize ?? DEFAULT_PAGE_SIZE;
        if (!Number.isInteger(limit) || limit < 1 || limit > MAX_PAGE_SIZE) {
          throw new RangeError(`pageSize must be an integer from 1 to ${MAX_PAGE_SIZE}`);
        }
        let offset: number | null = walk.offset ?? 0;
        while (offset !== null) {
          const page: DocumentPage<T> = await list<T>(collection, { limit, offset }, options);
          yield* page.results;
          offset = page.nextOffset;
        }
      })();
    },
    /** `doc` must not have a `collection` field; the API reserves that name. */
    create: async (collection: string, doc: Record<string, unknown>, options?: CallOptions) => {
      if ("collection" in doc) {
        throw new TypeError(
          "documents.create: `collection` is reserved by the API; rename the field",
        );
      }
      const reply = await this.send(
        "POST",
        "/api/documents",
        { collection, ...doc },
        noRetry(options),
      );
      return shaped<CreatedDocument>("documents.create", reply.status, reply.body, {
        _id: string,
        _key: string,
        collection: string,
      });
    },
    /** Partial update (merge). */
    update: async <T extends object = Record<string, unknown>>(
      collection: string,
      key: string,
      patch: Record<string, unknown>,
      options?: CallOptions,
    ) => {
      const reply = await this.send("PATCH", docPath(collection, key), patch, noRetry(options));
      return shaped<StoredDocument<T>>("documents.update", reply.status, reply.body, STORED);
    },
    /** Full replacement; fields not in `doc` are removed. */
    replace: async <T extends object = Record<string, unknown>>(
      collection: string,
      key: string,
      doc: Record<string, unknown>,
      options?: CallOptions,
    ) => {
      const reply = await this.send("PUT", docPath(collection, key), doc, noRetry(options));
      return shaped<StoredDocument<T>>("documents.replace", reply.status, reply.body, STORED);
    },
    delete: async (collection: string, key: string, options?: CallOptions) => {
      const reply = await this.send(
        "DELETE",
        docPath(collection, key),
        undefined,
        noRetry(options),
      );
      return shaped<DeletedDocument>("documents.delete", reply.status, reply.body, {
        _id: string,
        deleted: boolean,
        side_views_deleted: optional(count),
      });
    },
  };

  readonly indexes = {
    list: async (collection: string, options?: CallOptions): Promise<IndexDescription[]> => {
      const reply = await this.send("GET", indexPath(collection), undefined, {
        ...options,
        idempotent: true,
      });
      return shaped<{ indexes: IndexDescription[] }>("indexes.list", reply.status, reply.body, {
        indexes: arrayOf(indexDescription),
      }).indexes;
    },
    /** Declare a unique constraint (unless `unique: false`); idempotent on the server. */
    ensure: async (collection: string, definition: IndexDefinition, options?: CallOptions) => {
      const reply = await this.send("POST", indexPath(collection), definition, noRetry(options));
      return shaped<{ collection: string; index: IndexDescription }>(
        "indexes.ensure",
        reply.status,
        reply.body,
        { collection: string, index: indexDescription },
      );
    },
    drop: async (collection: string, name: string, options?: CallOptions) => {
      const path = `${indexPath(collection)}/${segment(name)}`;
      const reply = await this.send("DELETE", path, undefined, noRetry(options));
      return shaped<{ collection: string; index: string; dropped: boolean }>(
        "indexes.drop",
        reply.status,
        reply.body,
        { collection: string, index: string, dropped: boolean },
      );
    },
  };

  /** `GET /health`: liveness, version and edition. */
  async health(options?: CallOptions): Promise<Record<string, unknown>> {
    const reply = await this.send("GET", "/health", undefined, { ...options, idempotent: true });
    return shaped<Record<string, unknown>>("health", reply.status, reply.body);
  }

  /** `GET /health/database`: a 503 is reported as `ok: false`, not thrown,
   * with the parsed JSON body, the text of a body that is not JSON (a proxy
   * page), or null when empty. */
  async databaseHealth(options?: CallOptions): Promise<DatabaseHealth> {
    const reply = await this.send("GET", "/health/database", undefined, {
      ...options,
      idempotent: true,
      accept: 503,
    });
    return { ok: reply.status === 200, status: reply.status, body: reply.body };
  }

  /** Escape hatch for routes without a helper; `idempotent: true` allows retries. */
  async request<T = unknown>(method: Method, path: string, body?: unknown, options?: CallOptions) {
    return (await this.call(method, path, body, { idempotent: false, ...options })) as T;
  }

  private async call(method: Method, path: string, body: unknown, options?: Send) {
    return (await this.send(method, path, body, options)).body;
  }

  private async send(
    method: Method,
    path: string,
    body: unknown,
    options: Send = {},
  ): Promise<Received> {
    const attempts = options.idempotent ? this.policy.attempts : 1;
    for (let attempt = 1; ; attempt++) {
      try {
        return await this.once(method, path, body, options);
      } catch (error) {
        const retry = error instanceof CogniGraphError && error.retryable && attempt < attempts;
        if (!retry) throw error;
        await sleep(backoff(this.policy, attempt, error.retryAfterMs), options.signal);
      }
    }
  }

  private async once(
    method: Method,
    path: string,
    body: unknown,
    options: Send,
  ): Promise<Received> {
    const timeoutMs = options.timeoutMs ?? this.timeoutMs;
    const timeout = AbortSignal.timeout(timeoutMs);
    const signal = options.signal ? AbortSignal.any([options.signal, timeout]) : timeout;
    const headers: Record<string, string> = { accept: "application/json", ...this.options.headers };
    if (body !== undefined) headers["content-type"] = "application/json";
    if (this.options.token) headers.authorization = `Bearer ${this.options.token}`;
    // The timeout and the caller's signal cover the body as well as the
    // headers, so a failure while reading it is mapped the same way.
    const failed = (cause: unknown, phase: string): unknown => {
      if (options.signal?.aborted) return options.signal.reason;
      if (timeout.aborted) {
        return new TimeoutError(`no ${phase} within ${timeoutMs} ms`, { status: 0, cause });
      }
      return new NetworkError(cause instanceof Error ? cause.message : String(cause), {
        status: 0,
        cause,
      });
    };
    let response: Response;
    try {
      response = await this.doFetch(`${this.base}/${path.replace(/^\/+/, "")}`, {
        method,
        headers,
        signal,
        ...(body === undefined ? {} : { body: JSON.stringify(body) }),
      });
    } catch (cause) {
      throw failed(cause, "response");
    }
    let text: string;
    try {
      text = await response.text();
    } catch (cause) {
      throw failed(cause, "complete response body");
    }
    let parsed: unknown;
    let valid = true;
    try {
      parsed = text === "" ? null : JSON.parse(text);
    } catch {
      valid = false;
    }
    if (response.status === options.accept && !response.ok) {
      // An accepted failure status is the answer, whatever its body: a proxy
      // in front of the server may send its own page or nothing.
      return { status: response.status, body: valid ? parsed : text };
    }
    if (response.ok) {
      if (!valid) {
        throw new ProtocolError(`expected JSON from ${method} ${path}`, {
          status: response.status,
          body: text,
        });
      }
      return { status: response.status, body: parsed };
    }
    const retryAfter = parseRetryAfter(response.headers.get("retry-after"));
    throw errorForStatus(
      response.status,
      valid ? parsed : undefined,
      valid ? "" : text,
      retryAfter,
    );
  }
}

/** The server's default and largest `GET /api/documents` page. */
const DEFAULT_PAGE_SIZE = 100;
const MAX_PAGE_SIZE = 1000;

/** The identity fields of a stored document; its other fields are the caller's. */
const STORED = { _id: string, _key: string };
const isStored = objectWith(STORED);

function noRetry(options?: CallOptions): Send {
  return { ...options, idempotent: false };
}

/** The rows of a reply; a refused one keeps the status and body it came with. */
function results<T>(reply: Received): T[] {
  const rows = (reply.body as { results?: unknown } | null)?.results;
  if (!Array.isArray(rows)) {
    throw new ProtocolError("response has no `results` array", reply);
  }
  return rows as T[];
}

function docPath(collection: string, key: string) {
  return `/api/documents/${segment(collection)}/${segment(key)}`;
}

function indexPath(collection: string) {
  return `/api/collections/${segment(collection)}/indexes`;
}
