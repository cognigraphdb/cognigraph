/**
 * Typed errors. Every failure is a `CogniGraphError` carrying the HTTP status
 * (0 when no response arrived), the server's `error` message and optional
 * `code`, the parsed body, and whether a retry can help.
 */

export interface ErrorDetails {
  status: number;
  code?: string | undefined;
  body?: unknown;
  retryAfterMs?: number | undefined;
  cause?: unknown;
}

export class CogniGraphError extends Error {
  readonly status: number;
  readonly code: string | undefined;
  readonly body: unknown;
  /** Transient: 408, 429, 502, 503 (not `provider_not_configured`), 504, a client timeout or a network failure. */
  readonly retryable: boolean = false;
  /** From the server's `Retry-After` header, when present and valid. */
  readonly retryAfterMs: number | undefined;

  constructor(message: string, details: ErrorDetails) {
    super(message, details.cause === undefined ? undefined : { cause: details.cause });
    this.name = new.target.name;
    this.status = details.status;
    this.code = details.code;
    this.body = details.body;
    this.retryAfterMs = details.retryAfterMs;
  }
}

/** 400: a query or a script that does not parse, an invalid value, or a malformed request. */
export class BadRequestError extends CogniGraphError {}
/** 401: missing, expired or invalid credentials. */
export class AuthenticationError extends CogniGraphError {}
/** 403: the principal may not do this; `code` may be `enterprise_feature_required`. */
export class ForbiddenError extends CogniGraphError {}
/** 404: the document, collection or route does not exist. */
export class NotFoundError extends CogniGraphError {}
/** 409: a key or constraint conflict, or a document that others kept changing. */
export class ConflictError extends CogniGraphError {}
/** 409 with `code: "unique_violation"`: a declared unique constraint refused the write. */
export class UniqueViolationError extends ConflictError {}
/** 422: the request was understood but refused: a Lua script error or limit, or a CGQL budget stop. The `body` of a failed script has its `line`, a `traceback` and the `data` it raised. */
export class UnprocessableError extends CogniGraphError {}
/** 422 with `code: "query_budget_exceeded"`: a CGQL execution budget stopped the query; `body` has `budget`, `limit` and `unit`. The same request stops the same way, so it is not retried. */
export class QueryBudgetError extends UnprocessableError {}
/** 500 or another 5xx: execution or storage failure. Not retried. */
export class ServerError extends CogniGraphError {}
/** 502 from a proxy or router in front of the server, as during a restart. */
export class BadGatewayError extends ServerError {
  override readonly retryable = true;
}
/** 504 from a proxy or router in front of the server: it gave up waiting. */
export class GatewayTimeoutError extends ServerError {
  override readonly retryable = true;
}

/** 408 from the server, or the client's own `timeoutMs` elapsing (status 0). */
export class TimeoutError extends CogniGraphError {
  override readonly retryable = true;
}
/** 429: rate or capacity limit; `retryAfterMs` says when to try again. */
export class RateLimitError extends CogniGraphError {
  override readonly retryable = true;
}
/** 503: the backend is unavailable. */
export class UnavailableError extends CogniGraphError {
  override readonly retryable: boolean = true;
}
/** 503 with `code: "provider_not_configured"`: the server runs without the provider the call needs; retrying cannot help until it is configured. */
export class ProviderNotConfiguredError extends UnavailableError {
  override readonly retryable: boolean = false;
}
/** No HTTP response: DNS, connection refused or reset. Status 0. */
export class NetworkError extends CogniGraphError {
  override readonly retryable = true;
}
/** A successful status with a body that is not the documented JSON. */
export class ProtocolError extends CogniGraphError {}

const BY_STATUS: Record<number, typeof CogniGraphError> = {
  400: BadRequestError,
  401: AuthenticationError,
  403: ForbiddenError,
  404: NotFoundError,
  408: TimeoutError,
  409: ConflictError,
  422: UnprocessableError,
  429: RateLimitError,
  500: ServerError,
  502: BadGatewayError,
  503: UnavailableError,
  504: GatewayTimeoutError,
};

/** Classes for a status together with the body's `code`. */
const BY_CODE: Record<string, typeof CogniGraphError> = {
  "409 unique_violation": UniqueViolationError,
  "422 query_budget_exceeded": QueryBudgetError,
  "503 provider_not_configured": ProviderNotConfiguredError,
};

/** The typed error for an HTTP failure response. */
export function errorForStatus(status: number, body: unknown, text: string, retryAfterMs?: number) {
  const fields = typeof body === "object" && body !== null ? (body as Record<string, unknown>) : {};
  const message = typeof fields.error === "string" ? fields.error : text.trim() || `HTTP ${status}`;
  const code = typeof fields.code === "string" ? fields.code : undefined;
  const kind =
    BY_CODE[`${status} ${code}`] ??
    BY_STATUS[status] ??
    (status >= 500 ? ServerError : CogniGraphError);
  return new kind(message, { status, code, body, retryAfterMs });
}
