// Regenerate the ArangoDB dump fixtures (requires Docker; not run in CI).
//
// Loads the synthetic datasets from arangodump_dataset.ts into disposable
// ArangoDB containers over HTTP (never through arangosh, whose option parser
// expands `@name@` as environment variables), runs arangodump with each option
// variant, derives corrupted variants by recorded mutations and writes
// fixtures/arangodump/manifest.json with image digests, exact options, expected
// outcomes and SHA-256 hashes. Regeneration produces new revision ids and ticks,
// so file hashes change; expected outcomes must not.
import { createHash } from "node:crypto";
import {
  cpSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { join, relative, resolve, sep } from "node:path";
import { BROKEN_ERRORS, DATASETS, type Dataset, expected } from "./arangodump_dataset";
import { byCodePoint, dumps, type Json, parseTyped, splitlines } from "./lib/pyjson";

const ROOT = resolve(import.meta.dir, "..");
export const OUTPUT = join(ROOT, "fixtures/arangodump");
export const VERSIONS: Record<string, string> = {
  // Last Apache-2.0 community line.
  "3.11": "arangodb:3.11.14",
  // ArangoDB no longer ships 3.12 community images; the Enterprise image
  // runs unlicensed in evaluation mode, which is enough to produce dumps.
  "3.12": "arangodb/enterprise:3.12.11",
};

type Expectation = Record<string, Json>;
const ACCEPT: Expectation = { outcome: "accepted" };
const PLAIN = ["--compress-output", "false"];
const BROKEN: Expectation = { outcome: "rejected", errors: BROKEN_ERRORS };
const reject = (code: string): Expectation => ({ outcome: "rejected", errors: [{ code }] });

/** [variant, dataset or null for every database, arangodump options, expectation] */
export type Dump = [string, string | null, string[], Expectation];
export const DUMPS: Record<string, Dump[]> = {
  "3.11": [
    ["shop-gzip", "shop", [], ACCEPT],
    ["shop-plain", "shop", PLAIN, ACCEPT],
    ["shop-envelope", "shop", ["--envelope", "true", ...PLAIN], ACCEPT],
    ["shop-system", "shop", ["--include-system-collections", "true"], ACCEPT],
    ["broken-plain", "broken", PLAIN, BROKEN],
    // 3.11 writes empty data files, identical to a dump of empty collections.
    [
      "structure-only",
      "shop",
      ["--dump-data", "false"],
      { outcome: "accepted", empty: true, warnings: ["no_documents"] },
    ],
    ["all-databases", null, ["--all-databases", "true"], reject("multiple_databases")],
  ],
  "3.12": [
    ["shop-gzip", "shop", [], ACCEPT],
    ["shop-plain", "shop", PLAIN, ACCEPT],
    ["shop-split", "shop", ["--parallel-dump", "true", "--split-files", "true"], ACCEPT],
    ["shop-system", "shop", ["--include-system-collections", "true"], ACCEPT],
    ["broken-plain", "broken", PLAIN, BROKEN],
    ["all-databases", null, ["--all-databases", "true"], reject("multiple_databases")],
    [
      "vpack",
      "shop",
      ["--parallel-dump", "true", "--dump-vpack", "true"],
      reject("vpack_unsupported"),
    ],
    [
      "encrypted",
      "shop",
      ["--encryption.keyfile", "/tmp/fixture.key"],
      reject("encrypted_unsupported"),
    ],
  ],
};

function dataFile(directory: string, collection: string): string {
  const matches = readdirSync(directory)
    .filter((name) => name.startsWith(`${collection}_`) && name.includes(".data.json"))
    .sort(byCodePoint);
  if (matches.length !== 1) {
    throw new Error(
      `${directory}: expected one data file for ${collection}, found ${JSON.stringify(matches)}`,
    );
  }
  return join(directory, matches[0] as string);
}

/** Rewrites a data file line by line, as Python's splitlines and "\n" join wrote it. */
function rewriteLines(path: string, change: (lines: string[]) => string[]) {
  writeFileSync(path, `${change(splitlines(readFileSync(path, "utf8"))).join("\n")}\n`);
}

const truncateGzip = (directory: string) => {
  const path = dataFile(directory, "customers");
  const bytes = readFileSync(path);
  writeFileSync(path, bytes.subarray(0, Math.floor(bytes.length / 2)));
};
const appendInvalidLine = (directory: string) =>
  rewriteLines(dataFile(directory, "customers"), (lines) => [...lines, '{"_key": "c-9", ']);
const duplicateKey = (directory: string) =>
  rewriteLines(dataFile(directory, "customers"), (lines) => [...lines, lines[0] as string]);
const mismatchId = (directory: string) =>
  rewriteLines(dataFile(directory, "customers"), (lines) => {
    const first = parseTyped(lines[0] as string);
    first._id = `products/${first._key}`;
    return [dumps(first), ...lines.slice(1)];
  });
const violateUnique = (directory: string) =>
  rewriteLines(dataFile(directory, "products"), (lines) =>
    lines.map((line) => {
      const doc = parseTyped(line);
      if (doc._key === "p2") doc.region = "eu"; // p1 already holds (A-1, eu)
      return dumps(doc);
    }),
  );
const removeMarker = (directory: string) =>
  rewriteLines(dataFile(directory, "customers"), (lines) => [
    ...lines,
    dumps({ type: 2302, data: { _key: "c-1", _rev: "_x" } }),
  ]);

// Exporter behavior seen while producing these fixtures; the contract relies on it.
export const OBSERVATIONS = [
  "3.11 and 3.12 default to gzip JSON without envelope; every dump writes an ENCRYPTION file " +
    "containing `none` unless encrypted, then `aes-256-ctr` and even dump.json is ciphertext.",
  '3.12 removed --envelope; 3.11 --envelope wraps each line as {"type":2300,"data":{...}}.',
  "3.12 --split-files names data files <name>_<md5>.<n>.data.json[.gz] and writes no data " +
    "file for an empty collection; non-split dumps always write one, empty or not.",
  "3.12 --dump-vpack writes <name>_<md5>.data.vpack.gz and sets useVPack true in dump.json.",
  "3.12.11 --dump-data false still writes full data files; 3.11 writes empty ones, so a " +
    "structure-only dump cannot be told apart from a dump of empty collections.",
  "Views are written as <name>.view.json; named graphs live only in the _graphs system " +
    "collection, dumped only with --include-system-collections.",
  "`hash` indexes keep type `hash` in structure files; inverted index fields are objects.",
  "--all-databases writes one subdirectory per database, each with its own dump.json.",
];

/** [variant, source "<version>/<variant>", mutation, description, expectation] */
export type Derived = [string, string, (directory: string) => void, string, Expectation];
export const DERIVED: Derived[] = [
  [
    "truncated-gzip",
    "3.12/shop-gzip",
    truncateGzip,
    "customers data file cut to half its compressed length",
    reject("corrupt_data_file"),
  ],
  [
    "invalid-json-line",
    "3.12/shop-plain",
    appendInvalidLine,
    "customers data file gains an unterminated JSON object line",
    reject("corrupt_data_file"),
  ],
  [
    "duplicate-key",
    "3.12/shop-plain",
    duplicateKey,
    "first customers line appended again",
    reject("duplicate_key"),
  ],
  [
    "id-mismatch",
    "3.12/shop-plain",
    mismatchId,
    "first customers `_id` names another collection",
    reject("identity_mismatch"),
  ],
  [
    "unique-violation",
    "3.12/shop-plain",
    violateUnique,
    "p2 region set to eu so (sku, region) repeats",
    reject("unique_violation"),
  ],
  [
    "missing-data-file",
    "3.12/shop-plain",
    (d) => unlinkSync(dataFile(d, "products")),
    "products data file deleted",
    reject("missing_data_file"),
  ],
  [
    "missing-dump-json",
    "3.12/shop-plain",
    (d) => unlinkSync(join(d, "dump.json")),
    "dump.json deleted",
    reject("missing_dump_metadata"),
  ],
  [
    "unknown-file",
    "3.12/shop-plain",
    (d) => writeFileSync(join(d, "notes.txt"), "synthetic\n"),
    "unrecognized notes.txt added",
    reject("unknown_layout"),
  ],
  // Not `.DS_Store`: the repository's .gitignore would silently drop it.
  [
    "dotfile",
    "3.12/shop-plain",
    (d) => writeFileSync(join(d, ".hidden"), Buffer.from("\0synthetic", "latin1")),
    ".hidden dotfile added (ignored and reported)",
    { outcome: "accepted", ignored: [".hidden"] },
  ],
  [
    "envelope-remove-marker",
    "3.11/shop-envelope",
    removeMarker,
    "a type 2302 removal marker appended to customers",
    reject("unsupported_marker"),
  ],
];

const AUTHORIZATION = `Basic ${Buffer.from("root:").toString("base64")}`;

async function http(base: string, path: string, body?: Json, method?: string): Promise<Json> {
  const verb = method ?? (body === undefined ? "GET" : "POST");
  const response = await fetch(base + path, {
    method: verb,
    body: body === undefined ? undefined : JSON.stringify(body),
    headers: { "Content-Type": "application/json", Authorization: AUTHORIZATION },
    signal: AbortSignal.timeout(30_000),
  });
  const text = await response.text();
  if (!response.ok) throw new Error(`${verb} ${path}: ${response.status} ${text}`);
  return text ? JSON.parse(text) : null;
}

async function load(base: string, dataset: Dataset) {
  await http(base, "/_api/database", { name: dataset.database });
  const db = `/_db/${dataset.database}`;
  for (const collection of dataset.collections) {
    const spec: Record<string, Json> = { name: collection.name, type: collection.type };
    if (collection.schema) spec.schema = collection.schema;
    await http(base, `${db}/_api/collection`, spec);
    for (const [definition] of collection.indexes) {
      await http(base, `${db}/_api/index?collection=${collection.name}`, definition);
    }
    if (collection.documents.length) await insert(base, db, collection.name, collection.documents);
  }
  for (const view of dataset.views) {
    await http(base, `${db}/_api/view`, { name: view.name, type: view.type, links: view.links });
  }
  for (const graph of dataset.graphs) await http(base, `${db}/_api/gharial`, graph);
}

/** Inserts documents with exact integers; JSON.stringify cannot write a BigInt. */
async function insert(base: string, db: string, name: string, documents: Json[]) {
  const response = await fetch(`${base}${db}/_api/document/${name}`, {
    method: "POST",
    body: dumps(documents),
    headers: { "Content-Type": "application/json", Authorization: AUTHORIZATION },
    signal: AbortSignal.timeout(30_000),
  });
  const text = await response.text();
  if (!response.ok) throw new Error(`POST ${db}/_api/document/${name}: ${response.status} ${text}`);
  const failed = (JSON.parse(text) as Json[]).filter((item) => item.error);
  if (failed.length) throw new Error(`${name}: ${JSON.stringify(failed)}`);
}

function run(args: string[], check = true): string {
  const result = Bun.spawnSync(args, { stdout: "pipe", stderr: "pipe" });
  if (check && result.exitCode !== 0)
    throw new Error(`${args.slice(0, 3).join(" ")} exited ${result.exitCode}`);
  return result.stdout.toString();
}

async function container(image: string): Promise<[string, string]> {
  const name = `arangodump-fixtures-${createHash("sha256").update(image).digest("hex").slice(0, 8)}`;
  run(["docker", "rm", "-f", name], false);
  run([
    "docker",
    "run",
    "-d",
    "--name",
    name,
    "-e",
    "ARANGO_NO_AUTH=1",
    "-p",
    "127.0.0.1::8529",
    image,
  ]);
  const port = run(["docker", "port", name, "8529/tcp"]).split("\n")[0]?.split(":").at(-1)?.trim();
  const base = `http://127.0.0.1:${port}`;
  for (let attempt = 0; attempt < 120; attempt++) {
    try {
      await http(base, "/_api/version");
      return [name, base];
    } catch {
      await Bun.sleep(1000);
    }
  }
  throw new Error(`${image} did not become ready`);
}

function runDump(name: string, target: string, dataset: string | null, options: string[]) {
  const command = [
    "docker",
    "exec",
    name,
    "arangodump",
    "--server.endpoint",
    "tcp://127.0.0.1:8529",
    "--server.password",
    "",
    "--output-directory",
    "/tmp/out",
    "--overwrite",
    "true",
    "--threads",
    "1",
    ...options,
  ];
  if (dataset) command.push("--server.database", (DATASETS[dataset] as Dataset).database);
  run(["docker", "exec", name, "rm", "-rf", "/tmp/out"]);
  run(command);
  run(["docker", "cp", "-q", `${name}:/tmp/out`, target]);
}

/** Component-wise path order, as Python sorts Path objects. */
function byPath(a: string, b: string): number {
  const left = a.split("/");
  const right = b.split("/");
  for (let i = 0; i < Math.min(left.length, right.length); i++) {
    const order = byCodePoint(left[i] as string, right[i] as string);
    if (order) return order;
  }
  return left.length - right.length;
}

export function files(directory: string) {
  return readdirSync(directory, { recursive: true, encoding: "utf8" })
    .filter((path) => statSync(join(directory, path)).isFile())
    .map((path) => path.split(sep).join("/"))
    .sort(byPath)
    .map((path) => {
      const data = readFileSync(join(directory, path));
      return { path, bytes: data.length, sha256: createHash("sha256").update(data).digest("hex") };
    });
}

const STRICT = new TextDecoder("utf-8", { fatal: true });

export function observations(directory: string): Record<string, Json> {
  const metadata = join(directory, "dump.json");
  if (!existsSync(metadata)) return {};
  let data: Json;
  try {
    data = JSON.parse(STRICT.decode(readFileSync(metadata)));
  } catch {
    return { dump_json: "unreadable" };
  }
  return Object.fromEntries(
    ["database", "useEnvelope", "useVPack"].map((key) => [key, data?.[key] ?? null]),
  );
}

type Options = { output?: string; versions?: Record<string, string> };

/** Writes the fixture tree. `versions` may name other images or fewer
 * versions for a scratch run; derivations whose source is absent are skipped. */
export async function generate({ output = OUTPUT, versions = VERSIONS }: Options = {}) {
  const target = resolve(output);
  if (existsSync(target)) {
    // Only a previous fixture tree or an empty folder is ever replaced.
    if (readdirSync(target).length && !existsSync(join(target, "manifest.json"))) {
      throw new Error(`${target} is not a fixture tree; refusing to replace it`);
    }
    rmSync(target, { recursive: true, force: true });
  }
  const manifest: Record<string, Json> = {
    schema: "cognigraph-arangodump-fixtures-v1",
    sources: {},
    observations: OBSERVATIONS,
    fixtures: {},
  };
  for (const [version, image] of Object.entries(versions)) {
    const digest = run([
      "docker",
      "image",
      "inspect",
      "-f",
      "{{index .RepoDigests 0}}",
      image,
    ]).trim();
    const [name, base] = await container(image);
    try {
      for (const dataset of Object.values(DATASETS)) {
        await load(base, dataset);
      }
      run(["docker", "exec", name, "sh", "-c", "head -c 32 /dev/urandom > /tmp/fixture.key"]);
      const tool = (
        run(["docker", "exec", name, "arangodump", "--version"]).split("\n")[0] ?? ""
      ).trim();
      manifest.sources[version] = {
        image,
        digest,
        arangodump: tool,
        server: (await http(base, "/_api/version")).version,
      };
      for (const [variant, dataset, options, expectation] of DUMPS[version] ?? []) {
        const directory = join(target, version, variant);
        mkdirSync(join(target, version), { recursive: true });
        runDump(name, directory, dataset, options);
        manifest.fixtures[`${version}/${variant}`] = {
          source: version,
          dataset,
          arangodump_options: options,
          observed: observations(directory),
          expected: expectation,
        };
        console.log(`DUMP ${version}/${variant}`);
      }
    } finally {
      run(["docker", "rm", "-f", name], false);
    }
  }
  for (const [variant, source, mutate, description, expectation] of DERIVED) {
    const origin = manifest.fixtures[source];
    if (!origin) continue;
    const directory = join(target, "derived", variant);
    cpSync(join(target, source), directory, { recursive: true });
    mutate(directory);
    manifest.fixtures[`derived/${variant}`] = {
      source: origin.source,
      dataset: origin.dataset,
      derived_from: source,
      mutation: description,
      observed: observations(directory),
      expected: expectation,
    };
    console.log(`DERIVE derived/${variant}`);
  }
  for (const [key, entry] of Object.entries(manifest.fixtures as Record<string, Json>)) {
    entry.files = files(join(target, key));
  }
  mkdirSync(join(target, "expected"));
  for (const [name, dataset] of Object.entries(DATASETS)) {
    writeFileSync(
      join(target, "expected", `${name}.json`),
      `${dumps(expected(dataset), { indent: 2 })}\n`,
    );
  }
  writeFileSync(join(target, "manifest.json"), `${dumps(manifest, { indent: 2 })}\n`);
  const shown = target.startsWith(`${ROOT}${sep}`) ? relative(ROOT, target) : target;
  console.log(`PASS: ${Object.keys(manifest.fixtures).length} fixtures under ${shown}`);
}

function usage(): never {
  console.error(
    "usage: bun arangodump_fixtures.ts [--output DIR] [--image VERSION=IMAGE] [--only VERSION]",
  );
  process.exit(2);
}

if (import.meta.main) {
  // --output DIR writes elsewhere; --image VERSION=IMAGE replaces one source
  // image; --only VERSION restricts the run to the named versions.
  const args = process.argv.slice(2);
  let output = OUTPUT;
  const versions = { ...VERSIONS };
  const only: string[] = [];
  for (let i = 0; i < args.length; i += 2) {
    const [flag, value] = [args[i], args[i + 1]];
    if (value === undefined) usage();
    if (flag === "--output") output = value;
    else if (flag === "--image") {
      const at = value.indexOf("=");
      const version = value.slice(0, at);
      if (at < 1 || !(version in versions)) usage();
      versions[version] = value.slice(at + 1);
    } else if (flag === "--only" && value in versions) only.push(value);
    else usage();
  }
  const chosen = only.length
    ? Object.fromEntries(only.map((v) => [v, versions[v] as string]))
    : versions;
  try {
    await generate({ output, versions: chosen });
  } catch (failure) {
    console.error(`FAIL: ${(failure as Error).message}`);
    process.exit(1);
  }
}
