// Load tests of memory and CPU: runs each load against a release server that
// it starts itself on a store of its own, and writes what it measured.
//
// The server is ended when it holds more than the ceiling, and the whole run
// when it takes too long, so a test cannot fill the machine. Run it on a
// machine that does nothing else. It is no part of the checks.
//
// Usage: bun scripts/load-test.ts --binary PATH --mode resident|paged --output NEW.json
//   [--loads NAME,…] [--seconds 8] [--mixed-minutes 0] [--ceiling-mib 8192]
//   [--limit-minutes 60] [--set NAME=VALUE …]
import { existsSync, mkdtempSync, rmSync, statSync, writeFileSync } from "node:fs";
import { cpus, loadavg, release, tmpdir, totalmem } from "node:os";
import { join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { type Call, type Counted, type Measured, measure, type Server } from "./lib/load";
import { COUNTER_KEYS, type Load, LOADS, MIXED, PEOPLE, TEXT_BYTES, TEXTS } from "./lib/load-cases";
import type { Job } from "./lib/load-worker";
import { http, login, strictEnv, withServer } from "./lib/probe";

const MIB = 2 ** 20;

export function options(args: string[]) {
  const { values } = parseArgs({
    args,
    options: {
      binary: { type: "string" },
      mode: { type: "string", default: "resident" },
      output: { type: "string" },
      loads: { type: "string", default: "" },
      seconds: { type: "string", default: "8" },
      "mixed-minutes": { type: "string", default: "0" },
      "ceiling-mib": { type: "string", default: "8192" },
      "limit-minutes": { type: "string", default: "60" },
      set: { type: "string", multiple: true, default: [] },
    },
  });
  const number = (name: "seconds" | "mixed-minutes" | "ceiling-mib" | "limit-minutes") => {
    const value = Number(values[name]);
    if (!(value >= 0)) throw new Error(`--${name} needs a number`);
    return value;
  };
  if (!values.binary || !values.output) throw new Error("--binary and --output are needed");
  if (!["resident", "paged"].includes(values.mode)) throw new Error("--mode: resident or paged");
  const names = values.loads.split(",").filter(Boolean);
  const unknown = names.filter((name) => !LOADS.some((load) => load.name === name));
  if (unknown.length > 0) throw new Error(`No such load: ${unknown.join(", ")}`);
  const mixed = number("mixed-minutes");
  return {
    binary: resolve(values.binary),
    mode: values.mode,
    output: values.output,
    // Only the mixed load when it is all that was asked for.
    loads: LOADS.filter(({ name }) => (names.length > 0 ? names.includes(name) : mixed === 0)),
    seconds: number("seconds"),
    mixed,
    ceiling: number("ceiling-mib") * MIB,
    limit: number("limit-minutes") * 60_000,
    set: Object.fromEntries(
      values.set.map((one) => {
        const [name, ...value] = one.split("=");
        return [name as string, value.join("=")];
      }),
    ),
  };
}

/** The server that is running. It must not outlive this script. */
let server: number | undefined;

type Post = (path: string, body: unknown) => Promise<unknown>;

/** Returns how long the documents are as JSON. */
async function insertAll(
  post: Post,
  collection: string,
  count: number,
  doc: (n: number) => object,
): Promise<number> {
  let bytes = 0;
  const prefix = collection[0];
  // The body of a request may have 2 MB.
  const size = JSON.stringify(doc(0)).length > 10_000 ? 20 : 2_000;
  for (let from = 0; from < count; from += size) {
    const ops = Array.from({ length: Math.min(size, count - from) }, (_, index) => ({
      op: "upsert",
      collection,
      doc: { _key: `${prefix}${from + index}`, ...doc(from + index) },
    }));
    bytes += JSON.stringify(ops.map((op) => op.doc)).length;
    await post("/api/batch", { ops });
  }
  return bytes;
}

async function seed(post: Post): Promise<number> {
  let bytes = 0;
  await post("/api/collections/people/indexes", { fields: ["city"], unique: false });
  bytes += await insertAll(post, "people", PEOPLE, (n) => ({
    name: `Person ${(n * 7919) % PEOPLE}`,
    city: n % 1000,
    age: n % 90,
    note: "A short text that every one of these documents has.",
  }));
  bytes += await insertAll(post, "texts", TEXTS, (n) => ({
    body: `${n} `.padEnd(TEXT_BYTES, "text "),
  }));
  bytes += await insertAll(post, "counters", COUNTER_KEYS.many, () => ({ n: 0 }));
  bytes += await insertAll(post, "events", 1, () => ({ at: 0 }));
  return bytes;
}

/** The largest n up to `most` that is still answered, by halving. */
async function largest({ url, token }: Server, { call, most }: NonNullable<Load["fit"]>) {
  let refusal = "";
  const answers = async ({ path, body }: Call) => {
    const response = await fetch(url + path, {
      method: "POST",
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` },
      body: JSON.stringify(body),
    });
    const text = await response.text();
    if (response.status !== 200) refusal = text.slice(0, 300);
    if (response.status !== 200 && !text.includes("memory")) {
      throw new Error(`${path} answered ${response.status}: ${refusal}`);
    }
    return response.status === 200;
  };
  let [good, bad] = [0, most + 1];
  while (bad - good > Math.max(1, good / 100)) {
    const n = Math.floor((good + bad) / 2);
    if (await answers(call(n))) good = n;
    else bad = n;
  }
  if (good === 0) throw new Error(`No size of this load is answered: ${refusal}`);
  return good;
}

/** Workers for the clients, the first of them for the probes. */
const WORKERS = 5;

function startClients(server: Server, load: string, n: number, until: number) {
  const workers = Array.from({ length: WORKERS }, (_, part) => {
    const worker = new Worker(new URL("./lib/load-worker.ts", import.meta.url).href);
    const counted = new Promise<Counted>((resolve, reject) => {
      worker.onmessage = ({ data }: MessageEvent<Counted>) => {
        resolve(data);
        worker.terminate();
      };
      worker.onerror = (event) => reject(new Error(event.message));
    });
    const job: Job = { server, load, n, part, parts: WORKERS, until };
    worker.postMessage(job);
    return { worker, counted };
  });
  return {
    counted: Promise.all(workers.map(({ counted }) => counted)),
    stop: () => workers.forEach(({ worker }) => worker.postMessage("stop")),
  };
}

interface Outcome extends Measured {
  load: string;
  question: string;
  /** Increments that were answered and those that the documents hold. */
  counted?: { answered: number; stored: number };
  /** The size of the largest calls that are answered. */
  n?: number;
  /** Peak less the memory before the load, as a share of slots times budget. */
  ofBound?: number;
}

async function runLoad(
  load: Load,
  seconds: number,
  given: ReturnType<typeof options>,
  config: Record<string, string>,
  directory: string,
): Promise<Outcome> {
  let outcome: Outcome | undefined;
  const settings: Record<string, string> = { ...config, ...load.config, ...given.set };
  const run = withServer(
    given.binary,
    directory,
    settings,
    strictEnv(),
    async (url, pid) => {
      server = pid;
      const token = await login(url);
      const total = async () => {
        const query = "FOR c IN counters COLLECT AGGREGATE s = SUM(c.n) RETURN s";
        return (await http(url, "/api/search/query", { query }, token)).results[0] as number;
      };
      const n = load.fit ? Math.floor((await largest({ url, token }, load.fit)) * 0.98) : 0;
      const before = await total();
      const measured = await measure({
        pid,
        clients: (until) => startClients({ url, token }, load.name, n, until),
        seconds,
        ceiling: given.ceiling,
        settle: Math.min(15, Math.max(3, seconds)),
      });
      outcome = { load: load.name, question: load.question, ...measured };
      if (load.fit) {
        outcome.n = n;
        const { peak, before: idle } = measured.memory;
        const { COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES: slots } = settings;
        const { COGNIGRAPH_CGQL_MAX_MEMORY_BYTES: budget } = settings;
        outcome.ofBound = (peak - idle) / (Number(slots) * Number(budget));
      }
      const counts = Object.entries(measured.kinds).filter(([kind]) => kind.startsWith("count up"));
      if (counts.length > 0 && measured.stoppedAt === undefined) {
        const answered = counts.reduce((sum, [, { answers }]) => sum + (answers["200"] ?? 0), 0);
        outcome.counted = { answered, stored: (await total()) - before };
      }
    },
    { attempts: 600 },
  );
  try {
    await run;
  } catch (error) {
    // The server that was ended at the ceiling does not stop as asked.
    if (outcome?.stoppedAt === undefined) throw error;
  } finally {
    server = undefined;
  }
  return outcome as Outcome;
}

const mib = (bytes: number) => `${Math.round(bytes / MIB)}`.padStart(6);
const ms = (value: number) => value.toFixed(value < 10 ? 2 : 0).padStart(7);

function print(outcome: Outcome) {
  const { memory, cpu, counted, ofBound, stoppedAt } = outcome;
  console.log(`\n${outcome.load}: ${outcome.question}`);
  if (stoppedAt !== undefined) console.log(`  ENDED at the ceiling, ${mib(stoppedAt)} MiB`);
  console.log(
    `  memory MiB: before ${mib(memory.before)}  peak ${mib(memory.peak)}  after ${mib(memory.after)}` +
      `  settled ${mib(memory.settled)}${ofBound === undefined ? "" : `  ${(ofBound * 100).toFixed(0)} % of slots x budget`}` +
      `\n  CPU threads: ${cpu.mean.toFixed(1)} on average, ${cpu.most.toFixed(1)} at most`,
  );
  if (counted) console.log(`  counted up: ${counted.answered} answered, ${counted.stored} stored`);
  for (const [kind, one] of Object.entries(outcome.kinds)) {
    console.log(
      `  ${kind.padEnd(26)} ${one.perSecond.toFixed(0).padStart(7)}/s  ms p50 ${ms(one.p50)} p95 ${ms(one.p95)}` +
        ` p99 ${ms(one.p99)} max ${ms(one.max)}  ${JSON.stringify(one.answers)}`,
    );
  }
}

async function main() {
  const given = options(process.argv.slice(2));
  if (existsSync(given.output)) throw new Error(`${given.output} exists already`);
  const directory = mkdtempSync(join(tmpdir(), "cg-load-"));
  const config: Record<string, string> = {
    COGNIGRAPH_NATIVE_PATH: join(directory, "store.redb"),
    COGNIGRAPH_STORAGE_MODE: given.mode,
    COGNIGRAPH_VECTOR_MODE: given.mode === "paged" ? "sidecar" : "embedded",
    RUST_LOG: "off",
  };
  const giveUp = (reason: string) => {
    if (server !== undefined) process.kill(server, "SIGKILL");
    rmSync(directory, { recursive: true, force: true });
    console.error(reason);
    process.exit(1);
  };
  const overtime = setTimeout(() => giveUp("The run took longer than its limit"), given.limit);
  process.on("SIGINT", () => giveUp("Interrupted"));
  process.on("SIGTERM", () => giveUp("Interrupted"));
  const outcomes: Outcome[] = [];
  const busyBefore = loadavg()[0];
  let health: unknown;
  const seeded = { json: 0, file: 0 };
  const save = () =>
    writeFileSync(
      given.output,
      `${JSON.stringify(
        {
          date: new Date().toISOString(),
          machine: { cpu: cpus()[0]?.model, threads: cpus().length, memory: totalmem() },
          // Of the minute before: far above 1, something else was running.
          busyBefore,
          system: `${process.platform} ${release()} ${process.arch}`,
          server: health,
          mode: given.mode,
          settings: given.set,
          ceiling: given.ceiling,
          seeded,
          outcomes,
        },
        null,
        2,
      )}\n`,
    );
  try {
    await withServer(given.binary, directory, config, strictEnv(), async (url, pid) => {
      server = pid;
      health = await http(url, "/health");
      const token = await login(url);
      seeded.json = await seed((path, body) => http(url, path, body, token));
    });
    server = undefined;
    seeded.file = statSync(config.COGNIGRAPH_NATIVE_PATH as string).size;
    console.log(`Seeded ${mib(seeded.json)} MiB of JSON, ${mib(seeded.file)} MiB on disk`);
    for (const load of given.loads) {
      outcomes.push(await runLoad(load, given.seconds, given, config, directory));
      print(outcomes.at(-1) as Outcome);
      save();
    }
    if (given.mixed > 0) {
      outcomes.push(await runLoad(MIXED, given.mixed * 60, given, config, directory));
      print(outcomes.at(-1) as Outcome);
      save();
    }
  } finally {
    clearTimeout(overtime);
    rmSync(directory, { recursive: true, force: true });
  }
}

if (import.meta.main) await main();
