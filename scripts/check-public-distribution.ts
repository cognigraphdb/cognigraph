/**
 * Check the public working-tree candidate without requiring private evidence.
 *
 * `docs/` is developer documentation only: the policy lists what may be tracked
 * there. Tickets, decisions, change records, plans and the evidence catalog are
 * internal records in the private repository at `docs/private/`. The catalog is
 * checked when that checkout is present.
 *
 * Usage: bun scripts/check-public-distribution.ts [--root ROOT] [--private-root PRIVATE_ROOT]
 */
import { createHash } from "node:crypto";
import { lstatSync, readFileSync, realpathSync, statSync } from "node:fs";
import { join, resolve, sep } from "node:path";
import {
  type Confidential,
  confidentialHits,
  gcpProjectIds,
  INTERNAL_REFERENCE,
  isBinary,
  loadConfidential,
  PRIVATE_PATH,
} from "./lib/public-boundary";
import {
  byCodePoint,
  dumps,
  floatRepr,
  type Json,
  PyFloat,
  parseTyped,
  truthy,
} from "./lib/pyjson";
import { errorName, PyError, readText, suffix } from "./lib/pystd";

export { PyError };

export const ROOT = resolve(import.meta.dir, "..");
export const POLICY = "scripts/policies/public-distribution.json";
export const RECORDS = "docs/private";
export const CATALOG = `${RECORDS}/evidence/catalog.json`;
const SHA256 = /^[0-9a-f]{64}$/;
// Tickets and decision records are private; public files state behaviour instead of naming
// them (`INTERNAL_REFERENCE`, shared with the other public repositories). Bytes that must stay
// fixed are listed per file in the policy's `ticket_number_fixed_bytes`.
// The patterns run over bytes (latin1), so \w and \b are ASCII as in Python's bytes patterns.
const HOST = /(?<![a-zA-Z0-9-])[a-zA-Z0-9][a-zA-Z0-9.-]*\.up\.railway\.app\b/;
const SECRET =
  /-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----|\bgh[pousr]_[A-Za-z0-9]{30,}|\bgithub_pat_[A-Za-z0-9_]{40,}|\bdckr_pat_[A-Za-z0-9_-]{20,}|\bsk-(?:proj-)?[A-Za-z0-9_-]{30,}/;

// A home directory in tracked configuration exposes a local user name and points tools
// at a path that exists on one machine only. Configuration means dotfiles and data or
// settings formats; documentation and code are not checked, as their examples may name
// such paths.
const HOME_PATH =
  /(?<![A-Za-z0-9_.~-])(?:\/Users|\/home)\/[A-Za-z0-9._-]+\/|(?<![A-Za-z0-9])[A-Za-z]:\\{1,2}Users\\{1,2}[^\\\s"']+\\/;
const CONFIGURATION = /(?:^|\/)\.[^/]+$|\.(?:toml|json|ya?ml|ini|cfg|conf)$/;
/** Files editors, patch tools and macOS leave behind; none belongs in the tree. */
const LEFTOVER = /(?:\.(?:new|orig|rej|bak|swp|swo|tmp)|~)$|(?:^|\/)\.DS_Store$/;

const isDict = (value: Json): value is Record<string, Json> =>
  typeof value === "object" &&
  value !== null &&
  !Array.isArray(value) &&
  !(value instanceof PyFloat);

/** dict[key]: KeyError when missing, TypeError on something that is not a dict. */
function key(object: Json, name: string): Json {
  if (Array.isArray(object) || typeof object === "string") throw new PyError("TypeError");
  if (!isDict(object)) throw new PyError("TypeError");
  if (!Object.hasOwn(object, name)) throw new PyError("KeyError");
  return object[name];
}

/** dict.get(key, default): AttributeError on something that is not a dict. */
function get(object: Json, name: string, fallback: Json = null): Json {
  if (!isDict(object)) throw new PyError("AttributeError");
  return Object.hasOwn(object, name) ? object[name] : fallback;
}

/** str() of a parsed JSON value, as an f-string writes it. */
function pyStr(value: Json): string {
  if (value === null) return "None";
  if (value === true) return "True";
  if (value === false) return "False";
  if (value instanceof PyFloat) return floatRepr(value.value);
  if (typeof value === "string") return value;
  if (typeof value === "number" || typeof value === "bigint") return String(value);
  return JSON.stringify(value);
}

/** A JSON integer, never a float or a boolean (Python's `type(x) is int`). */
const isInt = (value: Json): value is number | bigint =>
  typeof value === "bigint" || (typeof value === "number" && Number.isInteger(value));

/** Python's `n == value` for a byte count against parsed JSON. */
function sameNumber(n: number, value: Json): boolean {
  if (value instanceof PyFloat) return n === value.value;
  if (typeof value === "bigint") return BigInt(n) === value;
  return typeof value === "number" && n === value;
}

const strict = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

function isFile(path: string): boolean {
  try {
    return statSync(path).isFile();
  } catch {
    return false;
  }
}

const sha256 = (data: string | Uint8Array) => createHash("sha256").update(data).digest("hex");
const listed = (name: string, entries: Json) =>
  [...entries].some(
    (entry: string) => name === entry || (entry.endsWith("/") && name.startsWith(entry)),
  );

export function safePath(value: unknown): boolean {
  return (
    typeof value === "string" &&
    value.length > 0 &&
    !value.includes("\\") &&
    !value.startsWith("/") &&
    value.split("/").every((part) => !["", ".", ".."].includes(part))
  );
}

/** Tracked and untracked, not ignored, files as Git lists them, sorted by code point. */
export function candidateFiles(root: string): string[] {
  const result = Bun.spawnSync(
    ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z"],
    { cwd: root, stdout: "pipe", stderr: "pipe" },
  );
  if (result.exitCode !== 0) throw new PyError("CalledProcessError");
  let text: string;
  try {
    text = strict.decode(result.stdout);
  } catch {
    throw new PyError("UnicodeDecodeError");
  }
  return [...new Set(text.split("\0").filter(Boolean))].sort(byCodePoint);
}

export type Report = {
  candidate_files: number;
  public_test_inputs: number;
  evidence_catalog_checked: boolean;
  confidential_names: "checked" | "skipped";
  errors: string[];
  private_artifact_descriptors?: number;
  private_originals_verified?: number;
  private_archive_check_requested?: boolean;
};

export function check(
  root: string,
  names?: string[],
  privateRoot?: string,
  confidential: Confidential | null = loadConfidential(root),
): Report {
  const policy = JSON.parse(readText(join(root, POLICY)));
  const candidates = names ?? candidateFiles(root);
  const errors: string[] = [];
  const publicInputs = key(policy, "semantic_neuron_test_inputs");
  const internal = key(policy, "internal_records");
  const referenceExempt = key(policy, "internal_reference_exempt");
  const fixedBytes = key(policy, "ticket_number_fixed_bytes");
  const pathExempt = key(policy, "internal_path_exempt");
  const placeholders = key(policy, "gcp_project_placeholders") as string[];
  const projectExempt = key(policy, "gcp_project_exempt");
  let checked = 0;
  for (const name of candidates) {
    if (!safePath(name)) {
      errors.push("Unsafe candidate path");
      continue;
    }
    const path = join(root, name);
    let stat: ReturnType<typeof lstatSync>;
    try {
      stat = lstatSync(path);
    } catch (error) {
      // The ordinary push gate requires a clean index before publication.
      if (["ENOENT", "ENOTDIR"].includes((error as NodeJS.ErrnoException).code ?? "")) continue;
      throw error;
    }
    if (stat.isSymbolicLink()) {
      errors.push(`${name}: symlinks require an explicit distribution review`);
      continue;
    }
    if (!stat.isFile()) continue;
    checked++;
    if (name.startsWith("docs/") && !listed(name, key(policy, "public_documentation"))) {
      errors.push(
        `${name}: docs/ holds developer documentation only; internal records belong in the private records repository`,
      );
    }
    if (LEFTOVER.test(name)) {
      errors.push(`${name}: editor, patch or system leftover; remove it`);
    }
    if (listed(name, internal)) {
      errors.push(`${name}: internal record; it belongs in the private records repository`);
    }
    const base = name.slice(name.lastIndexOf("/") + 1);
    if (
      [...key(policy, "private_capture_prefixes")].some((prefix: string) =>
        name.startsWith(prefix),
      ) ||
      /^ui\/[^/]+\.png$/.test(name) ||
      [...key(policy, "private_capture_filenames")].includes(base)
    ) {
      errors.push(`${name}: raw capture belongs outside the public repository`);
    }
    const content = readFileSync(path);
    let limit = key(policy, "max_file_bytes");
    const exception = get(key(policy, "size_exceptions"), name);
    if (truthy(exception)) {
      if (!get(exception, "reason")) errors.push(`${name}: size exception lacks rationale`);
      limit = key(exception, "max_bytes");
    }
    if (content.length > limit) {
      errors.push(`${name}: ${content.length} bytes exceeds public size limit ${limit}`);
    }
    const bytes = content.toString("latin1");
    if (HOST.test(bytes)) {
      errors.push(`${name}: use an example origin; actual Railway hostname is private`);
    }
    if (SECRET.test(bytes)) errors.push(`${name}: credential-shaped content requires review`);
    if (CONFIGURATION.test(name) && HOME_PATH.test(bytes)) {
      errors.push(`${name}: configuration names a home directory; use a relative path`);
    }
    let searched = bytes;
    if (name === POLICY) {
      // The policy names the fixed bytes it allows; those names are not references.
      for (const entry of Object.values(fixedBytes as Record<string, Json>)) {
        for (const literal of key(entry, "literals") as string[]) {
          searched = searched.split(Buffer.from(literal, "utf8").toString("latin1")).join("");
        }
      }
    }
    const fixed = get(fixedBytes, name);
    if (truthy(fixed)) {
      if (!get(fixed, "reason")) errors.push(`${name}: fixed ticket-number bytes lack a rationale`);
      for (const literal of key(fixed, "literals") as string[]) {
        const encoded = Buffer.from(literal, "utf8").toString("latin1");
        if (!searched.includes(encoded)) {
          errors.push(
            `${name}: fixed ticket-number bytes \`${literal}\` are gone; remove the exemption`,
          );
        }
        searched = searched.split(encoded).join("");
      }
    }
    if (INTERNAL_REFERENCE.test(searched) && !listed(name, referenceExempt)) {
      errors.push(`${name}: names an internal ticket or decision record`);
    }
    if (!isBinary(content)) {
      if (PRIVATE_PATH.test(bytes) && !listed(name, pathExempt)) {
        errors.push(`${name}: points into the private records or withdrawn design notes`);
      }
      for (const id of listed(name, projectExempt) ? [] : gcpProjectIds(bytes, placeholders)) {
        errors.push(`${name}: names a Google Cloud project (${id}); use a placeholder`);
      }
    }
    if (confidential !== null) {
      for (const hit of confidentialHits(bytes, confidential)) {
        errors.push(`${name}: contains confidential ${hit} of the private list`);
      }
    }
    if (name.startsWith("fixtures/semantic-neurons/") && suffix(name) !== ".md") {
      const expected = get(publicInputs, name);
      if (expected === null) errors.push(`${name}: not an approved public test input`);
      else if (sha256(content) !== key(expected, "sha256")) {
        errors.push(`${name}: public test input changed; review its policy entry`);
      }
    }
  }
  for (const name of Object.keys(publicInputs)) {
    if (
      !safePath(name) ||
      !name.startsWith("fixtures/semantic-neurons/") ||
      ![".json", ".jsonl"].includes(suffix(name))
    ) {
      errors.push("Public test input policy contains an invalid fixture path");
      continue;
    }
    if (!isFile(join(root, name))) errors.push(`${name}: required public test input missing`);
  }

  const result: Report = {
    candidate_files: checked,
    public_test_inputs: Object.keys(publicInputs).length,
    evidence_catalog_checked: isFile(join(root, CATALOG)),
    confidential_names: confidential === null ? "skipped" : "checked",
    errors,
  };
  if (!result.evidence_catalog_checked) {
    if (privateRoot !== undefined) {
      errors.push("The private archive check needs the evidence catalog in docs/private/");
    }
    return result;
  }
  const catalog = parseTyped(readText(join(root, CATALOG)));
  if (get(catalog, "schema") !== "cognigraph-private-evidence-catalog-v1") {
    errors.push("Unknown evidence catalog schema");
  }
  if (get(catalog, "repository") !== "cognigraphdb/cognigraph-evidence") {
    errors.push("Unexpected private evidence repository");
  }
  const ids = new Set<string>();
  const originals = new Set<string>();
  let verified = 0;
  for (const entry of get(catalog, "artifacts", [])) {
    const original = get(entry, "original_path");
    if (!safePath(original)) {
      errors.push("Unsafe original evidence path");
      continue;
    }
    const artifact = sha256(original).slice(0, 20);
    if (get(entry, "id") !== artifact || ids.has(artifact) || originals.has(original)) {
      errors.push(`${original}: incorrect or duplicate artifact identity`);
    }
    ids.add(artifact);
    originals.add(original);
    const expectedPath = `archives/2026-09-13-public-boundary/original/${original}`;
    if (get(entry, "archive_path") !== expectedPath || get(entry, "access") !== "private") {
      errors.push(`${original}: incorrect archive path or access classification`);
    }
    const digest = get(entry, "sha256", "");
    const size = get(entry, "bytes");
    if (typeof digest !== "string" || !SHA256.test(digest)) {
      errors.push(`${original}: invalid SHA-256`);
    }
    if (!isInt(size) || size < 0) errors.push(`${original}: invalid byte length`);
    const pkg = get(entry, "package", "");
    if (typeof pkg !== "string") throw new PyError("TypeError");
    if (!/^[a-zA-Z0-9._-]+$/.test(pkg) || pkg === "." || pkg === "..") {
      errors.push(`${original}: unsafe package name`);
      continue;
    }
    const descriptor = join(root, RECORDS, "evidence", `${pkg}.md`);
    if (!isFile(descriptor)) {
      errors.push(`${original}: missing package descriptor`);
    } else {
      const text = readText(descriptor);
      const section = new RegExp(
        `^## Artifact ${artifact}\\n([\\s\\S]*?)(?=^## |(?![\\s\\S]))`,
        "m",
      ).exec(text);
      if (
        !section ||
        !(section[1] as string).includes(`\`${original}\``) ||
        !(section[1] as string).includes(`- SHA-256: \`${pyStr(digest)}\``) ||
        !(section[1] as string).includes(`- Bytes: ${pyStr(size)}\n`)
      ) {
        errors.push(`${original}: package descriptor disagrees with catalog`);
      }
    }
    if (privateRoot !== undefined) {
      const path = join(privateRoot, expectedPath);
      if (!isFile(path) || !inside(path, privateRoot)) {
        errors.push(`${original}: missing or unsafe private original`);
        continue;
      }
      const content = readFileSync(path);
      if (!sameNumber(content.length, size) || sha256(content) !== digest) {
        errors.push(`${original}: private original disagrees with catalog`);
      } else verified++;
      const variant = get(entry, "published_v2_7_11_variant");
      if (truthy(variant)) {
        const p = join(
          privateRoot,
          "archives/2026-09-13-public-boundary/published-v2.7.11",
          original,
        );
        if (
          !isFile(p) ||
          !sameNumber(statSync(p).size, key(variant, "bytes")) ||
          sha256(readFileSync(p)) !== key(variant, "sha256")
        ) {
          errors.push(`${original}: published variant mismatch`);
        }
      }
    }
  }
  return {
    ...result,
    private_artifact_descriptors: ids.size,
    private_originals_verified: verified,
    private_archive_check_requested: privateRoot !== undefined,
  };
}

/** Path.resolve().is_relative_to(root.resolve()), following symlinks. */
function inside(path: string, root: string): boolean {
  const real = (p: string) => {
    try {
      return realpathSync(p);
    } catch {
      return resolve(p);
    }
  };
  const base = real(root);
  const target = real(path);
  return target === base || target.startsWith(base.endsWith(sep) ? base : base + sep);
}

const USAGE =
  "usage: check-public-distribution.ts [-h] [--root ROOT] [--private-root PRIVATE_ROOT]";
const DESCRIPTION = `Check the public working-tree candidate without requiring private evidence.

\`docs/\` is developer documentation only: the policy lists what may be tracked
there. Tickets, decisions, change records, plans and the evidence catalog are
internal records in the private repository at \`docs/private/\`. The catalog is
checked when that checkout is present.`;

function usage(message: string): never {
  console.error(USAGE);
  console.error(`check-public-distribution.ts: error: ${message}`);
  process.exit(2);
}

export function parseArgs(argv: string[]): { root: string; privateRoot?: string } {
  const args: { root: string; privateRoot?: string } = { root: ROOT };
  for (let i = 0; i < argv.length; i++) {
    const item = argv[i] as string;
    if (item === "-h" || item === "--help") {
      console.log(`${USAGE}\n\n${DESCRIPTION}`);
      process.exit(0);
    }
    const [flag, inline] = item.split(/=(.*)/s, 2) as [string, string | undefined];
    if (flag !== "--root" && flag !== "--private-root") usage(`unrecognized arguments: ${item}`);
    let value = inline;
    if (value === undefined) {
      value = argv[i + 1];
      if (value === undefined) usage(`argument ${flag}: expected one argument`);
      i++;
    }
    if (flag === "--root") args.root = value;
    else args.privateRoot = value;
  }
  return args;
}

if (import.meta.main) {
  const args = parseArgs(process.argv.slice(2));
  let result: Partial<Report> & { errors: string[] };
  try {
    result = check(args.root, undefined, args.privateRoot);
  } catch (error) {
    const type = errorName(error);
    if (type === undefined) throw error;
    result = { errors: [`Public distribution check could not complete: ${type}`] };
  }
  console.log(dumps(result, { indent: 2, ensureAscii: true }));
  process.exit(result.errors.length ? 1 : 0);
}
