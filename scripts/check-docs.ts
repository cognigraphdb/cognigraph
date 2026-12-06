/**
 * Validate maintained local Markdown links and the changelog, without dependencies.
 *
 * The public tree is always checked: its links, the format of CHANGELOG.md, and
 * that nothing in it links into the private records. Internal records (tickets,
 * decisions, change records, plans, research) live in the private records
 * repository at docs/private/. When that checkout is present its documents and
 * change records are checked too; exact frozen exceptions there are hash-bound.
 * The sibling product checkout is optional unless --include-product is requested.
 *
 * Usage: bun scripts/check-docs.ts [--include-product] [--write-changelog-index]
 */
import { createHash } from "node:crypto";
import { lstatSync, readFileSync, realpathSync, statSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { anchors } from "./check-decision-index";
import { check as checkChangelog } from "./lib/changelog";
import { byCodePoint, dumps, type Json, splitlines } from "./lib/pyjson";
import {
  comparePaths,
  errorName,
  glob,
  isoDate,
  isRelativeTo,
  PyError,
  pathJoin,
  readText,
  realpath,
  repr,
  rglob,
  SPACE,
  strip,
  suffix,
  unquote,
  urlsplit,
} from "./lib/pystd";

export const ROOT = realpathSync(resolve(import.meta.dir, ".."));
export const PRIVATE = "docs/private";
const LINK = /!?\[[^\]\n]*\]\((<[^>]*>|[^)\n]+)\)/g;
const FENCE = new RegExp(`^[${SPACE}]{0,3}(\`{3,}|~{3,})`);
const FIELD = /(?<![^\n])- (Date|Status|Kind): ([^\n]+)(?![^\n])/g;
const STATUS = /^(?:Unreleased|Historical|v\p{Nd}+\.\p{Nd}+\.\p{Nd}+)$/u;
const BODY = new RegExp(`(?<![^\\n])## [^${SPACE}]`);
const PUBLIC_FOLDERS = ["docs/", "crates/", "ui/", ".claude/skills/", ".agents/skills/"];
const BUILD_FOLDERS = ["node_modules", "dist", "target"];

const stat = (path: string, follow = true) => {
  try {
    return (follow ? statSync : lstatSync)(path, { throwIfNoEntry: false });
  } catch {
    return undefined;
  }
};
const isFile = (path: string) => stat(path)?.isFile() === true;
const isDir = (path: string) => stat(path)?.isDirectory() === true;
const exists = (path: string) => stat(path) !== undefined;
const name = (path: string) => path.slice(path.lastIndexOf("/") + 1);

/** Numbered lines outside code fences, with backtick literals removed. */
export function* activeLines(text: string): Generator<[number, string]> {
  let fence: string | undefined;
  for (const [index, line] of splitlines(text).entries()) {
    const marker = line.match(FENCE);
    if (marker) {
      const value = marker[1] as string;
      if (fence === undefined) fence = value;
      else if (value[0] === fence[0] && value.length >= fence.length) fence = undefined;
    } else if (fence === undefined) {
      // Backtick literals are source references, not Markdown navigation.
      yield [index + 1, line.replace(/(`+).*?\1/g, "")];
    }
  }
}

export type ChangeRecord = {
  path: string;
  title: string;
  Date: string;
  Status: string;
  Kind: string;
};

/** The private change records behind the public summary. */
function changeRecords(root: string): [ChangeRecord[], string[]] {
  const records: ChangeRecord[] = [];
  const errors: string[] = [];
  for (const path of glob(`${root}/${PRIVATE}/changelog`, ".md").sort(comparePaths)) {
    const file = name(path);
    if (file === "README.md") continue;
    const text = readText(path);
    const title = text.match(/^# ([^\n]+)\n/);
    const fields = new Map([...text.matchAll(FIELD)].map((m) => [m[1] as string, m[2] as string]));
    if (!title || fields.size !== 3) {
      errors.push(`${file}: missing title, Date, Status or Kind`);
      continue;
    }
    const date = fields.get("Date") as string;
    if (date !== "undated" && !isoDate(date)) errors.push(`${file}: invalid date ${date}`);
    if (!file.startsWith(`${date}-`)) errors.push(`${file}: filename does not match Date`);
    if (!STATUS.test(fields.get("Status") as string)) errors.push(`${file}: invalid Status`);
    if (!BODY.test(text)) errors.push(`${file}: missing record body`);
    records.push({
      path,
      title: title[1] as string,
      Date: date,
      Status: fields.get("Status") as string,
      Kind: fields.get("Kind") as string,
    });
  }
  return [records, errors];
}

/** Python's sort key (Date != "undated", Date, file name), descending. */
function newestFirst(a: ChangeRecord, b: ChangeRecord): number {
  const dated = Number(b.Date !== "undated") - Number(a.Date !== "undated");
  return dated || byCodePoint(b.Date, a.Date) || byCodePoint(name(b.path), name(a.path));
}

export function renderIndex(records: ChangeRecord[]): string {
  const out = [
    "# Changelog",
    "",
    "One file per logical change; release summaries link the records they include.",
    "Historical text retains its original dates, units and limitations. A dated",
    "Unreleased record is not a claim that it shipped with the current Cargo version.",
    "The public summary is the `CHANGELOG.md` at the root of the code repository:",
    "each released version gets a section there, a line or two long.",
    "",
    "## Adding a record",
    "",
    "Create `YYYY-MM-DD-short-description.md` with a title and `Date`, `Status`",
    "and `Kind` metadata. Status is `Unreleased`, a release such as `v2.6.0`,",
    "or `Historical`. Include the behavior change, relevant compatibility notes,",
    "issue/decision links and validation evidence. Use `undated` only for source",
    "history whose date cannot be established. At release time, update selected",
    "records' Status and add a dated release summary linking them. Do not edit",
    "frozen measurement conclusions when assigning a release.",
    "",
    "```sh",
    "bun scripts/check-docs.ts --write-changelog-index",
    "bun scripts/check-docs.ts",
    "```",
    "",
    "The [migration manifest](../plans/documentation-migration-2026-09-10.json)",
    "maps the original 105 records to their checkpoint source lines and hashes.",
    "",
  ];
  for (const [heading, selected] of [
    ["Unreleased", (r: ChangeRecord) => r.Status === "Unreleased"],
    ["Releases", (r: ChangeRecord) => r.Status.startsWith("v")],
    ["Historical records", (r: ChangeRecord) => r.Status === "Historical"],
  ] as const) {
    out.push(`## ${heading}`, "");
    for (const r of records.filter(selected).sort(newestFirst)) {
      out.push(`- ${r.Date}: [${r.title}](${name(r.path)})`);
    }
    out.push("");
  }
  return out.join("\n");
}

/** Git's tracked and untracked, not ignored, files. */
function listed(root: string): string[] {
  const result = Bun.spawnSync(
    ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z"],
    { cwd: root, stdout: "pipe", stderr: "inherit" },
  );
  if (result.exitCode !== 0) throw new PyError("CalledProcessError");
  return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true })
    .decode(result.stdout)
    .split("\0");
}

/** (public documents, private documents); the second is empty without the private checkout. */
function documents(root: string, includeProduct: boolean): [string[], string[]] {
  // A missing CHANGELOG.md is reported by its own check.
  const paths = ["README.md", "CHANGELOG.md", "AGENTS.md"]
    .map((file) => `${root}/${file}`)
    .filter(isFile);
  for (const file of listed(root)) {
    const path = file ? `${root}/${file}` : root;
    if (!isFile(path) || suffix(path) !== ".md") continue;
    if (!PUBLIC_FOLDERS.some((folder) => file.startsWith(folder))) continue;
    if (file.split("/").some((part) => BUILD_FOLDERS.includes(part))) continue;
    paths.push(path);
  }
  if (includeProduct) {
    const product = `${dirname(root)}/docs`;
    paths.push(
      ...rglob(product, ".md").filter(
        (p) => !isRelativeTo(p, `${product}/archive`) || p === `${product}/archive/README.md`,
      ),
    );
  }
  const privateDocs = rglob(`${root}/${PRIVATE}`, ".md").filter(
    (p) =>
      !p
        .slice(root.length + 1)
        .split("/")
        .includes(".git"),
  );
  const privateSet = new Set(privateDocs);
  const publicDocs = [...new Set(paths)].filter((p) => !privateSet.has(p));
  return [publicDocs.sort(comparePaths), privateDocs.sort(comparePaths)];
}

const isDict = (value: Json): value is Record<string, Json> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

/** dict.get(key): an AttributeError on anything that is not a dict. */
function get(value: Json, key: string): Json {
  if (!isDict(value)) throw new PyError("AttributeError");
  return Object.hasOwn(value, key) ? value[key] : null;
}

/**
 * Only explicitly reviewed, unchanged originals may retain historical links.
 *
 * The originals are private records, so the policy travels with them. A
 * checkout without it has no frozen documents.
 */
function frozenLinkExceptions(root: string): [Set<string>, string[]] {
  const exempt = new Set<string>();
  const errors: string[] = [];
  const policyPath = `${root}/${PRIVATE}/docs-links.json`;
  if (!isFile(policyPath)) return [exempt, errors];
  try {
    const policy = JSON.parse(readText(policyPath));
    if (get(policy, "schema") !== "cognigraph-docs-links-v1") throw new PyError("ValueError");
    if (!Object.hasOwn(policy, "frozen_link_exceptions")) throw new PyError("KeyError");
    const entries = policy.frozen_link_exceptions;
    if (!isDict(entries)) throw new PyError("ValueError");
    const realRoot = realpath(root);
    for (const [file, entry] of Object.entries(entries)) {
      if (
        !file.startsWith(`${PRIVATE}/`) ||
        !file.endsWith(".md") ||
        file.includes("\\") ||
        file.split("/").some((part) => ["", ".", ".."].includes(part))
      ) {
        errors.push("Invalid frozen documentation path");
        continue;
      }
      if (
        !isDict(entry) ||
        typeof entry.reason !== "string" ||
        !strip(entry.reason) ||
        typeof entry.sha256 !== "string" ||
        !/^[a-f0-9]{64}$/.test(entry.sha256)
      ) {
        errors.push(`${file}: frozen exception needs a SHA-256 and reason`);
        continue;
      }
      const path = `${root}/${file}`;
      if (
        !isFile(path) ||
        stat(path, false)?.isSymbolicLink() ||
        !isRelativeTo(realpath(path), realRoot)
      ) {
        errors.push(`${file}: missing or unsafe frozen original`);
      } else if (createHash("sha256").update(readFileSync(path)).digest("hex") !== entry.sha256) {
        errors.push(
          `${file}: frozen original changed; preserve original bytes and amend a reading copy`,
        );
      } else {
        exempt.add(path);
      }
    }
  } catch (error) {
    const type = errorName(error);
    if (type === undefined) throw error;
    errors.push(`Documentation exception policy could not be checked: ${type}`);
  }
  return [exempt, errors];
}

export type Report = {
  documents: number;
  private_documents: number;
  private_records_checked: boolean;
  local_links_checked: number;
  frozen_documents_skipped: number;
  optional_product_links_skipped: number;
  changelog_records: number;
  errors: string[];
};

export function check(
  options: { root?: string; includeProduct?: boolean; writeIndex?: boolean } = {},
): Report {
  const { root = ROOT, includeProduct = false, writeIndex = false } = options;
  const parent = dirname(root);
  const product = `${parent}/docs`;
  const errors = checkChangelog(root);
  let records: ChangeRecord[] = [];
  const privateRoot = realpath(`${root}/${PRIVATE}`);
  const privateRecords = isDir(`${root}/${PRIVATE}/changelog`);
  if (privateRecords) {
    const [found, recordErrors] = changeRecords(root);
    records = found;
    errors.push(...recordErrors);
    const index = `${root}/${PRIVATE}/changelog/README.md`;
    const expected = renderIndex(records);
    if (writeIndex) writeFileSync(index, expected);
    else if (!exists(index) || readText(index) !== expected) {
      errors.push("changelog index is stale; run with --write-changelog-index");
    }
  } else if (writeIndex) {
    errors.push("--write-changelog-index needs the private records checkout at docs/private/");
  }
  const [exempt, policyErrors] = frozenLinkExceptions(root);
  errors.push(...policyErrors);
  if (includeProduct && !isFile(`${product}/README.md`)) {
    errors.push("--include-product requires the sibling product docs checkout");
  }
  const cache = new Map<string, Set<string>>();
  let links = 0;
  let optionalLinks = 0;
  const [publicDocs, privateDocs] = documents(root, includeProduct);
  for (const source of [...publicDocs, ...privateDocs]) {
    if (exempt.has(source)) continue;
    const label = parent === "/" ? source.slice(1) : source.slice(parent.length + 1);
    for (const [number, line] of activeLines(readText(source))) {
      for (const match of line.matchAll(LINK)) {
        const raw = match[1] as string;
        let value: string;
        if (raw.startsWith("<")) {
          const end = raw.indexOf(">");
          // Python's str.index() raised here and stopped the check.
          if (end < 0) throw new PyError("ValueError");
          value = raw.slice(1, end);
        } else {
          value = raw.split(' "')[0]?.split(" '")[0] as string;
        }
        const where = `${label}:${number}`;
        let target: ReturnType<typeof urlsplit>;
        try {
          target = urlsplit(value);
        } catch (error) {
          if (!(error instanceof PyError)) throw error;
          errors.push(`${where}: malformed link ${raw}`);
          continue;
        }
        if (target.scheme || target.netloc) continue;
        const dest = target.path
          ? realpath(pathJoin(dirname(source), unquote(target.path)))
          : source;
        if (isRelativeTo(dest, product) && !includeProduct) {
          optionalLinks++;
          continue;
        }
        const from = realpath(source);
        if (
          isRelativeTo(dest, privateRoot) &&
          !isRelativeTo(from, privateRoot) &&
          !isRelativeTo(from, product)
        ) {
          // Present or not, a private record is not public navigation. The
          // product checkout is a private repository of its own and may.
          errors.push(`${where}: public document links the private record ${value}`);
          continue;
        }
        links++;
        if (!exists(dest)) {
          errors.push(`${where}: missing ${value}`);
        } else if (target.fragment && suffix(dest) === ".md") {
          if (!cache.has(dest)) cache.set(dest, anchors(dest));
          if (!cache.get(dest)?.has(unquote(target.fragment))) {
            errors.push(`${where}: missing anchor ${value}`);
          }
        }
      }
    }
  }
  return {
    documents: publicDocs.length,
    private_documents: privateDocs.length,
    private_records_checked: privateRecords,
    local_links_checked: links,
    frozen_documents_skipped: exempt.size,
    optional_product_links_skipped: optionalLinks,
    changelog_records: records.length,
    errors,
  };
}

const USAGE = "usage: check-docs.ts [-h] [--include-product] [--write-changelog-index]";
const DESCRIPTION = `Validate maintained local Markdown links and the changelog, without dependencies.

The public tree is always checked: its links, the format of CHANGELOG.md, and
that nothing in it links into the private records. When the private records
checkout is present at docs/private/ its documents and change records are
checked too. The sibling product checkout is optional unless --include-product
is requested.`;
const OPTIONS = `options:
  -h, --help            show this help message and exit
  --include-product
  --write-changelog-index`;
const FLAGS = {
  "--include-product": "includeProduct",
  "--write-changelog-index": "writeIndex",
} as const;

function usage(message: string): never {
  console.error(USAGE);
  console.error(`check-docs.ts: error: ${message}`);
  process.exit(2);
}

export function parseArgs(argv: string[]): { includeProduct: boolean; writeIndex: boolean } {
  const args = { includeProduct: false, writeIndex: false };
  const unknown: string[] = [];
  for (const item of argv) {
    if (item === "-h" || item === "--help") {
      console.log(`${USAGE}\n\n${DESCRIPTION}\n\n${OPTIONS}`);
      process.exit(0);
    }
    const [flag, value] = item.split(/=(.*)/s, 2) as [string, string | undefined];
    if (Object.hasOwn(FLAGS, flag)) {
      if (value !== undefined) usage(`argument ${flag}: ignored explicit argument ${repr(value)}`);
      args[FLAGS[flag as keyof typeof FLAGS]] = true;
    } else {
      unknown.push(item);
    }
  }
  if (unknown.length) usage(`unrecognized arguments: ${unknown.join(" ")}`);
  return args;
}

if (import.meta.main) {
  const report = check({ root: ROOT, ...parseArgs(process.argv.slice(2)) });
  console.log(dumps(report, { indent: 2, ensureAscii: true }));
  process.exit(report.errors.length ? 1 : 0);
}
