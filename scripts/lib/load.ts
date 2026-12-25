// Runs many clients against a server and measures it: latencies, answers,
// memory and CPU, with a ceiling at which the server is ended. The clients run
// in workers, so that a busy client does not make the server look slow.
import { processUse, type Use } from "./process-use";

/** Counts times without keeping each one: 16 buckets to a doubling, so a
 * percentile is at most 4.5 % too high. */
export class Times {
  readonly buckets = new Float64Array(640);
  count = 0;
  max = 0;

  /** Add what another one counted, also one that came from a worker. */
  merge(other: Pick<Times, "buckets" | "count" | "max">) {
    this.buckets.forEach((_, at) => {
      this.buckets[at] = (this.buckets[at] as number) + (other.buckets[at] as number);
    });
    this.count += other.count;
    this.max = Math.max(this.max, other.max);
  }

  add(ms: number) {
    const bucket = Math.ceil(Math.log2(Math.max(ms, 0.001) * 1000) * 16);
    const at = Math.min(bucket, this.buckets.length - 1);
    this.buckets[at] = (this.buckets[at] as number) + 1;
    this.count++;
    this.max = Math.max(this.max, ms);
  }

  /** The time that this share of all was not above. */
  at(share: number): number {
    let left = Math.ceil(this.count * share);
    for (let bucket = 0; bucket < this.buckets.length; bucket++) {
      left -= this.buckets[bucket] as number;
      if (left <= 0) return Math.min(2 ** (bucket / 16) / 1000, this.max);
    }
    return this.max;
  }
}

export interface Call {
  kind: string;
  path: string;
  method?: string;
  body?: unknown;
  /** Give up after this many milliseconds, as a client that goes away. */
  leaveAfter?: number;
}

export interface Clients {
  count: number;
  next: () => Call;
  /** Wait between two calls of one client, in milliseconds. */
  pause?: number;
  /** They measure what others notice of the load, and get a worker of their
   * own. */
  isProbe?: boolean;
}

/** What the clients of one worker counted, by kind of call. */
export type Counted = Map<
  string,
  { times: Pick<Times, "buckets" | "count" | "max">; answers: Map<string, number> }
>;

export interface Answers {
  calls: number;
  perSecond: number;
  /** Milliseconds. */
  p50: number;
  p95: number;
  p99: number;
  max: number;
  /** How often each status came, with the code of an error. */
  answers: Record<string, number>;
}

export interface Measured {
  seconds: number;
  /** Set when the server was ended at the ceiling. */
  stoppedAt?: number;
  kinds: Record<string, Answers>;
  memory: { before: number; peak: number; peakResident: number; after: number; settled: number };
  /** Threads' worth of CPU, on average and in the busiest second. */
  cpu: { mean: number; most: number };
  /** Memory held, sampled through the load at even distances. */
  held: number[];
}

export interface Run {
  pid: number;
  /** Starts the clients, which end at a time of `Date.now()` or when `stop`
   * is called. */
  clients: (until: number) => { counted: Promise<Counted[]>; stop: () => void };
  seconds: number;
  /** Bytes the server may hold before it is ended. */
  ceiling: number;
  /** How long to wait before the settled memory is read. */
  settle: number;
}

const SAMPLE_MS = 100;
/** Samples of memory kept for the record. */
const KEPT = 60;

/** Runs the clients until the time of `Date.now()` or until `isStopped`. */
export async function runClients(
  server: Server,
  clients: Clients[],
  until: number,
  isStopped = () => false,
): Promise<Counted> {
  const kinds = new Map<string, { times: Times; answers: Map<string, number> }>();
  const client = async ({ next, pause }: Clients) => {
    while (Date.now() < until && !isStopped()) {
      const call = next();
      const started = performance.now();
      const answer = await send(server, call);
      let kind = kinds.get(call.kind);
      if (!kind) kinds.set(call.kind, (kind = { times: new Times(), answers: new Map() }));
      kind.times.add(performance.now() - started);
      kind.answers.set(answer, (kind.answers.get(answer) ?? 0) + 1);
      const wait = answer === LOST ? 100 : pause;
      if (wait) await Bun.sleep(wait);
    }
  };
  await Promise.all(clients.flatMap((one) => Array.from({ length: one.count }, () => client(one))));
  return kinds;
}

/** The clients of one of `parts` workers. The probes have the first one for
 * themselves. */
export function partOf(clients: Clients[], part: number, parts: number): Clients[] {
  if (part === 0) return clients.filter(({ isProbe }) => isProbe);
  let turn = 0;
  return clients
    .filter(({ isProbe }) => !isProbe)
    .map((one) => {
      let count = 0;
      for (let index = 0; index < one.count; index++) {
        if (turn++ % (parts - 1) === part - 1) count++;
      }
      return { ...one, count };
    });
}

function together(all: Counted[]) {
  const kinds = new Map<string, { times: Times; answers: Map<string, number> }>();
  for (const [name, { times, answers }] of all.flatMap((one) => [...one])) {
    let kind = kinds.get(name);
    if (!kind) kinds.set(name, (kind = { times: new Times(), answers: new Map() }));
    kind.times.merge(times);
    for (const [answer, count] of answers) {
      kind.answers.set(answer, (kind.answers.get(answer) ?? 0) + count);
    }
  }
  return kinds;
}

export async function measure(run: Run): Promise<Measured> {
  const before = processUse(run.pid);
  const begun = performance.now();
  let ended: number | undefined;
  const clients = run.clients(Date.now() + run.seconds * 1000);

  const samples: { at: number; use: Use }[] = [{ at: begun, use: before }];
  let isOver = false;
  const watch = async () => {
    while (!isOver) {
      await Bun.sleep(SAMPLE_MS);
      let use: Use;
      try {
        use = processUse(run.pid);
      } catch {
        ended ??= samples.at(-1)?.use.held ?? 0;
        clients.stop();
        return;
      }
      samples.push({ at: performance.now(), use });
      if (use.held > run.ceiling) {
        ended = use.held;
        process.kill(run.pid, "SIGKILL");
        clients.stop();
        return;
      }
    }
  };
  const watching = watch();
  const kinds = together(await clients.counted);
  const seconds = (performance.now() - begun) / 1000;
  const after = samples.at(-1)?.use as Use;
  if (ended === undefined) await Bun.sleep(run.settle * 1000);
  isOver = true;
  await watching;
  const settled = samples.at(-1)?.use as Use;
  const during = samples.filter(({ at }) => at <= begun + seconds * 1000);
  return {
    seconds,
    ...(ended === undefined ? {} : { stoppedAt: ended }),
    kinds: Object.fromEntries(
      [...kinds].sort().map(([kind, { times, answers }]) => [
        kind,
        {
          calls: times.count,
          perSecond: times.count / seconds,
          p50: times.at(0.5),
          p95: times.at(0.95),
          p99: times.at(0.99),
          max: times.max,
          answers: Object.fromEntries([...answers].sort()),
        },
      ]),
    ),
    memory: {
      before: before.held,
      // The system's own count sees what falls between two samples, but it is
      // the most since the start of the process.
      peak: Math.max(
        ...during.map(({ use }) => use.held),
        (after.peak ?? 0) > (before.peak ?? 0) ? (after.peak ?? 0) : 0,
      ),
      peakResident: Math.max(...during.map(({ use }) => use.resident)),
      after: after.held,
      settled: settled.held,
    },
    cpu: cpuUse(during.map(({ at, use }) => ({ at, cpu: use.cpu }))),
    held: spread(
      during.map(({ use }) => use.held),
      KEPT,
    ),
  };
}

export interface Server {
  url: string;
  token: string;
}

const LOST = "connection lost";

/** Sends one call and names its answer: `200`, `422 lua_limit_exceeded`. */
async function send(server: Server, call: Call): Promise<string> {
  try {
    const response = await fetch(server.url + call.path, {
      method: call.method ?? (call.body === undefined ? "GET" : "POST"),
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${server.token}` },
      ...(call.body === undefined ? {} : { body: JSON.stringify(call.body) }),
      signal: AbortSignal.timeout(call.leaveAfter ?? 120_000),
    });
    if (response.ok) {
      // Read, not kept: many answers of the largest size do not fit in memory.
      const reader = response.body?.getReader();
      while (reader && !(await reader.read()).done);
      return String(response.status);
    }
    const code = /"code":"(\w+)"/.exec(await response.text())?.[1];
    return code ? `${response.status} ${code}` : String(response.status);
  } catch (error) {
    if (error instanceof Error && error.name === "TimeoutError") {
      return call.leaveAfter ? "left" : "no answer";
    }
    return LOST;
  }
}

/** Threads' worth of CPU over all samples, and over the busiest second. */
export function cpuUse(samples: { at: number; cpu: number }[]): { mean: number; most: number } {
  const first = samples[0];
  const last = samples.at(-1);
  if (!first || !last || last.at === first.at) return { mean: 0, most: 0 };
  const rate = (from: typeof first, to: typeof first) =>
    (to.cpu - from.cpu) / ((to.at - from.at) / 1000);
  const mean = rate(first, last);
  let most = mean;
  let from = 0;
  samples.forEach((sample) => {
    while (sample.at - (samples[from + 1]?.at ?? sample.at) >= 1000) from++;
    const start = samples[from] as typeof first;
    if (sample.at - start.at >= 1000) most = Math.max(most, rate(start, sample));
  });
  return { mean, most };
}

/** At most `count` of the values, at even distances, the last included. */
export function spread(values: number[], count: number): number[] {
  if (values.length <= count) return values;
  return Array.from(
    { length: count },
    (_, index) => values[Math.round((index * (values.length - 1)) / (count - 1))] as number,
  );
}
