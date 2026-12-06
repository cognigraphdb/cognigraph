/**
 * Comparison of CogniGraph container images under concurrent load.
 *
 * Starts each image as the packaged check does (read-only root, no capabilities,
 * a private volume), drives the same fixed work at it over HTTP, and reads what
 * the server process itself used from /proc through a helper container, so the
 * figures do not depend on how fast this client is:
 *
 * - wall seconds per phase (client included, so only a coarse signal);
 * - server CPU seconds per phase (user plus system, PID 1 and its threads);
 * - resident memory after the run and its peak.
 *
 * Images run in alternating rounds. The report holds medians and ranges and no
 * passwords, tokens or document text. It answers "does one build cost clearly
 * more than another for the same work", not "how fast is the product".
 *
 *     bun docs/verification/harnesses/runtime-build-comparison.ts \
 *         --rounds 5 --output target/runtime-comparison.json IMAGE [IMAGE ...]
 *
 * The work is seeded as the earlier Python harness seeded it (CPython's
 * generator), so every request it sends is the same, byte for byte.
 */
import { randomBytes } from "node:crypto";
import { mkdirSync, writeFileSync } from "node:fs";
import { machine, type } from "node:os";
import { dirname } from "node:path";
import { docker, HELPER } from "../../../scripts/lib/docker";
import { dumps, type Json, PyFloat, pyRound } from "../../../scripts/lib/pyjson";
import { PyRandom } from "../../../scripts/lib/pyrandom";

// The digest-pinned busybox helper is the packaged checks' own.
export { HELPER };

const DESCRIPTION = "Comparison of CogniGraph container images under concurrent load.";

export const WORDS = Array.from({ length: 400 }, (_, n) => `w${String(n).padStart(3, "0")}`);
export const WRITERS = 8;
export const WRITES_EACH = 500;
export const READERS = 16;
export const POINT_READS_EACH = 500;
export const QUERIES_EACH = 150;
export const SEARCHES_EACH = 150;
export const SCRIPTERS = 8;
export const SCRIPTS_EACH = 100;
export const DOCUMENTS = WRITERS * WRITES_EACH;
// Allocation-heavy on the Lua side, then one query through the host binding.
export const SCRIPT = `
local parts = {}
for i = 1, 2000 do parts[i] = string.format("%05d-%s", (i * 7919) % 2000, "x") end
table.sort(parts)
local rows = graph.query("FOR d IN bench FILTER d.n >= @floor SORT d.n LIMIT 20 RETURN d.n", {floor = FLOOR})
return {#table.concat(parts, ","), #rows}
`;

const READY_DEADLINE_MS = 120_000;
const READY_POLL_MS = 300;

export type Call = { method: string; path: string; body?: Json };
type Phase = "write" | "point_read" | "cgql" | "text_search" | "lua";

/** Each client's requests, drawn from its own seed. */
export const WORK: Record<Phase, (index: number) => Iterable<Call>> = {
  *write(index) {
    const generator = new PyRandom(index);
    for (let n = 0; n < WRITES_EACH; n++) {
      yield {
        method: "POST",
        path: "/api/documents",
        body: {
          collection: "bench",
          _key: `k${index}-${n}`,
          n: index * WRITES_EACH + n,
          text: generator.choices(WORDS, 120).join(" "),
        },
      };
    }
  },
  *point_read(index) {
    const generator = new PyRandom(100 + index);
    for (let i = 0; i < POINT_READS_EACH; i++) {
      const key = `k${generator.randrange(WRITERS)}-${generator.randrange(WRITES_EACH)}`;
      yield { method: "GET", path: `/api/documents/bench/${key}` };
    }
  },
  *cgql(index) {
    const generator = new PyRandom(200 + index);
    for (let i = 0; i < QUERIES_EACH; i++) {
      yield {
        method: "POST",
        path: "/api/search/query",
        body: {
          query: "FOR d IN bench FILTER d.n >= @floor SORT d.n DESC LIMIT 50 RETURN d",
          bind_vars: { floor: generator.randrange(DOCUMENTS) },
        },
      };
    }
  },
  *text_search(index) {
    const generator = new PyRandom(300 + index);
    for (let i = 0; i < SEARCHES_EACH; i++) {
      yield {
        method: "POST",
        path: "/api/search/text",
        body: {
          collection: "bench",
          query: generator.choices(WORDS, 3).join(" "),
          fields: ["text"],
          limit: 20,
        },
      };
    }
  },
  *lua(index) {
    const generator = new PyRandom(400 + index);
    for (let i = 0; i < SCRIPTS_EACH; i++) {
      yield {
        method: "POST",
        path: "/api/lua/execute",
        body: { script: SCRIPT.replaceAll("FLOOR", String(generator.randrange(DOCUMENTS))) },
      };
    }
  },
};

export const PHASES: [Phase, number][] = [
  ["write", WRITERS],
  ["point_read", READERS],
  ["cgql", READERS],
  ["text_search", READERS],
  ["lua", SCRIPTERS],
];

export class Client {
  constructor(
    readonly port: number,
    readonly token?: string,
    readonly timeout = 120_000,
  ) {}

  async call(method: string, path: string, body?: Json): Promise<Json> {
    const headers: Record<string, string> = { "Content-Type": "application/json" };
    if (this.token) headers.Authorization = `Bearer ${this.token}`;
    const response = await fetch(`http://127.0.0.1:${this.port}${path}`, {
      method,
      headers,
      body: body === undefined ? undefined : dumps(body, { ensureAscii: true }),
      redirect: "manual",
      signal: AbortSignal.timeout(this.timeout),
    });
    const data = await response.text();
    if (response.status >= 300) throw new Error(`${method} ${path}: HTTP ${response.status}`);
    return data ? JSON.parse(data) : null;
  }
}

/** CPU seconds and memory (kB) from `/proc/1/stat`, `---` and `/proc/1/status`. */
export function parseUsage(text: string): { cpu: number; memory: Record<string, number> } {
  const parts = text.split("---");
  if (parts.length !== 2) throw new Error(`expected stat and status, got ${parts.length} parts`);
  const [stat, status] = parts as [string, string];
  // After the command name, which may hold spaces and parentheses: field 3 onwards.
  const fields = stat
    .slice(stat.lastIndexOf(")") + 1)
    .trim()
    .split(/\s+/);
  const ticks =
    Number.parseInt(fields[11] as string, 10) + Number.parseInt(fields[12] as string, 10);
  if (!Number.isInteger(ticks)) throw new Error("unreadable /proc/1/stat");
  const memory: Record<string, number> = {};
  for (const line of status.split("\n")) {
    if (line.startsWith("VmRSS") || line.startsWith("VmHWM"))
      memory[line.split(":")[0] as string] = Number.parseInt(
        line.trim().split(/\s+/)[1] as string,
        10,
      );
  }
  return { cpu: ticks / 100, memory }; // USER_HZ is 100 on Linux
}

/** The server's usage (PID 1 of the container), read by the helper in its PID namespace. */
export function processUsage(container: string) {
  return parseUsage(
    docker.output(
      "docker",
      "run",
      "--rm",
      `--pid=container:${container}`,
      HELPER,
      "sh",
      "-c",
      "cat /proc/1/stat; echo ---; cat /proc/1/status",
    ),
  );
}

/** The host port from `docker port` output: the last colon field. */
export function parsePort(text: string): number {
  const last = text.split(":").at(-1) as string;
  if (!/^\d+$/.test(last.trim())) throw new Error(`no port in ${JSON.stringify(text)}`);
  return Number(last);
}

/** Runs `clients` workers at once; the first failure is raised once all have finished. */
export async function fanOut(
  clients: number,
  work: (index: number) => Promise<void>,
): Promise<number> {
  const errors: unknown[] = [];
  const started = performance.now();
  await Promise.all(
    Array.from({ length: clients }, async (_, index) => {
      try {
        await work(index);
      } catch (error) {
        errors.push(error);
      }
    }),
  );
  if (errors.length) throw errors[0];
  return (performance.now() - started) / 1000;
}

export function createArgs(
  image: string,
  platform: string | undefined,
  secrets: { password: string; jwtSecret: string; name: string },
): string[] {
  const create = [
    "docker",
    "create",
    "--read-only",
    "--cap-drop=ALL",
    "--mount",
    "type=volume,target=/data",
    "--security-opt=no-new-privileges",
    "--publish",
    "127.0.0.1::3000",
    "--name",
    secrets.name,
    "--env",
    "COGNIGRAPH_AUTH_ENABLED=true",
    "--env",
    `COGNIGRAPH_ADMIN_PASSWORD=${secrets.password}`,
    "--env",
    `COGNIGRAPH_JWT_SECRET=${secrets.jwtSecret}`,
    "--env",
    "COGNIGRAPH_EMBEDDING_PROVIDER=none",
  ];
  if (platform) create.push("--platform", platform);
  return [...create, image];
}

const urlsafe = (bytes: number) => randomBytes(bytes).toString("base64url");

/** One round of one image: the phase timings, CPU and memory. */
export async function measure(
  image: string,
  platform: string | undefined,
  options: { deadline?: number; poll?: number } = {},
): Promise<Record<string, number>> {
  const secrets = {
    password: urlsafe(24),
    jwtSecret: urlsafe(32),
    name: `cognigraph-qa-compare-${randomBytes(4).toString("hex")}`,
  };
  const container = docker.output(...createArgs(image, platform, secrets));
  try {
    docker.output("docker", "start", container);
    const port = parsePort(docker.output("docker", "port", container, "3000/tcp"));
    const deadline = Date.now() + (options.deadline ?? READY_DEADLINE_MS);
    while (true) {
      try {
        await new Client(port).call("GET", "/health");
        break;
      } catch (error) {
        if (Date.now() > deadline) throw error;
        await docker.sleep(options.poll ?? READY_POLL_MS);
      }
    }
    const token = (
      await new Client(port).call("POST", "/api/auth/login", {
        username: "admin",
        password: secrets.password,
      })
    ).token as string;
    await new Client(port, token).call("POST", "/api/collections", {
      name: "bench",
      type: "document",
    });
    const drive = async (phase: Phase, index: number) => {
      const client = new Client(port, token);
      for (const call of WORK[phase](index)) await client.call(call.method, call.path, call.body);
    };

    const result: Record<string, number> = {};
    let memory: Record<string, number> = {};
    for (const [name, clients] of PHASES) {
      if (name === "text_search") await drive("text_search", 999); // the one index build stays outside the timed phase
      const before = processUsage(container).cpu;
      const wall = await fanOut(clients, (index) => drive(name, index));
      const after = processUsage(container);
      memory = after.memory;
      result[`${name}_wall_s`] = wall;
      result[`${name}_cpu_s`] = after.cpu - before;
    }
    result.rss_mib = (memory.VmRSS as number) / 1024;
    result.peak_rss_mib = (memory.VmHWM as number) / 1024;
    return result;
  } finally {
    docker.quiet(["docker", "rm", "--force", "--volumes", container]);
  }
}

/** statistics.median: the middle value, or the mean of the two middle values. */
function median(values: number[]): number {
  const sorted = [...values].sort((a, b) => a - b);
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2
    ? (sorted[middle] as number)
    : ((sorted[middle - 1] as number) + (sorted[middle] as number)) / 2;
}

export function summarize(
  rows: Record<string, number>[],
): Record<string, { median: number; min: number; max: number }> {
  const summary: Record<string, { median: number; min: number; max: number }> = {};
  for (const key of Object.keys(rows[0] as Record<string, number>)) {
    const values = rows.map((row) => row[key] as number);
    summary[key] = {
      median: pyRound(median(values), 3),
      min: pyRound(Math.min(...values), 3),
      max: pyRound(Math.max(...values), 3),
    };
  }
  return summary;
}

/** platform.machine() and platform.system(). */
export function hostInfo(system = type(), arch = machine()): { machine: string; system: string } {
  return { machine: arch, system: system === "Windows_NT" ? "Windows" : system };
}

export type Args = { rounds: number; platform?: string; output?: string; images: string[] };

export async function run(
  args: Args,
  deps: {
    measure?: typeof measure;
    host?: () => { machine: string; system: string };
    print?: (line: string) => void;
  } = {},
): Promise<void> {
  const once = deps.measure ?? measure;
  const print = deps.print ?? ((line: string) => console.log(line));
  const rounds = new Map<string, Record<string, number>[]>(args.images.map((image) => [image, []]));
  for (let number = 0; number < args.rounds; number++) {
    for (const image of args.images) {
      (rounds.get(image) as Record<string, number>[]).push(await once(image, args.platform));
      print(`round ${number + 1}/${args.rounds} ${image}: done`);
    }
  }
  const report: Json = {
    host: {
      ...(deps.host ?? hostInfo)(),
      docker: docker.output("docker", "version", "--format", "{{.Server.Version}}"),
      image_platform: args.platform || "host default",
    },
    work: {
      documents: DOCUMENTS,
      writers: WRITERS,
      readers: READERS,
      point_reads: READERS * POINT_READS_EACH,
      cgql_queries: READERS * QUERIES_EACH,
      text_searches: READERS * SEARCHES_EACH,
      lua_scripts: SCRIPTERS * SCRIPTS_EACH,
      rounds: args.rounds,
    },
    images: {},
  };
  for (const [image, rows] of rounds) {
    const id = docker.output("docker", "image", "inspect", "--format", "{{.Id}}", image);
    const summary = summarize(rows);
    // Every figure is a float in the report, as Python wrote it (1.0, not 1).
    const floats = Object.fromEntries(
      Object.entries(summary).map(([key, value]) => [
        key,
        {
          median: new PyFloat(value.median),
          min: new PyFloat(value.min),
          max: new PyFloat(value.max),
        },
      ]),
    );
    report.images[image] = { id, summary: floats };
    print(`\n${image} (${id.slice(7, 19)})`);
    for (const [key, value] of Object.entries(summary)) {
      print(
        `  ${key.padEnd(22)} median ${value.median.toFixed(3).padStart(9)}   range ${value.min.toFixed(3)} to ${value.max.toFixed(3)}`,
      );
    }
  }
  if (args.output) {
    mkdirSync(dirname(args.output), { recursive: true });
    writeFileSync(args.output, `${dumps(report, { indent: 2, ensureAscii: true })}\n`);
  }
}

const USAGE =
  "usage: bun runtime-build-comparison.ts [-h] [--rounds ROUNDS] [--platform PLATFORM] [--output OUTPUT] images [images ...]";

function usage(message: string): never {
  console.error(USAGE);
  console.error(`error: ${message}`);
  process.exit(2);
}

/** argparse's behaviour for these options: exit status 2 and messages of the same shape. */
export function parseArgs(argv: string[]): Args {
  const args: Args = { rounds: 5, images: [] };
  for (let i = 0; i < argv.length; i++) {
    const item = argv[i] as string;
    if (item === "-h" || item === "--help") {
      console.log(`${USAGE}\n\n${DESCRIPTION}`);
      process.exit(0);
    }
    if (!item.startsWith("-")) {
      args.images.push(item);
      continue;
    }
    const [flag, inline] = item.split(/=(.*)/s, 2) as [string, string | undefined];
    if (!["--rounds", "--platform", "--output"].includes(flag))
      usage(`unrecognized arguments: ${item}`);
    let value = inline;
    if (value === undefined) {
      value = argv[i + 1];
      if (value === undefined) usage(`argument ${flag}: expected one argument`);
      i++;
    }
    if (flag === "--rounds") {
      if (!/^\s*[+-]?\d+\s*$/.test(value))
        usage(`argument --rounds: invalid int value: '${value}'`);
      args.rounds = Number(value);
      // Python crashed after the work on no rounds; refuse before any is done.
      if (args.rounds < 1) usage("argument --rounds: must be at least 1");
    } else if (flag === "--platform") args.platform = value;
    else args.output = value;
  }
  if (!args.images.length) usage("the following arguments are required: images");
  return args;
}

if (import.meta.main) {
  await run(parseArgs(process.argv.slice(2)));
}
