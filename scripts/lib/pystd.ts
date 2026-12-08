// Python standard-library behaviour the repository gates were written against
// (CPython 3.13): reading text, whitespace, repr, ISO dates, URL splitting and
// unquoting, and pathlib's resolution, containment, suffix, ordering and glob.
// The ports keep these so their reports stay byte-for-byte the same.
import { lstatSync, readdirSync, readFileSync, readlinkSync } from "node:fs";
import { isIP } from "node:net";
import { constants } from "node:os";
import { getSystemErrorMessage } from "node:util";
import { byCodePoint } from "./pyjson";

/** An error the Python code raised, known by its Python type name. */
export class PyError extends Error {
  constructor(readonly type: string) {
    super(type);
  }
}

// str.isspace(): what Python's \s and str.strip() treat as whitespace.
export const SPACE =
  "\\t\\n\\v\\f\\r\\x1c-\\x1f \\x85\\xa0\\u1680\\u2000-\\u200a\\u2028\\u2029\\u202f\\u205f\\u3000";
const EDGE_SPACE = new RegExp(`^[${SPACE}]+|[${SPACE}]+$`, "g");

const SPACES = new RegExp(`[${SPACE}]+`);

/** str.split() with no argument: runs of whitespace separate, empty parts are dropped. */
export function split(text: string): string[] {
  return text.split(SPACES).filter(Boolean);
}

const DIGIT = /^\p{Nd}$/u;

/**
 * int() of a string of decimal digits from any script. Unicode lays each
 * script's digits out as runs of ten from zero, so a digit's value is its
 * distance from the start of its run, modulo ten. Past 2^53 a number cannot
 * hold the value exactly, so it is refused.
 */
export function pyInt(digits: string): number {
  let value = 0;
  for (const char of digits) {
    let point = char.codePointAt(0) as number;
    let offset = 0;
    while (DIGIT.test(String.fromCodePoint(point - 1))) {
      point--;
      offset++;
    }
    value = value * 10 + (offset % 10);
  }
  if (!Number.isSafeInteger(value)) throw new PyError("OverflowError");
  return value;
}

/** str.strip() with no argument. */
export function strip(text: string): string {
  return text.replace(EDGE_SPACE, "");
}

const strict = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
const lenient = new TextDecoder("utf-8", { ignoreBOM: true });

/** Path.read_text(): strict UTF-8 (a byte-order mark is kept) and universal newlines. */
export function readText(path: string): string {
  const bytes = readFileSync(path);
  let text: string;
  try {
    text = strict.decode(bytes);
  } catch (error) {
    if (error instanceof TypeError) throw new PyError("UnicodeDecodeError");
    throw error;
  }
  return text.replace(/\r\n?/g, "\n");
}

const UNPRINTABLE = /[\p{Cc}\p{Cf}\p{Cs}\p{Co}\p{Cn}\p{Zl}\p{Zp}\p{Zs}]/u;

/** repr() of a str. */
export function repr(text: string): string {
  const quote = text.includes("'") && !text.includes('"') ? '"' : "'";
  let out = quote;
  for (const char of text) {
    const code = char.codePointAt(0) as number;
    if (char === quote || char === "\\") out += `\\${char}`;
    else if (char === "\t") out += "\\t";
    else if (char === "\n") out += "\\n";
    else if (char === "\r") out += "\\r";
    else if (code < 0x20 || code === 0x7f) out += `\\x${code.toString(16).padStart(2, "0")}`;
    else if (code < 0x7f || char === " " || !UNPRINTABLE.test(char)) out += char;
    else if (code <= 0xff) out += `\\x${code.toString(16).padStart(2, "0")}`;
    else if (code <= 0xffff) out += `\\u${code.toString(16).padStart(4, "0")}`;
    else out += `\\U${code.toString(16).padStart(8, "0")}`;
  }
  return out + quote;
}

const daysIn = (year: number, month: number) =>
  [
    31,
    year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0) ? 29 : 28,
    31,
    30,
    31,
    30,
    31,
    31,
    30,
    31,
    30,
    31,
  ][month - 1] as number;

/** Days since 0001-01-01 (day 1), as CPython's ymd_to_ord. */
function ordinal(year: number, month: number, day: number): number {
  const y = year - 1;
  let days = y * 365 + Math.floor(y / 4) - Math.floor(y / 100) + Math.floor(y / 400);
  for (let m = 1; m < month; m++) days += daysIn(year, m);
  return days + day;
}

/** Whether date.fromisoformat() accepts the text (CPython's C parser). */
export function isoDate(text: string): boolean {
  if (/[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/.test(text))
    return false;
  const bytes = new TextEncoder().encode(text);
  if (![7, 8, 10].includes(bytes.length)) return false;
  let p = 0;
  const at = () => bytes[p] ?? 0;
  const digits = (count: number): number | undefined => {
    let value = 0;
    for (let i = 0; i < count; i++) {
      const digit = at() - 0x30;
      if (digit < 0 || digit > 9) return undefined;
      value = value * 10 + digit;
      p++;
    }
    return value;
  };
  const year = digits(4);
  if (year === undefined) return false;
  const separated = at() === 0x2d;
  if (separated) p++;
  if (at() === 0x57) {
    p++;
    const week = digits(2);
    if (week === undefined) return false;
    let day = 1;
    if (p < bytes.length) {
      if (separated && bytes[p++] !== 0x2d) return false;
      const parsed = digits(1);
      if (parsed === undefined) return false;
      day = parsed;
    }
    if (year < 1 || year > 9999) return false;
    if (week <= 0 || week >= 53) {
      const firstWeekday = (ordinal(year, 1, 1) + 6) % 7;
      const leap = daysIn(year, 2) === 29;
      if (!(week === 53 && (firstWeekday === 3 || (firstWeekday === 2 && leap)))) return false;
    }
    if (day <= 0 || day >= 8) return false;
    const firstDay = ordinal(year, 1, 1);
    const firstWeekday = (firstDay + 6) % 7;
    let mondayOfWeekOne = firstDay - firstWeekday;
    if (firstWeekday > 3) mondayOfWeekOne += 7;
    const target = mondayOfWeekOne + (week - 1) * 7 + day - 1;
    return target >= 1 && target <= ordinal(9999, 12, 31);
  }
  const month = digits(2);
  if (month === undefined) return false;
  if (separated && bytes[p++] !== 0x2d) return false;
  const day = digits(2);
  if (day === undefined) return false;
  return year >= 1 && month >= 1 && month <= 12 && day >= 1 && day <= daysIn(year, month);
}

export type SplitResult = {
  scheme: string;
  netloc: string;
  path: string;
  query: string;
  fragment: string;
};

function checkBracketedNetloc(netloc: string): void {
  const hostAndPort = netloc.slice(netloc.lastIndexOf("@") + 1);
  const open = hostAndPort.indexOf("[");
  let host: string;
  if (open >= 0) {
    if (open > 0) throw new PyError("ValueError");
    const bracketed = hostAndPort.slice(open + 1);
    const close = bracketed.indexOf("]");
    host = close >= 0 ? bracketed.slice(0, close) : bracketed;
    const port = close >= 0 ? bracketed.slice(close + 1) : "";
    if (port && !port.startsWith(":")) throw new PyError("ValueError");
  } else {
    const colon = hostAndPort.indexOf(":");
    host = colon >= 0 ? hostAndPort.slice(0, colon) : hostAndPort;
  }
  if (host.startsWith("v") || host.startsWith("V")) {
    if (!/^[vV][a-fA-F0-9]+\.[^\n]+$/.test(host)) throw new PyError("ValueError");
  } else if (isIP(host) !== 6) {
    throw new PyError("ValueError");
  }
}

function checkNetloc(netloc: string): void {
  // biome-ignore lint/suspicious/noControlCharactersInRegex: ASCII is the whole range.
  if (!netloc || /^[\x00-\x7f]*$/.test(netloc)) return;
  const bare = netloc.replace(/[@:#?]/g, "");
  const normal = bare.normalize("NFKC");
  if (bare === normal) return;
  if (/[/?#@:]/.test(normal)) throw new PyError("ValueError");
}

/** urllib.parse.urlsplit() with the default scheme and fragments allowed. */
export function urlsplit(input: string): SplitResult {
  // biome-ignore lint/suspicious/noControlCharactersInRegex: WHATWG C0 controls and space.
  let url = input.replace(/^[\x00-\x20]+/, "").replace(/[\t\r\n]/g, "");
  let scheme = "";
  let netloc = "";
  let query = "";
  let fragment = "";
  const colon = url.indexOf(":");
  if (colon > 0 && /^[A-Za-z]/.test(url) && /^[A-Za-z0-9+\-.]+$/.test(url.slice(0, colon))) {
    scheme = url.slice(0, colon).toLowerCase();
    url = url.slice(colon + 1);
  }
  if (url.startsWith("//")) {
    let end = url.length;
    for (const delimiter of "/?#") {
      const found = url.indexOf(delimiter, 2);
      if (found >= 0) end = Math.min(end, found);
    }
    netloc = url.slice(2, end);
    url = url.slice(end);
    const open = netloc.includes("[");
    const close = netloc.includes("]");
    if (open !== close) throw new PyError("ValueError");
    if (open && close) checkBracketedNetloc(netloc);
  }
  const hash = url.indexOf("#");
  if (hash >= 0) {
    fragment = url.slice(hash + 1);
    url = url.slice(0, hash);
  }
  const question = url.indexOf("?");
  if (question >= 0) {
    query = url.slice(question + 1);
    url = url.slice(0, question);
  }
  checkNetloc(netloc);
  return { scheme, netloc, path: url, query, fragment };
}

/** urllib.parse.unquote(): %XX runs decoded as UTF-8, invalid bytes replaced. */
export function unquote(text: string): string {
  if (!text.includes("%")) return text;
  return text.replace(/(?:%[0-9a-fA-F]{2})+/g, (run) => {
    const bytes = new Uint8Array(run.length / 3);
    for (let i = 0; i < bytes.length; i++)
      bytes[i] = Number.parseInt(run.slice(i * 3 + 1, i * 3 + 3), 16);
    return lenient.decode(bytes);
  });
}

/** os.path.realpath(path) (not strict): links resolved, missing parts kept. */
export function realpath(path: string): string {
  const rest: (string | null)[] = path.split("/").reverse();
  let count = rest.length;
  let resolved = path.startsWith("/") ? "/" : process.cwd();
  const seen = new Map<string, string | null>();
  while (count) {
    const name = rest.pop() as string | null;
    if (name === null) {
      seen.set(rest.pop() as string, resolved);
      continue;
    }
    count--;
    if (!name || name === ".") continue;
    if (name === "..") {
      resolved = resolved.slice(0, resolved.lastIndexOf("/")) || "/";
      continue;
    }
    const next = resolved === "/" ? `/${name}` : `${resolved}/${name}`;
    let target: string;
    try {
      if (!lstatSync(next).isSymbolicLink()) {
        resolved = next;
        continue;
      }
      if (seen.has(next)) {
        resolved = seen.get(next) ?? next;
        continue;
      }
      target = readlinkSync(next);
    } catch (error) {
      const code = (error as NodeJS.ErrnoException)?.code;
      if (!code || code.startsWith("ERR_")) throw error;
      resolved = next;
      continue;
    }
    if (target.startsWith("/")) resolved = "/";
    seen.set(next, null);
    rest.push(next, null);
    const parts = target.split("/").reverse();
    rest.push(...parts);
    count += parts.length;
  }
  return resolved;
}

/** PurePath(path).name: the last part, empty and "." parts dropped. */
export function pathName(path: string): string {
  return parts(path).at(-1) ?? "";
}

/** pathlib's parts of a path: empty and "." parts dropped, a leading "/" kept. */
function parts(path: string): string[] {
  const kept = path.split("/").filter((part) => part !== "" && part !== ".");
  return path.startsWith("/") ? ["", ...kept] : kept;
}

/** Path(path).is_relative_to(base): lexical, part by part. */
export function isRelativeTo(path: string, base: string): boolean {
  const own = parts(path);
  const prefix = parts(base);
  return prefix.length <= own.length && prefix.every((part, i) => own[i] === part);
}

/** The order of sorted() over Path objects: part by part, by code point. */
export function comparePaths(a: string, b: string): number {
  const left = parts(a);
  const right = parts(b);
  for (let i = 0; i < Math.min(left.length, right.length); i++) {
    const order = byCodePoint(left[i] as string, right[i] as string);
    if (order) return order;
  }
  return left.length - right.length;
}

/** PurePath.suffix. */
export function suffix(path: string): string {
  const name = path.slice(path.lastIndexOf("/") + 1);
  const dot = name.lastIndexOf(".");
  return dot > 0 && dot < name.length - 1 ? name.slice(dot) : "";
}

const matches = (name: string, end: string, start: string) =>
  name.length >= start.length + end.length && name.startsWith(start) && name.endsWith(end);

function entries(folder: string) {
  try {
    return readdirSync(folder, { withFileTypes: true });
  } catch {
    return [];
  }
}

/** Path(folder).glob(f"{start}*{end}"): files and folders, hidden ones included. */
export function glob(folder: string, end: string, start = ""): string[] {
  return entries(folder)
    .filter((entry) => matches(entry.name, end, start))
    .map((entry) => `${folder}/${entry.name}`);
}

/** Path(folder).rglob(f"*{end}"): every level, without entering linked folders. */
export function rglob(folder: string, end: string): string[] {
  const found: string[] = [];
  const walk = (current: string) => {
    for (const entry of entries(current)) {
      const path = `${current}/${entry.name}`;
      if (matches(entry.name, end, "")) found.push(path);
      if (entry.isDirectory()) walk(path);
    }
  };
  walk(folder);
  return found;
}

/** Path(base) / relative: an absolute second path replaces the first. */
export function pathJoin(base: string, relative: string): string {
  return relative.startsWith("/") ? relative : `${base}/${relative}`;
}

// C's strerror() texts, which Python's OSError shows and libuv's messages do not.
const STRERROR: Record<string, string> = {
  EPERM: "Operation not permitted",
  ENOENT: "No such file or directory",
  EACCES: "Permission denied",
  EEXIST: "File exists",
  ENOTDIR: "Not a directory",
  EISDIR: "Is a directory",
  ENOSPC: "No space left on device",
  EROFS: "Read-only file system",
  ELOOP: "Too many levels of symbolic links",
  ENAMETOOLONG: "File name too long",
};

/** A file system error as Python's OSError prints it: [Errno N] text: 'path'. */
export function osError(error: unknown, path: string): unknown {
  const code = (error as NodeJS.ErrnoException)?.code;
  if (!code || code.startsWith("ERR_")) return error;
  const number = (constants.errno as Record<string, number>)[code];
  if (number === undefined) return error;
  const text = STRERROR[code] ?? getSystemErrorMessage(-number);
  return new Error(`[Errno ${number}] ${text}: ${repr(path)}`);
}

/** Run a file system call on a path, with Python's error text if it fails. */
export function onPath<T>(path: string, call: () => T): T {
  try {
    return call();
  } catch (error) {
    throw osError(error, path);
  }
}

/** str(PurePosixPath(text)): repeated and trailing slashes and "." parts dropped. */
export function purePath(text: string): string {
  const root =
    text.startsWith("//") && !text.startsWith("///") ? "//" : text.startsWith("/") ? "/" : "";
  return (
    root +
      text
        .split("/")
        .filter((part) => part !== "" && part !== ".")
        .join("/") || "."
  );
}

/** The Python type name of an error the gates report instead of stopping, if it is one. */
export function errorName(error: unknown): string | undefined {
  if (error instanceof PyError) return error.type;
  if (error instanceof SyntaxError) return "JSONDecodeError";
  const code = (error as NodeJS.ErrnoException)?.code;
  if (code && !code.startsWith("ERR_")) {
    return (
      {
        ENOENT: "FileNotFoundError",
        EACCES: "PermissionError",
        EPERM: "PermissionError",
        EISDIR: "IsADirectoryError",
        ENOTDIR: "NotADirectoryError",
      }[code] ?? "OSError"
    );
  }
  if (error instanceof TypeError) return "TypeError";
  return undefined;
}
