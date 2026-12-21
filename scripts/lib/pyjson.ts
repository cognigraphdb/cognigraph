// JSON as Python's json module reads and writes it, for the ArangoDB dump
// tools whose files and keys must match what the earlier Python tools wrote:
// integers exact past 2^53, a float that stays a float even when integral
// (1.0 is not 1), Python's text form, and Python's truthiness.

/** A JSON number written with a fraction or exponent; Python reads it as a float. */
export class PyFloat {
  constructor(readonly value: number) {}
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any -- parsed JSON is untyped.
export type Json = any;

/** Integers as numbers (BigInt past 2^53), float syntax as PyFloat. */
export function parseTyped(text: string): Json {
  return parseWithTypedNumbers(text, "integer");
}

/** Decode the bare -0 token as Python's integer or Native's signed float. */
export function parseWithTypedNumbers(text: string, negativeZero: "integer" | "float"): Json {
  return JSON.parse(text, (_key, value, context?: { source?: string }) => {
    if (typeof value !== "number") return value;
    const source = context?.source ?? String(value);
    if (negativeZero === "float" && source === "-0") return new PyFloat(-0);
    // Python reads "-0" as the integer 0, which has no sign.
    if (/^-?\d+$/.test(source)) return Number.isSafeInteger(value) ? value + 0 : BigInt(source);
    return new PyFloat(value);
  });
}

/** Typed values to plain ones: PyFloat becomes a number, BigInt stays exact. */
export function plain(value: Json): Json {
  if (value instanceof PyFloat) return value.value;
  if (Array.isArray(value)) return value.map(plain);
  if (value !== null && typeof value === "object") {
    return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, plain(v)]));
  }
  return value;
}

/** CPython's repr() of a float, which json.dumps writes. */
export function floatRepr(value: number): string {
  if (Number.isNaN(value)) return "NaN";
  if (!Number.isFinite(value)) return value > 0 ? "Infinity" : "-Infinity";
  if (value === 0) return Object.is(value, -0) ? "-0.0" : "0.0";
  const sign = value < 0 ? "-" : "";
  // toExponential() without digits gives the shortest round-trip digits, as repr does.
  const [mantissa, power] = Math.abs(value).toExponential().split("e") as [string, string];
  const digits = mantissa.replace(".", "");
  const exponent = Number(power);
  if (exponent >= -4 && exponent < 16) {
    if (exponent >= digits.length - 1) {
      return `${sign}${digits}${"0".repeat(exponent - digits.length + 1)}.0`;
    }
    if (exponent >= 0)
      return `${sign}${digits.slice(0, exponent + 1)}.${digits.slice(exponent + 1)}`;
    return `${sign}0.${"0".repeat(-exponent - 1)}${digits}`;
  }
  const lead = digits.length > 1 ? `${digits[0]}.${digits.slice(1)}` : digits;
  const scale = `${exponent < 0 ? "-" : "+"}${String(Math.abs(exponent)).padStart(2, "0")}`;
  return `${sign}${lead}e${scale}`;
}

/** Orders strings by code point, as Python compares str. */
export function byCodePoint(a: string, b: string): number {
  const left = Array.from(a);
  const right = Array.from(b);
  for (let i = 0; i < Math.min(left.length, right.length); i++) {
    const x = (left[i] as string).codePointAt(0) as number;
    const y = (right[i] as string).codePointAt(0) as number;
    if (x !== y) return x - y;
  }
  return left.length - right.length;
}

type Options = { indent?: number; sortKeys?: boolean; compact?: boolean; ensureAscii?: boolean };

/** json.dumps(value, ensure_ascii=False) with indent, sort_keys and compact separators;
 * `ensureAscii` gives the default ensure_ascii=True instead. */
export function dumps(value: Json, options: Options = {}): string {
  const item = options.compact ? "," : options.indent === undefined ? ", " : ",";
  const key = options.compact ? ":" : ": ";
  // ensure_ascii escapes every UTF-16 unit outside space..~ as lowercase \uXXXX.
  const text = (value: string) =>
    options.ensureAscii
      ? JSON.stringify(value).replace(
          /[\u007f-\uffff]/g,
          (c) => `\\u${c.charCodeAt(0).toString(16).padStart(4, "0")}`,
        )
      : JSON.stringify(value);
  const write = (current: Json, depth: number): string => {
    if (current === null) return "null";
    if (current === true) return "true";
    if (current === false) return "false";
    if (typeof current === "bigint") return current.toString();
    if (current instanceof PyFloat) return floatRepr(current.value);
    if (typeof current === "number") {
      return Number.isSafeInteger(current) ? String(current) : floatRepr(current);
    }
    if (typeof current === "string") return text(current);
    const open = (entries: string[], left: string, right: string) => {
      if (entries.length === 0) return `${left}${right}`;
      if (options.indent === undefined) return `${left}${entries.join(item)}${right}`;
      const inner = `\n${" ".repeat(options.indent * (depth + 1))}`;
      const outer = `\n${" ".repeat(options.indent * depth)}`;
      return `${left}${inner}${entries.join(`${item}${inner}`)}${outer}${right}`;
    };
    if (Array.isArray(current))
      return open(
        current.map((v) => write(v, depth + 1)),
        "[",
        "]",
      );
    if (typeof current === "object") {
      // A Map stands for a dict whose keys must keep insertion order even when numeric.
      const map: Map<string, Json> =
        current instanceof Map ? current : new Map(Object.entries(current));
      const keys = [...map.keys()];
      if (options.sortKeys) keys.sort(byCodePoint);
      return open(
        keys.map((k) => `${text(k)}${key}${write(map.get(k), depth + 1)}`),
        "{",
        "}",
      );
    }
    throw new TypeError(`Object of type ${typeof current} is not JSON serializable`);
  };
  return write(value, 0);
}

// str.splitlines() boundaries: \n \r \r\n \v \f \x1c \x1d \x1e \x85 \u2028 \u2029.
// eslint-disable-next-line no-control-regex -- these controls are the boundaries.
const LINE_BREAK = /\r\n|[\n\r\v\f\x1c\x1d\x1e\x85\u2028\u2029]/;

/** str.splitlines(keepends): no empty last item for a trailing break. */
export function splitlines(text: string, keepends = false): string[] {
  if (text === "") return [];
  const parts = text.split(keepends ? new RegExp(`(${LINE_BREAK.source})`) : LINE_BREAK);
  if (parts.at(-1) === "") parts.pop();
  if (!keepends) return parts;
  const lines: string[] = [];
  for (let i = 0; i < parts.length; i += 2) lines.push(parts[i] + (parts[i + 1] ?? ""));
  return lines;
}

/** Python's bool() of a JSON value. */
export function truthy(value: Json): boolean {
  if (value === null || value === undefined) return false;
  if (value instanceof PyFloat) return value.value !== 0;
  if (Array.isArray(value)) return value.length > 0;
  if (typeof value === "object") return Object.keys(value).length > 0;
  return Boolean(value);
}

/** Python's round(value, digits): the exact binary value rounded, ties to even. */
export function pyRound(value: number, digits: number): number {
  if (!Number.isFinite(value) || value === 0 || Math.abs(value) >= 1e21) return value;
  // toFixed(100) writes the exact binary value for every magnitude a rounding can reach.
  const [whole, fraction] = Math.abs(value).toFixed(100).split(".") as [string, string];
  const kept = fraction.slice(0, digits);
  const rest = fraction.slice(digits);
  const last = Number(kept.at(-1) ?? whole.at(-1));
  const up =
    rest[0] === "5" ? /[1-9]/.test(rest.slice(1)) || last % 2 === 1 : (rest[0] ?? "0") > "5";
  const scaled = (BigInt(whole + kept) + (up ? 1n : 0n)).toString().padStart(digits + 1, "0");
  const text = digits ? `${scaled.slice(0, -digits)}.${scaled.slice(-digits)}` : scaled;
  return Number(`${value < 0 ? "-" : ""}${text}`);
}

/**
 * Python's sum() of floats (3.12+): Neumaier-compensated after the first
 * item, the compensation added at the end only when it is finite. Empty is
 * the integer 0.
 */
export function pySum(values: number[]): number {
  if (!values.length) return 0;
  let total = 0 + (values[0] as number);
  let compensation = 0;
  for (const x of values.slice(1)) {
    const t = total + x;
    compensation += Math.abs(total) >= Math.abs(x) ? total - t + x : x - t + total;
    total = t;
  }
  return compensation && Number.isFinite(compensation) ? total + compensation : total;
}

/** Python's == between JSON values: numbers and booleans by value, dicts by keys. */
export function pyEqual(a: Json, b: Json): boolean {
  const number = (value: Json) =>
    typeof value === "boolean"
      ? Number(value)
      : value instanceof PyFloat
        ? value.value
        : typeof value === "bigint"
          ? Number(value)
          : value;
  const x = number(a);
  const y = number(b);
  if (typeof x === "number" && typeof y === "number") return x === y;
  if (typeof x === "bigint" || typeof y === "bigint") return x === y;
  if (Array.isArray(x) || Array.isArray(y)) {
    return (
      Array.isArray(x) &&
      Array.isArray(y) &&
      x.length === y.length &&
      x.every((item, i) => pyEqual(item, y[i]))
    );
  }
  if (x !== null && y !== null && typeof x === "object" && typeof y === "object") {
    const keys = Object.keys(x);
    return (
      keys.length === Object.keys(y).length &&
      keys.every((key) => Object.hasOwn(y, key) && pyEqual(x[key], y[key]))
    );
  }
  return x === y;
}

/** Python's type name of a JSON value, for error texts. */
function typeName(value: Json): string {
  if (value === null || value === undefined) return "NoneType";
  if (value instanceof PyFloat) return "float";
  if (Array.isArray(value)) return "list";
  return (
    ({ boolean: "bool", number: "int", bigint: "int", string: "str" } as Record<string, string>)[
      typeof value
    ] ?? "dict"
  );
}

const isDict = (value: Json): boolean =>
  value !== null &&
  typeof value === "object" &&
  !Array.isArray(value) &&
  !(value instanceof PyFloat);

/** Python's KeyError: its text is the key's repr. */
export class KeyError extends Error {}

/** value[key] on a JSON value, with Python's errors. */
export function item(value: Json, key: string): Json {
  if (isDict(value)) {
    if (Object.hasOwn(value, key)) return value[key];
    throw new KeyError(`'${key.replaceAll("\\", "\\\\").replaceAll("'", "\\'")}'`);
  }
  if (Array.isArray(value)) throw new TypeError("list indices must be integers or slices, not str");
  if (typeof value === "string") throw new TypeError("string indices must be integers, not 'str'");
  throw new TypeError(`'${typeName(value)}' object is not subscriptable`);
}

/** value.get(key, fallback) on a JSON value; only a dict has get(). */
export function get(value: Json, key: string, fallback: Json = null): Json {
  if (!isDict(value)) throw new TypeError(`'${typeName(value)}' object has no attribute 'get'`);
  return Object.hasOwn(value, key) ? value[key] : fallback;
}
