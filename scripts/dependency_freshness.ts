// Read-only dependency freshness: current direct releases and fresh resolutions.
// Usage: bun scripts/dependency_freshness.ts
import { createHash } from "node:crypto";
import {
  copyFileSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, join, relative, resolve } from "node:path";

const ROOT = resolve(import.meta.dir, "..");
const AGENT = "CogniGraph dependency gate (https://github.com/cognigraphdb/cognigraph)";
const CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index";
// Every Bun project whose lockfile ships with the candidate.
export const BUN_PROJECTS = ["ui", "clients/typescript", "scripts"];

type Tuple = string[];
type Change = { removed: Tuple[]; added: Tuple[] };
export type Changes = { cargo: Change; npm: Change };
type Record_ = Record<string, unknown>;
type Runner = (command: string[], cwd: string, log: string) => string;
type BunLock = { packages: Record<string, unknown[]> };

function require(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

function compare(a: Tuple, b: Tuple): number {
  for (let i = 0; i < Math.max(a.length, b.length); i++) {
    const x = a[i] ?? "";
    const y = b[i] ?? "";
    if (x !== y) return x < y ? -1 : 1;
  }
  return 0;
}

function sorted(keys: Iterable<string>): Tuple[] {
  return [...keys].map((key) => JSON.parse(key) as Tuple).sort(compare);
}

function minus(a: Set<string>, b: Set<string>): Set<string> {
  return new Set([...a].filter((key) => !b.has(key)));
}

function run(command: string[], cwd: string, log: string): string {
  const result = Bun.spawnSync(command, { cwd, stdout: "pipe", stderr: "pipe", timeout: 600_000 });
  const stdout = result.stdout.toString();
  writeFileSync(log, `${stdout}\n${result.stderr.toString()}`);
  require(result.exitCode === 0, `${command[0]} failed (${result.exitCode}); see ${log}`);
  return stdout;
}

export async function latest(ecosystem: string, name: string, fetcher: typeof fetch = fetch) {
  const url =
    ecosystem === "cargo"
      ? `https://crates.io/api/v1/crates/${encodeURIComponent(name)}`
      : `https://registry.npmjs.org/${encodeURIComponent(name)}/latest`;
  const response = await fetcher(url, {
    headers: { "User-Agent": AGENT, Accept: "application/json" },
    signal: AbortSignal.timeout(30_000),
  });
  require(response.ok, `${url} answered ${response.status}`);
  const data = (await response.json()) as {
    crate?: { max_stable_version?: string | null; max_version?: string };
    version?: string;
  };
  // Some explicitly adopted libraries (ort) publish only prereleases.
  const version =
    ecosystem === "cargo"
      ? data.crate?.max_stable_version || data.crate?.max_version
      : data.version;
  require(typeof version === "string" && version.trim(), `No published release for ${name}`);
  return version;
}

type Metadata = {
  workspace_members: string[];
  packages: { id: string; name: string; version: string; source?: string | null }[];
  resolve: { nodes: { id: string; deps: { pkg: string }[] }[] };
};

export function cargoDirect(metadata: Metadata): Tuple[] {
  const members = new Set(metadata.workspace_members);
  const packages = new Map(metadata.packages.map((p) => [p.id, p]));
  const ids = new Set<string>();
  for (const node of metadata.resolve.nodes) {
    if (!members.has(node.id)) continue;
    for (const dep of node.deps) if (!members.has(dep.pkg)) ids.add(dep.pkg);
  }
  const result = new Set<string>();
  for (const id of ids) {
    const found = packages.get(id);
    require(found, `Unknown package id in cargo metadata: ${id}`);
    const source = found.source ?? null;
    require(source === null ||
      source === CRATES_IO, `Unsupported dependency registry/source for ${found.name}: ${source}`);
    // Include reviewed local patches such as Tantivy in upstream freshness checks.
    result.add(JSON.stringify(["cargo", found.name, found.version]));
  }
  return sorted(result);
}

export function cargoResolution(lock: string): Set<string> {
  const parsed = Bun.TOML.parse(readFileSync(lock, "utf8")) as {
    package?: { name: string; version: string; source?: string }[];
  };
  return new Set(
    (parsed.package ?? []).map((p) =>
      JSON.stringify([p.name, p.version, p.source ?? "workspace-or-patch"]),
    ),
  );
}

function bunLock(path: string): BunLock {
  return Bun.JSONC.parse(readFileSync(path, "utf8")) as BunLock;
}

type Manifest = Record<string, Record<string, string> | undefined>;

export function npmDirect(manifest: Manifest, lock: BunLock): Tuple[] {
  const names = new Set<string>();
  for (const kind of ["dependencies", "devDependencies", "optionalDependencies"]) {
    for (const name of Object.keys(manifest[kind] ?? {})) names.add(name);
  }
  const result = new Set<string>();
  for (const name of names) {
    const entry = lock.packages[name]?.[0];
    const text = typeof entry === "string" ? entry : "";
    const at = text.lastIndexOf("@");
    const pkg = at > 0 ? text.slice(0, at) : "";
    const version = at > 0 ? text.slice(at + 1) : "";
    require(pkg === name && version, `Unsupported npm lock entry: ${name}`);
    result.add(JSON.stringify(["npm", name, version]));
  }
  return sorted(result);
}

function npmResolution(lock: BunLock, project: string): Set<string> {
  return new Set(
    Object.entries(lock.packages).map(([name, entry]) => JSON.stringify([project, name, entry[0]])),
  );
}

const SKIPPED = new Set(["target", ".git", "__pycache__"]);

export function resolutions(
  reports: string,
  deps: { root?: string; run?: Runner; bunLock?: (path: string) => BunLock } = {},
): { direct: Tuple[]; changes: Changes } {
  const root = deps.root ?? ROOT;
  const exec = deps.run ?? run;
  const readLock = deps.bunLock ?? bunLock;
  const metadata = JSON.parse(
    exec(
      ["cargo", "metadata", "--locked", "--format-version", "1", "--all-features"],
      root,
      join(reports, "cargo-metadata.log"),
    ),
  ) as Metadata;
  const direct = new Set(cargoDirect(metadata).map((t) => JSON.stringify(t)));
  const currentCargo = cargoResolution(join(root, "Cargo.lock"));
  const currentNpm = new Set<string>();
  const newNpm = new Set<string>();
  for (const project of BUN_PROJECTS) {
    const current = readLock(join(root, project, "bun.lock"));
    const manifest = JSON.parse(
      readFileSync(join(root, project, "package.json"), "utf8"),
    ) as Manifest;
    for (const t of npmDirect(manifest, current)) direct.add(JSON.stringify(t));
    for (const key of npmResolution(current, project)) currentNpm.add(key);
  }
  // Resolve updates in a disposable copy; never update the candidate or run scripts.
  const scratch = mkdtempSync(join(tmpdir(), "cognigraph-dependencies-"));
  let newCargo: Set<string>;
  try {
    for (const name of ["Cargo.toml", "Cargo.lock"])
      copyFileSync(join(root, name), join(scratch, name));
    for (const name of ["crates", "vendor"]) {
      cpSync(join(root, name), join(scratch, name), {
        recursive: true,
        filter: (source) => !SKIPPED.has(basename(source)),
      });
    }
    exec(["cargo", "update"], scratch, join(reports, "cargo-resolution.log"));
    newCargo = cargoResolution(join(scratch, "Cargo.lock"));
    for (const project of BUN_PROJECTS) {
      const label = project.replaceAll("/", "-");
      const copy = join(scratch, project);
      mkdirSync(copy, { recursive: true });
      for (const name of ["package.json", "bun.lock"])
        copyFileSync(join(root, project, name), join(copy, name));
      exec(
        ["bun", "update", "--lockfile-only", "--ignore-scripts", "--no-cache"],
        copy,
        join(reports, `bun-resolution-${label}.log`),
      );
      for (const key of npmResolution(readLock(join(copy, "bun.lock")), project)) newNpm.add(key);
    }
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
  return {
    direct: sorted(direct),
    changes: {
      cargo: {
        removed: sorted(minus(currentCargo, newCargo)),
        added: sorted(minus(newCargo, currentCargo)),
      },
      npm: { removed: sorted(minus(currentNpm, newNpm)), added: sorted(minus(newNpm, currentNpm)) },
    },
  };
}

const FIELDS = ["ecosystem", "package", "current", "latest", "reason", "decision", "expires"];

function isoDate(text: string): boolean {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(text)) return false;
  const parsed = new Date(`${text}T00:00:00Z`);
  return !Number.isNaN(parsed.getTime()) && parsed.toISOString().slice(0, 10) === text;
}

export function exceptions(path: string, today: string): Record_[] {
  const records = JSON.parse(readFileSync(path, "utf8")) as unknown;
  require(Array.isArray(records), "Dependency exceptions must be a list");
  const seen = new Set<string>();
  for (const record of records as Record_[]) {
    const keys = Object.keys(record ?? {}).sort();
    require(keys.length === FIELDS.length &&
      [...FIELDS].sort().every((k, i) => keys[i] === k), "Invalid dependency exception fields");
    require(Object.values(record).every(
      (v) => typeof v === "string" && v.trim(),
    ), "Incomplete dependency exception");
    require(record.ecosystem === "cargo" ||
      record.ecosystem === "npm", "Unknown exception ecosystem");
    const expires = record.expires as string;
    require(isoDate(expires), `Invalid exception expiry date: ${expires}`);
    require(expires >= today, "Expired dependency exception");
    const key = JSON.stringify(["ecosystem", "package", "current", "latest"].map((k) => record[k]));
    require(!seen.has(key), "Duplicate dependency exception");
    seen.add(key);
  }
  return records as Record_[];
}

export function assess(
  direct: Tuple[],
  versions: Record<string, string | undefined>,
  changes: Changes,
  records: Record_[],
) {
  const pending: Record_[] = [];
  const reviewed: Record_[] = [];
  const used = new Set<number>();
  for (const [ecosystem, pkg, current] of [...direct].sort(compare)) {
    const newest = versions[`${ecosystem}:${pkg}`];
    if (current === newest) continue;
    const update = { ecosystem, package: pkg, current, latest: newest };
    const match = records.findIndex((r) =>
      Object.entries(update).every(([k, value]) => r[k] === value),
    );
    if (match < 0) {
      pending.push(update);
    } else {
      reviewed.push({ ...update, decision: records[match] });
      used.add(match);
    }
  }
  require(used.size === records.length, "Unused or stale dependency exception; review it");
  const drift = Object.values(changes).some(
    (change) => change.added.length || change.removed.length,
  );
  return {
    direct_updates: pending,
    reviewed_pins: reviewed,
    resolution_changes: changes,
    passed: pending.length === 0 && !drift,
  };
}

async function lookups(names: Tuple[], workers = 2) {
  const versions: Record<string, string> = {};
  const errors: Record_[] = [];
  const queue = [...names];
  async function worker() {
    for (let next = queue.shift(); next; next = queue.shift()) {
      const [ecosystem, pkg] = next as [string, string];
      try {
        versions[`${ecosystem}:${pkg}`] = await latest(ecosystem, pkg);
      } catch (error) {
        errors.push({ ecosystem, package: pkg, error: (error as Error).message });
      }
    }
  }
  await Promise.all(Array.from({ length: workers }, worker));
  errors.sort((a, b) =>
    compare(
      [a.ecosystem as string, a.package as string],
      [b.ecosystem as string, b.package as string],
    ),
  );
  return { versions, errors };
}

function manifests(dir: string): string[] {
  if (!existsSync(dir)) return [];
  return readdirSync(dir)
    .map((name) => join(dir, name, "Cargo.toml"))
    .filter((path) => existsSync(path))
    .sort();
}

function digest(path: string): string {
  return createHash("sha256").update(readFileSync(path)).digest("hex");
}

async function main() {
  const parent = join(ROOT, "target/ci/dependencies");
  mkdirSync(parent, { recursive: true });
  const reports = mkdtempSync(join(parent, "run-"));
  const inputs = [
    join(ROOT, "Cargo.toml"),
    join(ROOT, "Cargo.lock"),
    ...BUN_PROJECTS.flatMap((project) =>
      ["package.json", "bun.lock"].map((name) => join(ROOT, project, name)),
    ),
    join(ROOT, "scripts/policies/dependency-exceptions.json"),
    ...manifests(join(ROOT, "crates")),
    ...manifests(join(ROOT, "vendor")),
  ];
  const before = Object.fromEntries(inputs.map((path) => [relative(ROOT, path), digest(path)]));
  const summary: Record_ = { checked_at: new Date().toISOString(), inputs: before };
  try {
    const { direct, changes } = resolutions(reports);
    summary.resolution_changes = changes;
    const names = sorted(
      new Set(direct.map(([ecosystem, pkg]) => JSON.stringify([ecosystem, pkg]))),
    );
    const { versions, errors } = await lookups(names);
    summary.direct_inventory = direct.map(([ecosystem, pkg, current]) => ({
      ecosystem,
      package: pkg,
      current,
      latest: versions[`${ecosystem}:${pkg}`] ?? null,
    }));
    summary.registry_errors = errors;
    require(errors.length === 0, "Registry lookups failed; see the dependency report");
    const records = exceptions(
      join(ROOT, "scripts/policies/dependency-exceptions.json"),
      new Date().toISOString().slice(0, 10),
    );
    const result = assess(direct, versions, changes, records);
    Object.assign(summary, result);
    require(inputs.every(
      (path) => digest(path) === before[relative(ROOT, path)],
    ), "Candidate dependency inputs changed during freshness checks");
    for (const row of result.direct_updates) {
      console.log(`UPDATE ${row.ecosystem} ${row.package}: ${row.current} -> ${row.latest}`);
    }
    for (const [name, change] of Object.entries(changes)) {
      console.log(
        `${name} resolution: ${change.removed.length} removed, ${change.added.length} added identities`,
      );
    }
    require(result.passed, "Dependency freshness blocks integration; update and requalify");
    console.log(
      `PASS: ${direct.length} direct dependency identities are current or explicitly reviewed`,
    );
  } catch (error) {
    Object.assign(summary, { passed: false, error: (error as Error).message });
    throw error;
  } finally {
    writeFileSync(join(reports, "summary.json"), `${JSON.stringify(summary, null, 2)}\n`);
    console.log(`Dependency report: ${reports}`);
  }
}

if (import.meta.main) {
  try {
    await main();
  } catch (error) {
    console.error(`Dependency gate failed: ${(error as Error).message}`);
    process.exit(1);
  }
}
