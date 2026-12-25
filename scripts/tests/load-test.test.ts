import { afterAll, describe, expect, test } from "bun:test";
import { type Call, cpuUse, measure, partOf, runClients, spread, Times } from "../lib/load";
import { parseLinux, processUse } from "../lib/process-use";
import { options } from "../load-test";

describe("times", () => {
  test("a percentile is at most 4.5 % above the exact one, and never above the maximum", () => {
    const times = new Times();
    for (let ms = 1; ms <= 1000; ms++) times.add(ms);
    for (const [share, exact] of [
      [0.5, 500],
      [0.95, 950],
      [0.99, 990],
      [1, 1000],
    ] as const) {
      expect(times.at(share)).toBeGreaterThanOrEqual(exact);
      expect(times.at(share)).toBeLessThanOrEqual(Math.min(exact * 1.045, 1000));
    }
    expect(times.count).toBe(1000);
  });

  test("none, one, a very short and a very long one", () => {
    const times = new Times();
    expect(times.at(0.99)).toBe(0);
    times.add(0);
    expect(times.at(0.5)).toBeLessThanOrEqual(0.001);
    times.add(1e9);
    expect(times.at(1)).toBe(1e9);
    const all = new Times();
    all.merge(times);
    // As it comes from a worker: the fields without the methods.
    all.merge(structuredClone({ ...times }));
    expect([all.count, all.max, all.at(1)]).toEqual([4, 1e9, 1e9]);
    expect(all.at(0.5)).toBeLessThanOrEqual(0.001);
  });
});

test("every client is in one part, and the probes are alone", () => {
  const next = () => ({ kind: "", path: "" });
  const clients = [
    { count: 5, next },
    { count: 1, next, isProbe: true },
    { count: 2, next },
  ];
  const parts = [0, 1, 2, 3].map((part) => partOf(clients, part, 4).map(({ count }) => count));
  expect(parts).toEqual([[1], [2, 1], [2, 0], [1, 1]]);
});

test("the busiest second is found between idle ones", () => {
  // Two threads' worth of work from the third to the fifth second.
  const samples = Array.from({ length: 81 }, (_, index) => {
    const at = index * 100;
    return { at, cpu: Math.min(Math.max(at - 3000, 0), 2000) / 500 };
  });
  const { mean, most } = cpuUse(samples);
  expect(mean).toBeCloseTo(0.5);
  expect(most).toBeCloseTo(2);
  expect(cpuUse([])).toEqual({ mean: 0, most: 0 });
  // Less than a second in all.
  expect(cpuUse(samples.slice(30, 35)).most).toBeCloseTo(2);
});

test("the kept values hold the first and the last", () => {
  const values = Array.from({ length: 1000 }, (_, index) => index);
  expect(spread(values, 3)).toEqual([0, 500, 999]);
  expect(spread([1, 2], 3)).toEqual([1, 2]);
});

describe("the use of a process", () => {
  test("Linux files are read by name, also with a space in the name of the program", () => {
    const status =
      "Name:\ta b\nVmHWM:\t    3000 kB\nVmRSS:\t    2000 kB\nRssAnon:\t    1500 kB\nVmSwap:\t     100 kB\n";
    const stat = `42 (a ) b) S 1 ${Array.from({ length: 9 }, () => "0").join(" ")} 250 50 0 0`;
    expect(parseLinux(status, stat)).toEqual({
      held: 1600 * 1024,
      resident: 2000 * 1024,
      cpu: 3,
    });
  });

  test("this process: memory grows with what it takes, CPU with what it does", () => {
    const before = processUse(process.pid);
    const own = process.cpuUsage();
    const taken = new Uint8Array(64 << 20).fill(7);
    const until = performance.now() + 100;
    while (performance.now() < until);
    const after = processUse(process.pid);
    const { user, system } = process.cpuUsage(own);
    expect(after.held - before.held).toBeGreaterThan(48 << 20);
    expect(after.peak ?? after.held).toBeGreaterThanOrEqual(after.held - (8 << 20));
    // As the runtime counts it, in microseconds; Linux counts in hundredths.
    expect(Math.abs(after.cpu - before.cpu - (user + system) / 1e6)).toBeLessThan(0.03);
    expect(taken[1]).toBe(7);
  });

  test("a process that is gone is an error", async () => {
    const gone = Bun.spawn(["true"]);
    await gone.exited;
    expect(() => processUse(gone.pid)).toThrow();
  });
});

describe("a load", () => {
  const server = Bun.serve({
    port: 0,
    hostname: "127.0.0.1",
    fetch: async (request) => {
      const { pathname } = new URL(request.url);
      if (pathname === "/slow") await Bun.sleep(500);
      if (pathname === "/no") return Response.json({ code: "not_this" }, { status: 422 });
      return new Response("ok");
    },
  });
  afterAll(() => server.stop(true));
  const run = (next: () => Call, more = {}) => ({
    pid: process.pid,
    clients: (until: number) => {
      let isStopped = false;
      const to = { url: `http://127.0.0.1:${server.port}`, token: "none" };
      const part = () => runClients(to, [{ count: 1, next, pause: 5 }], until, () => isStopped);
      return { counted: Promise.all([part(), part()]), stop: () => void (isStopped = true) };
    },
    seconds: 0.3,
    ceiling: Number.POSITIVE_INFINITY,
    settle: 0,
    ...more,
  });

  test("counts the answers by status and code", async () => {
    let calls = 0;
    const measured = await measure(
      run(() => ({ kind: "one", path: calls++ % 2 ? "/no" : "/", body: {} })),
    );
    const {
      answers,
      calls: counted,
      p50,
      max,
    } = measured.kinds.one as never as {
      answers: Record<string, number>;
      calls: number;
      p50: number;
      max: number;
    };
    expect(Object.keys(answers)).toEqual(["200", "422 not_this"]);
    expect(counted).toBe(calls);
    expect(p50).toBeLessThanOrEqual(max);
  });

  test("a client that leaves is no failure of the server", async () => {
    const measured = await measure(run(() => ({ kind: "one", path: "/slow", leaveAfter: 20 })));
    expect(Object.keys(measured.kinds.one?.answers ?? {})).toEqual(["left"]);
  });

  test("the server is ended at the ceiling", async () => {
    // A process of its own takes the place of the server that grows.
    const grows = Bun.spawn(["sleep", "30"]);
    const started = performance.now();
    const measured = await measure(
      run(() => ({ kind: "one", path: "/" }), { pid: grows.pid, seconds: 20, ceiling: 1 }),
    );
    await grows.exited;
    expect(measured.stoppedAt).toBeGreaterThan(1);
    expect(grows.signalCode).toBe("SIGKILL");
    expect(performance.now() - started).toBeLessThan(5_000);
  });
});

test("the options are checked before anything runs", () => {
  const needed = ["--binary", "server", "--output", "new.json"];
  expect(options(needed).loads.length).toBeGreaterThan(10);
  expect(options([...needed, "--loads", "cgql"]).loads.map(({ name }) => name)).toEqual(["cgql"]);
  // The long load alone, unless others are named.
  expect(options([...needed, "--mixed-minutes", "30"]).loads).toEqual([]);
  expect(options([...needed, "--set", "A=b=c"]).set).toEqual({ A: "b=c" });
  for (const wrong of [
    ["--loads", "nothing"],
    ["--mode", "memory"],
    ["--seconds", "soon"],
    ["--ceiling-mib", "-1"],
  ]) {
    expect(() => options([...needed, ...wrong])).toThrow();
  }
  expect(() => options([])).toThrow("needed");
});
