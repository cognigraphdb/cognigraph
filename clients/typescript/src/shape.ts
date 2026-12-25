/**
 * Success-body checks for the typed helpers. The transport only checks that
 * a success body is JSON; a helper that promises fields checks them here
 * before returning, so a body without them is a `ProtocolError`, not a
 * result with `undefined` in it. Fields the helper does not name, such as a
 * document's own content, are left as they are.
 */
import { ProtocolError } from "./errors.js";

type Fields = Record<string, unknown>;
/** A field check: the field's value is acceptable. */
type Check = (value: unknown) => boolean;

export const string: Check = (value) => typeof value === "string";
export const nonEmptyString: Check = (value) => typeof value === "string" && value !== "";
export const boolean: Check = (value) => typeof value === "boolean";
export const count: Check = (value) => Number.isSafeInteger(value) && (value as number) >= 0;
/** Any JSON value, null included. */
export const present: Check = (value) => value !== undefined;
export const optional =
  (check: Check): Check =>
  (value) =>
    value === undefined || check(value);
export const nullable =
  (check: Check): Check =>
  (value) =>
    value === null || check(value);
export const arrayOf =
  (check: Check): Check =>
  (value) =>
    Array.isArray(value) && value.every(check);

function isObject(value: unknown): value is Fields {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** An object whose named fields pass their checks. */
export const objectWith =
  (fields: Record<string, Check>): Check =>
  (value) =>
    isObject(value) && Object.entries(fields).every(([name, check]) => check(value[name]));

/** An index as the server describes it. */
export const indexDescription = objectWith({
  index_type: string,
  fields: arrayOf(string),
  unique: boolean,
  sparse: boolean,
  name: nullable(string),
  used_for_reads: optional(boolean),
});

/**
 * `body` as `T` when it is a JSON object whose named fields pass their
 * checks; otherwise a non-retryable `ProtocolError` naming the helper and
 * the first field that failed, with the response status and body.
 */
export function shaped<T>(
  helper: string,
  status: number,
  body: unknown,
  fields: Record<string, Check> = {},
): T {
  if (!isObject(body)) {
    throw new ProtocolError(`${helper}: expected a JSON object, got ${describe(body)}`, {
      status,
      body,
    });
  }
  for (const [name, check] of Object.entries(fields)) {
    if (!check(body[name])) {
      const problem = body[name] === undefined ? "has no" : "has an invalid";
      throw new ProtocolError(`${helper}: response ${problem} \`${name}\``, { status, body });
    }
  }
  return body as T;
}

function describe(value: unknown): string {
  if (value === null) return "null (or an empty body)";
  return Array.isArray(value) ? "an array" : typeof value;
}
