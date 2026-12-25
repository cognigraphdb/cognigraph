// JSON numbers as the server wrote them. `JSON.parse` turns an integer past
// 2^53 into a nearby double and prints `1.0` as `1`; document data shown or
// edited in the console keeps such a number as a raw JSON value instead
// (`JSON.rawJSON`), which `JSON.stringify` writes back with its original
// text. Numbers JavaScript holds exactly stay plain numbers.
//
// Browsers without `JSON.rawJSON` or the reviver's source text fall back to
// a plain parse, as before.

interface RawJson {
  readonly rawJSON: string;
}

interface ExactJsonApi {
  rawJSON?: (text: string) => RawJson;
  isRawJSON?: (value: unknown) => value is RawJson;
}

const exactJson = JSON as unknown as ExactJsonApi;

/** Parse JSON, keeping every number whose text a JavaScript number would
 * change as a raw JSON value. */
export function parseExactJson(text: string): unknown {
  const raw = exactJson.rawJSON;
  if (!raw) return JSON.parse(text);
  return JSON.parse(text, function (this: unknown, _key, value, context?: { source?: string }) {
    const source = context?.source;
    if (typeof value === "number" && source !== undefined && String(value) !== source) {
      return raw(source);
    }
    return value;
  } as (this: unknown, key: string, value: unknown) => unknown);
}

/** Whether this runtime keeps a number's JSON text through parse and
 * stringify (`JSON.rawJSON` and the reviver's source text). */
export function exactNumbersSupported(): boolean {
  if (!exactJson.rawJSON) return false;
  let source: string | undefined;
  JSON.parse("1", function (this: unknown, _key, value, context?: { source?: string }) {
    source = context?.source;
    return value;
  } as (this: unknown, key: string, value: unknown) => unknown);
  return source === "1";
}

/** The first number in JSON `text` whose spelling a JavaScript number would
 * change (an integer past 2^53, `1.0`, `1e3`), or undefined. */
export function firstInexactNumber(text: string): string | undefined {
  for (const match of text.matchAll(/"(?:[^"\\]|\\.)*"|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/g)) {
    const token = match[0];
    if (!token.startsWith('"') && String(Number(token)) !== token) return token;
  }
  return undefined;
}

/** JSON the user typed, or why it cannot be sent: `all` names the input and
 * `one` a value in it. Where the runtime cannot keep a number's text, a
 * number it would change is refused. */
export function parseJsonInput(
  source: string,
  all: string,
  one: string,
  exactNumbers = exactNumbersSupported(),
): { value: unknown } | { error: string } {
  let value: unknown;
  try {
    value = exactNumbers ? parseExactJson(source) : JSON.parse(source);
  } catch {
    return { error: `${all} must be valid JSON` };
  }
  const inexact = exactNumbers ? undefined : firstInexactNumber(source);
  if (inexact !== undefined) {
    return { error: `${one} ${inexact} cannot be sent exactly in this browser` };
  }
  return { value };
}

/** A number kept with its original JSON text. */
export function isExactNumber(value: unknown): value is RawJson {
  return exactJson.isRawJSON?.(value) ?? false;
}

/** Display text: an exact number's original text, anything else through `String`. */
export function exactText(value: unknown): string {
  return isExactNumber(value) ? value.rawJSON : String(value);
}

/** A deep copy that keeps exact numbers (`structuredClone` turns them into
 * plain `{rawJSON}` objects). */
export function cloneExact<T>(value: T): T {
  if (isExactNumber(value) || value === null || typeof value !== "object") return value;
  if (Array.isArray(value)) return value.map(cloneExact) as T;
  return Object.fromEntries(
    Object.entries(value).map(([key, item]) => [key, cloneExact(item)]),
  ) as T;
}
