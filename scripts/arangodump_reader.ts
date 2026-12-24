// Reference reader for the ArangoDB dump import contract.
//
// Executable form of docs/reference/arangodump-import.md. It is the oracle the
// importer is qualified against: for every fixture both must reach the same
// outcome, error codes, collections, documents, carried constraints and
// reported dispositions. It favors clarity over speed and holds one collection
// in memory at a time; data files are streamed.

import { createHash } from "node:crypto";
import {
  createReadStream,
  existsSync,
  lstatSync,
  readdirSync,
  readFileSync,
  statSync,
} from "node:fs";
import { join, resolve } from "node:path";
import { gzipMembers } from "./lib/arangodump-gzip";
import { parseDumpJson } from "./lib/arangodump-json";
import { byCodePoint, dumps, type Json, PyFloat, plain, truthy } from "./lib/pyjson";

const ROOT = resolve(import.meta.dir, "..");
export const REPORT_SCHEMA = "cognigraph-arangodump-report-v1";
export const LIMITS = {
  max_record_bytes: 16 << 20,
  max_expanded_bytes: 64 * 2 ** 30,
  max_files: 100_000,
};
type Limits = typeof LIMITS;
const STRUCTURE = /^(?<stem>.+_[0-9a-f]{32})\.structure\.json$/s;
const DATA = /^(?<stem>.+_[0-9a-f]{32})(?:\.(?<part>\d+))?\.data\.json(?<gz>\.gz)?$/s;
const VPACK = /^.+_[0-9a-f]{32}(?:\.\d+)?\.data\.vpack(?:\.gz)?$/s;
const VIEW = /^(?<name>.+)\.view\.json$/s;
const IMPLICIT_INDEXES = new Set(["primary", "edge"]);
const UNIQUE_TYPES = new Set(["persistent", "hash", "skiplist"]);
const MARKER_DOCUMENT = 2300;
const KINDS: Record<number, string> = { 2: "document", 3: "edge" };

type Problem = { code: string } & Record<string, Json>;
type Reserved = [string[], Set<string>];

// A decimal's PyFloat wrapper is a JSON scalar, even on a path ending in ".value".
const isObject = (value: Json): value is Record<string, Json> =>
  value !== null &&
  typeof value === "object" &&
  !Array.isArray(value) &&
  !(value instanceof PyFloat);
const optionalString = (value: Json): string | null => (typeof value === "string" ? value : null);
const get = (value: Json, key: string, fallback: Json = null): Json =>
  isObject(value) && Object.hasOwn(value, key) ? value[key] : fallback;

// Native counts only retained containers, including the document itself.
// A typed decimal is still a scalar at the last level.
function exceedsDocumentDepth(value: Json, remaining = 100): boolean {
  if (!Array.isArray(value) && !isObject(value)) return false;
  if (remaining === 0) return true;
  const children = Array.isArray(value) ? value : Object.values(value);
  return children.some((child: Json) => exceedsDocumentDepth(child, remaining - 1));
}

/** Prefixes of the variables CGQL generates and server-owned collection names,
 * read from the Rust sources so the contract cannot drift from the server. */
export function reservedNames(root: string = ROOT): Reserved {
  const ast = readFileSync(join(root, "crates/cognigraph-query/src/ast.rs"), "utf8");
  const body = (ast.split("fn is_generated_var")[1] ?? "").split("\n}")[0] ?? "";
  const generated = [...body.matchAll(/"([^"]+)"/g)].map((m) => m[1] as string);
  // The collection lists live in the core snapshot module; the server's guard re-exports them.
  const system = [
    "crates/cognigraph-core/src/snapshot.rs",
    "crates/cognigraph-server/src/system_collections.rs",
  ]
    .map((path) => readFileSync(join(root, path), "utf8"))
    .join("\n");
  const owned = new Set<string>();
  for (const block of system.matchAll(
    /const (?:MANAGED|GENERATED)_COLLECTIONS[^=]*=\s*\[(.*?)\];/gs,
  )) {
    const text = block[1] as string;
    for (const m of text.matchAll(/"([a-z_]+)"/g)) owned.add(m[1] as string);
    for (const constant of text.matchAll(/\b([A-Z_]+_COLLECTION)\b/g)) {
      const pattern = new RegExp(`${constant[1]}\\s*:\\s*&str\\s*=\\s*"([a-z_]+)"`, "g");
      for (const m of system.matchAll(pattern)) owned.add(m[1] as string);
    }
  }
  return [generated, owned];
}

class Rejected extends Error {
  constructor(readonly problem: Problem) {
    super(problem.code);
  }
}

/** Unresolved edges listed per edge collection before only the total is. */
export const UNRESOLVED_EDGE_REPORT_LIMIT = 100;

function error(code: string, context: Record<string, Json> = {}): Problem {
  const problem: Problem = { code };
  for (const [key, value] of Object.entries(context))
    if (value !== null && value !== undefined) problem[key] = value;
  return problem;
}

function sha256(path: string): string {
  return createHash("sha256").update(readFileSync(path)).digest("hex");
}

/** Error names as the Python reader reported them in `detail`. */
function failureName(failure: Error & { code?: string }): string {
  if (failure.code === "Z_BUF_ERROR") return "EOFError";
  if (failure.code === "Z_DATA_ERROR")
    return /header/i.test(failure.message) ? "BadGzipFile" : "error";
  return "OSError";
}

// Match Rust's u8::is_ascii_whitespace, which excludes vertical tab.
const ASCII_SPACE = new Set([9, 10, 12, 13, 32]);

/** Yields [line number, raw bytes] with record and expansion bounds. */
async function* linesOf(path: string, name: string, limits: Limits, budget: { expanded: number }) {
  let number = 0;
  const take = function* (raw: Buffer): Generator<[number, Buffer]> {
    number++;
    // The CLI stops at the first byte over the record limit. The rest of
    // this stream buffer must not change another collection's budget.
    budget.expanded += Math.min(raw.length, limits.max_record_bytes + 1);
    if (raw.length > limits.max_record_bytes)
      throw new Rejected(error("record_too_large", { file: name, line: number }));
    if (budget.expanded > limits.max_expanded_bytes)
      throw new Rejected(error("dump_too_large", { file: name }));
    if (!raw.every((byte) => ASCII_SPACE.has(byte))) yield [number, raw];
  };
  const source = createReadStream(path);
  const stream = name.endsWith(".gz") ? gzipMembers(source) : source;
  // A line can span many inflater buffers or members. Grow a reusable
  // buffer so a short fragment never retains a whole inflater buffer.
  let pending = Buffer.alloc(0);
  let size = 0;
  function append(part: Buffer) {
    if (size + part.length > pending.length) {
      const larger = Buffer.alloc(Math.max(pending.length * 2, size + part.length));
      pending.copy(larger, 0, 0, size);
      pending = larger;
    }
    part.copy(pending, size);
    size += part.length;
    return pending.subarray(0, size);
  }
  try {
    for await (const chunk of stream) {
      let start = 0;
      for (let at = chunk.indexOf(10); at >= 0; at = chunk.indexOf(10, start)) {
        const part = chunk.subarray(start, at + 1);
        yield* take(size ? append(part) : part);
        size = 0;
        start = at + 1;
      }
      if (start < chunk.length) {
        const partial = append(chunk.subarray(start));
        // A line already past the record bound fails even without a newline.
        if (size > limits.max_record_bytes) yield* take(partial);
      }
    }
    if (size) yield* take(pending.subarray(0, size));
  } catch (failure) {
    if (failure instanceof Rejected) throw failure;
    throw new Rejected(
      error("corrupt_data_file", { file: name, detail: failureName(failure as Error) }),
    );
  } finally {
    source.destroy();
  }
}

/** Canonical form of a unique constraint's values; null when a sparse constraint skips the document. */
export function valueKey(document: Json, fields: string[], sparse: boolean): string | null {
  const values: Json[] = [];
  for (const field of fields) {
    let current: Json = document;
    for (const part of field.split(".")) current = get(current, part);
    if (current === null && sparse) return null;
    values.push(current);
  }
  return dumps(values, { sortKeys: true, compact: true });
}

type Layout = {
  structures: Map<string, string>;
  data: Map<string, [bigint, string][]>;
  views: string[];
  ignored: string[];
};

function classify(directory: string, limits: Limits): [Record<string, Json>, Layout] {
  const entries = readdirSync(directory).sort(byCodePoint);
  if (entries.length > limits.max_files)
    throw new Rejected(error("dump_too_large", { detail: "file count" }));
  for (const entry of entries) {
    const path = join(directory, entry);
    if (lstatSync(path).isSymbolicLink()) throw new Rejected(error("unsafe_path", { file: entry }));
    const kind = statSync(path);
    if (kind.isDirectory()) {
      const code = existsSync(join(path, "dump.json")) ? "multiple_databases" : "unknown_layout";
      throw new Rejected(error(code, { file: entry }));
    }
    if (!kind.isFile()) throw new Rejected(error("unknown_layout", { file: entry }));
  }
  const names = new Set(entries);
  const marker = join(directory, "ENCRYPTION");
  // Match Rust str::trim, including NEL and excluding a byte-order mark.
  if (
    existsSync(marker) &&
    !/^\p{White_Space}*none\p{White_Space}*$/u.test(
      new TextDecoder("utf-8", { ignoreBOM: true }).decode(readFileSync(marker)),
    )
  ) {
    throw new Rejected(error("encrypted_unsupported"));
  }
  if (!names.has("dump.json")) throw new Rejected(error("missing_dump_metadata"));
  let metadata: Json;
  try {
    metadata = plain(parseDumpJson(readFileSync(join(directory, "dump.json"))));
  } catch {
    throw new Rejected(error("corrupt_dump_metadata"));
  }
  if (!isObject(metadata)) throw new Rejected(error("corrupt_dump_metadata"));
  if (
    truthy(metadata.useVPack) ||
    entries.some((name) => !name.startsWith(".") && VPACK.test(name))
  ) {
    throw new Rejected(error("vpack_unsupported"));
  }
  const layout: Layout = { structures: new Map(), data: new Map(), views: [], ignored: [] };
  for (const name of entries.filter((n) => n !== "dump.json" && n !== "ENCRYPTION")) {
    if (name.startsWith(".")) {
      layout.ignored.push(name);
      continue;
    }
    const structure = name.match(STRUCTURE);
    const data = structure ? null : name.match(DATA);
    const view = structure || data ? null : name.match(VIEW);
    if (structure) layout.structures.set(structure.groups?.stem as string, name);
    else if (data) {
      const stem = data.groups?.stem as string;
      const part = data.groups?.part;
      layout.data.set(stem, [...(layout.data.get(stem) ?? []), [part ? BigInt(part) : -1n, name]]);
    } else if (view) layout.views.push(view.groups?.name as string);
    else throw new Rejected(error("unknown_layout", { file: name }));
  }
  const orphans = [...layout.data.keys()]
    .filter((stem) => !layout.structures.has(stem))
    .sort(byCodePoint);
  if (orphans.length) {
    throw new Rejected(
      error("unknown_layout", { detail: `data without structure: ${orphans[0]}` }),
    );
  }
  return [metadata, layout];
}

/** Any name the store holds is accepted, since CGQL reads it between backticks,
 * except one CGQL keeps for its own variables and one the server owns. */
export function checkName(name: string, [generated, owned]: Reserved): Problem | null {
  if (!name || /[/\0]/.test(name) || generated.some((prefix) => name.startsWith(prefix))) {
    return error("incompatible_collection_name", { collection: name });
  }
  return owned.has(name) ? error("reserved_collection_name", { collection: name }) : null;
}

type Constraint = { collection: string; unique: true; fields: string[]; sparse: boolean };

function indexesOf(
  name: string,
  kind: string,
  definitions: Json[],
  notCarried: Json[],
): Constraint[] | null {
  const names = new Set<string>();
  const carried: Constraint[] = [];
  for (const index of definitions) {
    const type = get(index, "type");
    if (IMPLICIT_INDEXES.has(type)) continue;
    const listed = get(index, "fields");
    const fields: Json[] = truthy(listed) && Array.isArray(listed) ? listed : [];
    // Match Native's nonempty field check, including Unicode whitespace.
    if (
      UNIQUE_TYPES.has(type) &&
      truthy(get(index, "unique")) &&
      (!fields.length || fields.some((f) => typeof f === "string" && /^\p{White_Space}*$/u.test(f)))
    )
      return null;
    const flat =
      fields.length > 0 && fields.every((f) => typeof f === "string" && !f.includes("[*]"));
    let reason: string;
    if (UNIQUE_TYPES.has(type) && flat && truthy(get(index, "unique"))) {
      if (kind === "edge") reason = "edge_unique_unsupported";
      else {
        // Match the fields and index names that Native can store.
        if (
          fields.some(
            (field) => typeof field === "string" && /^(?:_vector|_rev)(?:\.|$)/.test(field),
          )
        )
          return null;
        const label = get(index, "name", `${fields.join("_")}_unique`);
        if (
          typeof label !== "string" ||
          ["", ".", ".."].includes(label) ||
          label.includes("/") ||
          label.includes("\0") ||
          names.has(label)
        )
          return null;
        names.add(label);
        carried.push({
          collection: name,
          unique: true,
          fields,
          sparse: truthy(get(index, "sparse")),
        });
        continue;
      }
    } else if (UNIQUE_TYPES.has(type) && flat) reason = "non_unique_index";
    else reason = "unsupported_index_type";
    notCarried.push({
      collection: name,
      kind: "index",
      detail: optionalString(get(index, "name")),
      reason,
    });
  }
  return carried;
}

/** The import report for one dump directory; input problems never throw,
 * they become `status: rejected` with error codes. */
export async function read(directoryArg: string, overrides: Partial<Limits> = {}) {
  const directory = resolve(directoryArg);
  const limits: Limits = { ...LIMITS, ...overrides };
  const report = {
    schema: REPORT_SCHEMA,
    status: "accepted",
    database: null as Json,
    collections: {} as Record<string, { type: string; documents: Record<string, Json> }>,
    constraints: [] as Constraint[],
    not_carried: [] as Json[],
    excluded: [] as Json[],
    ignored: [] as string[],
    warnings: [] as string[],
    dropped: { _rev: 0 },
    errors: [] as Problem[],
    files: [] as { path: string; bytes: number; sha256: string }[],
  };
  let metadata: Record<string, Json>;
  let layout: Layout;
  try {
    [metadata, layout] = classify(directory, limits);
  } catch (failure) {
    if (!(failure instanceof Rejected)) throw failure;
    return { ...report, status: "rejected", errors: [failure.problem] };
  }
  report.database = optionalString(get(metadata, "database"));
  report.ignored = layout.ignored;
  report.files = readdirSync(directory)
    .sort(byCodePoint)
    .filter((name) => !layout.ignored.includes(name))
    .map((name) => {
      const path = join(directory, name);
      return { path: name, bytes: statSync(path).size, sha256: sha256(path) };
    });
  const envelope = truthy(metadata.useEnvelope);
  const split = [...layout.data.values()].some((parts) => parts.some(([part]) => part >= 0n));
  const reserved = reservedNames();
  const budget = { expanded: 0 };
  const errors = report.errors;
  for (const view of layout.views) {
    report.not_carried.push({
      collection: null,
      kind: "view",
      detail: view,
      reason: "unsupported_metadata",
    });
  }
  const keys = new Map<string, Set<string>>();
  const failed = new Set<string>();
  const loaded = new Map<string, Map<string, Json>>();
  for (const [stem, structureName] of [...layout.structures].sort(([a], [b]) =>
    byCodePoint(a, b),
  )) {
    let structure: Json;
    let parameters: Json;
    let name: string;
    let kind: string;
    try {
      structure = plain(parseDumpJson(readFileSync(join(directory, structureName))));
      parameters = get(structure, "parameters", undefined);
      name = get(parameters, "name", undefined);
      const type = get(parameters, "type");
      if (typeof type !== "number") throw new Error("structure");
      kind = KINDS[type] as string;
      if (!isObject(parameters) || typeof name !== "string" || !kind) throw new Error("structure");
    } catch {
      errors.push(error("corrupt_structure_file", { file: structureName }));
      continue;
    }
    if (name.startsWith("_") || truthy(get(parameters, "isSystem"))) {
      report.excluded.push({ collection: name, reason: "system_collection" });
      continue;
    }
    const problem = checkName(name, reserved);
    if (problem) {
      errors.push(problem);
      // Edges into it are not reported again as unresolved.
      failed.add(name);
      continue;
    }
    if (loaded.has(name) || failed.has(name)) {
      errors.push(error("duplicate_collection", { collection: name, file: structureName }));
      failed.add(name);
      continue;
    }
    if (truthy(get(parameters, "schema"))) {
      report.not_carried.push({
        collection: name,
        kind: "schema",
        detail: "validation rule",
        reason: "unsupported_metadata",
      });
    }
    if (truthy(get(parameters, "computedValues"))) {
      report.not_carried.push({
        collection: name,
        kind: "computed_values",
        detail: "computedValues",
        reason: "unsupported_metadata",
      });
    }
    const keyOptions = get(parameters, "keyOptions");
    const keyType = optionalString(get(keyOptions, "type")) ?? "traditional";
    if (keyType !== "traditional") {
      report.not_carried.push({
        collection: name,
        kind: "key_generator",
        detail: keyType,
        reason: "unsupported_metadata",
      });
    }
    // Compare the full decimal part numbers before breaking ties by filename.
    const parts = [...(layout.data.get(stem) ?? [])].sort(([a, first], [b, second]) =>
      a === b ? byCodePoint(first, second) : a < b ? -1 : 1,
    );
    if (!parts.length && !split) {
      errors.push(error("missing_data_file", { collection: name }));
      failed.add(name);
      continue;
    }
    const documents = new Map<string, Json>();
    // Dispositions are decided up front so unique constraints are checked
    // inline: within a collection the first problem in file order wins,
    // which a streaming importer can reproduce exactly.
    const pending: Json[] = [];
    const listed = get(structure, "indexes", []);
    const constraints = indexesOf(name, kind, Array.isArray(listed) ? listed : [], pending);
    if (!constraints) {
      errors.push(error("corrupt_structure_file", { file: structureName }));
      failed.add(name);
      continue;
    }
    const held = constraints.map(() => new Set<string>());
    try {
      for (const [, dataName] of parts) {
        for await (const [number, raw] of linesOf(
          join(directory, dataName),
          dataName,
          limits,
          budget,
        )) {
          let record: Json;
          try {
            record = parseDumpJson(raw);
          } catch {
            throw new Rejected(error("corrupt_data_file", { file: dataName, line: number }));
          }
          if (envelope) {
            const type = get(record, "type");
            if (
              !isObject(record) ||
              (type instanceof PyFloat ? type.value : type) !== MARKER_DOCUMENT
            ) {
              throw new Rejected(error("unsupported_marker", { file: dataName, line: number }));
            }
            record = get(record, "data");
          }
          const key = get(record, "_key");
          if (typeof key !== "string" || !key || key.includes("\0")) {
            throw new Rejected(error("invalid_document", { file: dataName, line: number }));
          }
          if (documents.has(key))
            throw new Rejected(error("duplicate_key", { collection: name, key }));
          if (get(record, "_id", `${name}/${key}`) !== `${name}/${key}`) {
            throw new Rejected(error("identity_mismatch", { collection: name, key }));
          }
          if (
            kind === "edge" &&
            !["_from", "_to"].every(
              (end) => typeof record[end] === "string" && record[end].includes("/"),
            )
          ) {
            throw new Rejected(error("invalid_edge", { collection: name, key }));
          }
          if (Object.hasOwn(record, "_vector")) {
            throw new Rejected(
              error("reserved_document_field", { collection: name, key, detail: "_vector" }),
            );
          }
          const { _id: _ignoredId, _rev: _ignoredRev, ...kept } = record;
          if (exceedsDocumentDepth(kept)) {
            throw new Rejected(error("document_too_deep", { file: dataName, line: number }));
          }
          // Native assigns the canonical identity even when the dump omitted it.
          const stored = { ...record, _id: `${name}/${key}` };
          constraints.forEach((constraint, at) => {
            const value = valueKey(stored, constraint.fields, constraint.sparse);
            const seen = held[at] as Set<string>;
            if (value !== null && seen.has(value)) {
              throw new Rejected(error("unique_violation", { collection: name, key }));
            }
            if (value !== null) seen.add(value);
          });
          if (Object.hasOwn(record, "_rev")) report.dropped._rev++;
          documents.set(key, plain(kept));
        }
      }
    } catch (failure) {
      if (!(failure instanceof Rejected)) throw failure;
      errors.push(failure.problem);
      failed.add(name);
      continue;
    }
    loaded.set(name, documents);
    report.collections[name] = { type: kind, documents: Object.fromEntries(documents) };
    keys.set(name, new Set(documents.keys()));
    report.not_carried.push(...pending);
    report.constraints.push(...constraints);
  }
  // Edges are checked in key order (the order a store enumerates them); the
  // first UNRESOLVED_EDGE_REPORT_LIMIT unresolved edges of a collection are
  // listed, and past that one problem carries the collection's total.
  for (const [name, collection] of Object.entries(report.collections)) {
    if (collection.type !== "edge") continue;
    const edges = loaded.get(name) as Map<string, Json>;
    let unresolved = 0;
    for (const key of [...edges.keys()].sort(byCodePoint)) {
      const edge = edges.get(key) as Json;
      for (const end of ["_from", "_to"]) {
        const text = edge[end] as string;
        const slash = text.indexOf("/");
        const [target, targetKey] = [text.slice(0, slash), text.slice(slash + 1)];
        // A collection that failed to load, or whose name was refused,
        // already carries its own error; its edges are not reported again.
        if (!failed.has(target) && !keys.get(target)?.has(targetKey)) {
          unresolved++;
          if (unresolved <= UNRESOLVED_EDGE_REPORT_LIMIT) {
            errors.push(error("unresolved_edge", { collection: name, key }));
          }
          break;
        }
      }
    }
    if (unresolved > UNRESOLVED_EDGE_REPORT_LIMIT) {
      errors.push(error("unresolved_edges_truncated", { collection: name, count: unresolved }));
    }
  }
  const collections = Object.values(report.collections);
  if (
    !errors.length &&
    collections.length &&
    !collections.some((c) => Object.keys(c.documents).length)
  ) {
    report.warnings.push("no_documents");
  }
  if (errors.length) report.status = "rejected";
  return report;
}
