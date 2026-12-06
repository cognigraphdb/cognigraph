// Agent edit hook: refuses an edit of environment files, secrets or Git
// metadata. Claude Code sends the tool call as JSON on stdin; exit status 2
// with "Blocked: …" on stderr refuses it. The path is checked as written and
// as resolved (symlinks followed, missing parts kept), with case ignored in
// names; the target's content is never read. Input is read as CPython 3.13 read it: NaN and Infinity accepted,
// a byte order mark refused (the decoder keeps it and JSON.parse refuses it),
// nesting past 9,998 levels refused, Python's truthiness for the working
// folder, and `~` expanded as PurePath.expanduser.
import { CString, dlopen, FFIType, type Pointer, read } from "bun:ffi";
import { realpath } from "../../scripts/lib/pystd";

const PROTECTED_MESSAGE =
  "Target is protected; do not edit environment, secrets or Git metadata directly";
/** Containers CPython 3.13's JSON decoder enters before a RecursionError. */
const MAX_DEPTH = 9998;

type Json = null | boolean | number | string | Json[] | { [key: string]: Json };

/** json.loads, given the text Python would have decoded. */
export function loads(text: string): Json {
  let out = "";
  let depth = 0;
  let i = 0;
  while (i < text.length) {
    const c = text[i] as string;
    if (c === '"') {
      let j = i + 1;
      while (j < text.length && text[j] !== '"') j += text[j] === "\\" ? 2 : 1;
      out += text.slice(i, j + 1);
      i = j + 1;
      continue;
    }
    if (c === "[" || c === "{") {
      if (++depth > MAX_DEPTH) throw new Error("maximum recursion depth exceeded");
    } else if (c === "]" || c === "}") {
      depth--;
    }
    // Python's constants become numbers that stay truthy; the spaces keep a
    // constant glued to other text invalid, as it is to Python.
    const constant = ["-Infinity", "Infinity", "NaN"].find((name) => text.startsWith(name, i));
    if (constant) {
      out += constant.startsWith("-") ? " -1e999 " : " 1e999 ";
      i += constant.length;
      continue;
    }
    out += c;
    i++;
  }
  return JSON.parse(out);
}

/** Python's truthiness of a JSON value. */
function truthy(value: Json | undefined): boolean {
  if (Array.isArray(value)) return value.length > 0;
  if (value !== null && typeof value === "object") return Object.keys(value).length > 0;
  return Boolean(value);
}

/** dict.get(key, fallback); anything but an object has no get(). */
function get(value: Json | undefined, key: string, fallback?: Json): Json | undefined {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    throw new TypeError(
      `${value === null ? "NoneType" : typeof value} object has no attribute 'get'`,
    );
  }
  return Object.hasOwn(value, key) ? value[key] : fallback;
}

/** PurePosixPath parsing: the root ("", "/" or "//") and the remaining parts. */
function parse(text: string): { root: string; tail: string[] } {
  const root =
    text.startsWith("//") && !text.startsWith("///") ? "//" : text.startsWith("/") ? "/" : "";
  return { root, tail: text.split("/").filter((part) => part !== "" && part !== ".") };
}

const format = ({ root, tail }: { root: string; tail: string[] }) => root + tail.join("/") || ".";

function passwordDirectory(name?: string): string | undefined {
  const darwin = process.platform === "darwin";
  const libc = dlopen(darwin ? "libSystem.B.dylib" : "libc.so.6", {
    getpwnam: { args: [FFIType.cstring], returns: FFIType.ptr },
    getpwuid: { args: [FFIType.u32], returns: FFIType.ptr },
    getuid: { args: [], returns: FFIType.u32 },
  });
  try {
    const entry =
      name === undefined
        ? libc.symbols.getpwuid(libc.symbols.getuid())
        : libc.symbols.getpwnam(Buffer.from(`${name}\0`));
    if (!entry) return undefined;
    // struct passwd: pw_dir follows pw_change and pw_class on macOS.
    return new CString(read.ptr(entry, darwin ? 48 : 32) as Pointer).toString();
  } finally {
    libc.close();
  }
}

/** os.path.expanduser of a single part that starts with "~". */
export function expandHome(part: string): string {
  let home: string | undefined;
  if (part === "~") {
    home = process.env.HOME ?? passwordDirectory();
  } else {
    const name = part.slice(1);
    if (name.includes("\0")) throw new Error("embedded null byte");
    home = passwordDirectory(name);
  }
  if (home === undefined) return part;
  return home.replace(/\/+$/, "") || "/";
}

/** PurePath.expanduser: only a leading `~` part, after `.` parts are dropped. */
function expanduser(path: { root: string; tail: string[] }) {
  const first = path.tail[0];
  if (path.root || first === undefined || !first.startsWith("~")) return path;
  const home = expandHome(first);
  if (home.startsWith("~")) throw new Error("Could not determine home directory.");
  const parsed = parse(home);
  return { root: parsed.root, tail: [...parsed.tail, ...path.tail.slice(1)] };
}

/**
 * A name with case ignored. On a case-insensitive file system (the macOS
 * default) `.ENV` is `.env`; upper then lower case folds the long s and the
 * Kelvin sign as case folding does. The rule is the same on every system.
 */
function folded(part: string): string {
  return part.toUpperCase().toLowerCase();
}

export function protectedPath(parts: string[]): boolean {
  const names = parts.map(folded);
  if (names.some((name) => name === "secrets" || name === ".git")) return true;
  return names.some(
    (name, index) =>
      name === ".env" ||
      (name.startsWith(".env.") && !(index === names.length - 1 && name === ".env.example")),
  );
}

/** Path.resolve(): CPython's non-strict realpath; text it cannot encode stops it. */
function resolved(text: string): string[] {
  // Lone surrogates: Python could not encode most of them, and the rest named
  // raw bytes, which a JavaScript string cannot pass to the file system.
  if (/[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/.test(text)) {
    throw new Error("surrogates not allowed");
  }
  return parse(realpath(text)).tail;
}

export function validate(payload: Json): void {
  const value = get(get(payload, "tool_input", {}), "file_path");
  if (typeof value !== "string" || !value) {
    throw new Error("Edit hook requires a non-empty file_path");
  }
  let path = expanduser(parse(value));
  if (!path.root) {
    const cwd = get(payload, "cwd");
    let base: string;
    if (truthy(cwd)) {
      if (typeof cwd !== "string") {
        throw new TypeError("argument should be a str or an os.PathLike object");
      }
      base = cwd;
    } else {
      base = process.env.CLAUDE_PROJECT_DIR || process.cwd();
    }
    const parsed = parse(base);
    path = { root: parsed.root, tail: [...parsed.tail, ...path.tail] };
  }
  if (protectedPath(path.tail) || protectedPath(resolved(format(path)))) {
    throw new Error(PROTECTED_MESSAGE);
  }
}

if (import.meta.main) {
  try {
    const bytes = new Uint8Array(await Bun.stdin.arrayBuffer());
    const text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
    validate(loads(text));
  } catch (error) {
    await Bun.write(
      Bun.stderr,
      `Blocked: ${error instanceof Error ? error.message : String(error)}\n`,
    );
    process.exit(2);
  }
}
