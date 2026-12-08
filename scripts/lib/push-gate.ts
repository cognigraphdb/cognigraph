// What the push gate and its two exceptional publication modes share: the
// gate's interface (so the modes and the tests can be handed a gate), the
// Cargo.lock version check, Python's tuple order for versions, and JSON and
// int() read as Python read them.
import { join } from "node:path";
import { item, type Json, parseTyped } from "./pyjson";
import { onPath, pyInt, readText, repr, strip } from "./pystd";

/** (local ref, local oid, remote ref, remote oid) of one pushed ref. */
export type Update = [string, string, string, string];

export interface Gate {
  ROOT: string;
  ZERO: string;
  output(...args: string[]): string;
  require(condition: unknown, message: string): void;
  suite(name: string): void;
  ancestor(base: string, tip: string): boolean;
  versionAt(commit: string): number[];
  parseUpdates(text: string, head: string): Update[];
  githubRepository(remote: string): string;
  remoteState(remote: string): Record<string, string>;
  openPrs(repository: string): Json[];
  verifyIncoming(prs: Json[], head: string): void;
  reviewIncoming(mode: string): void;
  clean(): void;
}

export const VERSION = /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/;

/** Python's tuple comparison of two version tuples: negative, 0 or positive. */
export function compareVersions(a: number[], b: number[]): number {
  for (let i = 0; i < Math.min(a.length, b.length); i++) {
    if (a[i] !== b[i]) return (a[i] as number) < (b[i] as number) ? -1 : 1;
  }
  return a.length - b.length;
}

/** int() of a text: surrounding whitespace, a sign, any decimal digits, single underscores. */
export function pyIntText(text: string): number {
  const body = strip(text);
  if (!/^[+-]?\p{Nd}+(?:_\p{Nd}+)*$/u.test(body)) {
    throw new Error(`invalid literal for int() with base 10: ${repr(text)}`);
  }
  const value = pyInt(body.replace(/^[+-]/, "").replaceAll("_", ""));
  return body.startsWith("-") ? -value : value;
}

/** tomllib.loads(text): Bun's parser, which also accepts a leading byte order mark tomllib refuses. */
export function loadsToml(text: string): Json {
  if (text.charCodeAt(0) === 0xfeff) throw new Error("Invalid statement (at line 1, column 1)");
  return Bun.TOML.parse(text);
}

/** Every workspace package in Cargo.lock (no source) carries the expected version. */
export function lockMatches(root: string, expected: string): boolean {
  const path = join(root, "Cargo.lock");
  const lock: Json = loadsToml(onPath(path, () => readText(path)));
  const packages = [...item(lock, "package")].filter((p: Json) => {
    const name = item(p, "name");
    if (typeof name !== "string") throw new TypeError("'name' is not a str");
    return name.startsWith("cognigraph") && !Object.hasOwn(p, "source");
  });
  return packages.length > 0 && packages.every((p: Json) => item(p, "version") === expected);
}

const strict = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

/** json.loads(bytes): UTF-8 with or without a byte order mark. */
export function loadsBytes(raw: Uint8Array): Json {
  const bom = raw[0] === 0xef && raw[1] === 0xbb && raw[2] === 0xbf;
  return parseTyped(strict.decode(bom ? raw.subarray(3) : raw));
}

const ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/**
 * base64.b64decode(text) as CPython 3.13 decodes it (binascii, not strict):
 * characters outside the alphabet are skipped, a pad does not end the data,
 * and the end needs enough pads to fill the last group.
 */
export function b64decode(text: string): Uint8Array {
  if (/[\u0080-\uffff]/.test(text)) {
    throw new Error("string argument should contain only ASCII characters");
  }
  const out: number[] = [];
  let position = 0;
  let pads = 0;
  let left = 0;
  for (const char of text) {
    if (char === "=") {
      pads++;
      continue;
    }
    const value = ALPHABET.indexOf(char);
    if (value < 0) continue;
    pads = 0;
    if (position === 0) left = value;
    else if (position === 1) out.push(((left << 2) | (value >> 4)) & 0xff);
    else if (position === 2) out.push(((left << 4) | (value >> 2)) & 0xff);
    else out.push(((left << 6) | value) & 0xff);
    left = value;
    position = (position + 1) % 4;
  }
  if (position === 1) {
    const count = Math.floor(out.length / 3) * 4 + 1;
    throw new Error(
      `Invalid base64-encoded string: number of data characters (${count}) cannot be 1 more than a multiple of 4`,
    );
  }
  if (position !== 0 && position + pads < 4) throw new Error("Incorrect padding");
  return Uint8Array.from(out);
}

export const bytesEqual = (a: Uint8Array, b: Uint8Array) =>
  a.length === b.length && a.every((byte, i) => byte === b[i]);
