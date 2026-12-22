// The runtime build comparison sends every image the same seeded work, reads
// the server's own CPU and memory from /proc beside the container, always
// removes the container and reports medians and ranges without secrets.
// Expected work digests and the report fixture were produced by the earlier
// Python harness under CPython 3.13.
import { afterEach, describe, expect, spyOn, test } from "bun:test";
import { createHash } from "node:crypto";
import { mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  type Call,
  Client,
  createArgs,
  DOCUMENTS,
  fanOut,
  hostInfo,
  measure,
  PHASES,
  parseArgs,
  parsePort,
  parseUsage,
  READERS,
  run,
  SCRIPT,
  SCRIPTERS,
  summarize,
  WORDS,
  WORK,
  WRITERS,
} from "../../docs/verification/harnesses/runtime-build-comparison";
import { docker, HELPER } from "../lib/docker";
import { dumps } from "../lib/pyjson";
import { rejects } from "./rejects";

const HARNESS = join(
  import.meta.dir,
  "../../docs/verification/harnesses/runtime-build-comparison.ts",
);
const FIXTURE = join(import.meta.dir, "fixtures/runtime-comparison");

const spies: { mockRestore(): void }[] = [];
afterEach(() => {
  for (const created of spies.splice(0)) created.mockRestore();
});
function spy<T extends object, K extends keyof T>(object: T, key: K) {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any -- spyOn's key type is narrower than keyof.
  const created = spyOn(object, key as any);
  created.mockClear();
  spies.push(created);
  return created;
}

const body = (call: Call) =>
  call.body === undefined ? "" : dumps(call.body, { ensureAscii: true });
const sha = (lines: string[]) => createHash("sha256").update(lines.join("\n")).digest("hex");

describe("work", () => {
  test("the fixed work is the published shape", () => {
    expect(WORDS.length).toBe(400);
    expect([WORDS[0], WORDS[7], WORDS[399]]).toEqual(["w000", "w007", "w399"]);
    expect(DOCUMENTS).toBe(4000);
    expect(PHASES).toEqual([
      ["write", 8],
      ["point_read", 16],
      ["cgql", 16],
      ["text_search", 16],
      ["lua", 8],
    ]);
    expect([WRITERS, READERS, SCRIPTERS]).toEqual([8, 16, 8]);
    expect(SCRIPT).toContain("{floor = FLOOR}");
    expect(SCRIPT.startsWith("\nlocal parts = {}\n")).toBe(true);
  });

  test("writes are the seeded documents Python sent, byte for byte", () => {
    const zero = [...WORK.write(0)];
    expect(zero.length).toBe(500);
    expect(zero.every((c) => c.method === "POST" && c.path === "/api/documents")).toBe(true);
    expect(body(zero[0] as Call)).toBe(
      '{"collection": "bench", "_key": "k0-0", "n": 0, "text": "w337 w303 w168 w103 w204 w161 w313 w121 w190 w233 w363 w201 w112 w302 w247 w100 w363 w393 w324 w360 w124 w291 w359 w273 w188 w040 w173 w244 w365 w386 w190 w346 w104 w322 w219 w005 w287 w159 w329 w267 w000 w197 w347 w097 w130 w348 w076 w227 w095 w387 w321 w179 w032 w128 w203 w373 w043 w220 w282 w218 w325 w216 w385 w241 w235 w177 w238 w153 w230 w116 w075 w074 w245 w262 w190 w035 w303 w350 w369 w336 w359 w369 w216 w156 w282 w110 w324 w339 w358 w235 w379 w231 w180 w264 w398 w366 w317 w032 w245 w194 w252 w338 w097 w292 w046 w088 w317 w133 w326 w040 w058 w279 w018 w229 w364 w213 w272 w010 w253 w242"}',
    );
    expect(sha(zero.map(body))).toBe(
      "6a320d13f4be0b8dd1e1caf0774b98288d2a7c105d4575731cbd4019162bc6d2",
    );
    expect(sha([...WORK.write(7)].map(body))).toBe(
      "d81029d660a93b8dce49c443db70d60346a66cb861680c3b66e9de9f1f2d5318",
    );
  });

  test("point reads draw a writer and a document from their own seeds", () => {
    const zero = [...WORK.point_read(0)];
    expect(zero.length).toBe(500);
    expect(zero.every((c) => c.method === "GET" && c.body === undefined)).toBe(true);
    expect(zero.slice(0, 3).map((c) => c.path)).toEqual([
      "/api/documents/bench/k2-235",
      "/api/documents/bench/k7-487",
      "/api/documents/bench/k2-361",
    ]);
    expect(sha(zero.map((c) => c.path))).toBe(
      "8a69ca20cac4ea51cb193d17c758e0e46d373821b530972eebdc13b619cd9f95",
    );
    expect(sha([...WORK.point_read(15)].map((c) => c.path))).toBe(
      "b5136030715cf200b29f822edcba68e6008c9e86f810c4332e7ad5d20e38b22c",
    );
  });

  test("CGQL queries bind a seeded floor", () => {
    const zero = [...WORK.cgql(0)];
    expect(zero.length).toBe(150);
    expect(zero.every((c) => c.method === "POST" && c.path === "/api/search/query")).toBe(true);
    expect(body(zero[0] as Call)).toBe(
      '{"query": "FOR d IN bench FILTER d.n >= @floor SORT d.n DESC LIMIT 50 RETURN d", "bind_vars": {"floor": 186}}',
    );
    expect(sha(zero.map(body))).toBe(
      "c20175b6dcce739627476c9f0431f791a44ca7b006af0f14568ab9f259022cbd",
    );
    expect(sha([...WORK.cgql(15)].map(body))).toBe(
      "4433cbcb818ebf789c4eacd86d10489bee08202fb782b42be7c1f9932811e669",
    );
  });

  test("text searches use three seeded words", () => {
    const zero = [...WORK.text_search(0)];
    expect(zero.length).toBe(150);
    expect(zero.every((c) => c.method === "POST" && c.path === "/api/search/text")).toBe(true);
    expect(body(zero[0] as Call)).toBe(
      '{"collection": "bench", "query": "w239 w137 w000", "fields": ["text"], "limit": 20}',
    );
    expect(sha(zero.map(body))).toBe(
      "f9f8af101a58164c69eab20a9360c565d140547948277820e8f6f966d69ae093",
    );
    // The untimed index build uses index 999.
    expect(sha([...WORK.text_search(999)].map(body))).toBe(
      "c8adff99ffce9cf2751a378006c1828bafa1e05e55ab9e0047661b536680e137",
    );
  });

  test("Lua scripts carry a seeded floor in place of FLOOR", () => {
    const zero = [...WORK.lua(0)];
    expect(zero.length).toBe(100);
    expect(zero.every((c) => c.method === "POST" && c.path === "/api/lua/execute")).toBe(true);
    expect((zero[0] as Call).body.script).toBe(SCRIPT.replace("FLOOR", "1260"));
    expect(sha(zero.map(body))).toBe(
      "150066fbb4a69175914fe4e45159b53487af73e04744ae5e85fb2f1a53b2738b",
    );
    expect(sha([...WORK.lua(7)].map(body))).toBe(
      "319463b03285cef560320f73232028dce1473529a30031e6bb7371efbdfe6f32",
    );
  });
});

describe("container", () => {
  const secrets = { password: "p", jwtSecret: "j", name: "n" };
  const base = [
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
    "n",
    "--env",
    "COGNIGRAPH_AUTH_ENABLED=true",
    "--env",
    "COGNIGRAPH_ADMIN_PASSWORD=p",
    "--env",
    "COGNIGRAPH_JWT_SECRET=j",
    "--env",
    "COGNIGRAPH_EMBEDDING_PROVIDER=none",
  ];

  test("images start as the packaged check starts them, with a platform only when given", () => {
    expect(createArgs("img", undefined, secrets)).toEqual([...base, "img"]);
    expect(createArgs("img", "", secrets)).toEqual([...base, "img"]);
    expect(createArgs("img", "linux/amd64", secrets)).toEqual([
      ...base,
      "--platform",
      "linux/amd64",
      "img",
    ]);
  });

  test("the published port is the last colon field", () => {
    expect(parsePort("127.0.0.1:49153")).toBe(49153);
    expect(parsePort("0.0.0.0:80\n[::]:81")).toBe(81);
    expect(() => parsePort("127.0.0.1:")).toThrow();
    expect(() => parsePort("no port")).toThrow();
  });

  const stat = (comm: string, utime: number, stime: number) =>
    `1 (${comm}) S 0 1 1 0 -1 4194560 10 0 0 0 ${utime} ${stime} 0 0 20 0 9 0 100 0 0`;
  const status =
    "Name:\tx\nVmPeak:\t  999 kB\nVmHWM:\t  204800 kB\nVmRSS:\t  102400 kB\nThreads:\t9";

  test("server CPU is user plus system ticks at 100 per second, memory in kB", () => {
    expect(parseUsage(`${stat("cognigraph", 250, 125)}\n---\n${status}`)).toEqual({
      cpu: 3.75,
      memory: { VmHWM: 204800, VmRSS: 102400 },
    });
  });

  test("a command name with spaces and parentheses does not shift the fields", () => {
    expect(parseUsage(`${stat("a) b (c", 7, 3)}\n---\n${status}`).cpu).toBe(0.1);
  });

  test("output without exactly one separator is refused", () => {
    expect(() => parseUsage(stat("x", 1, 1))).toThrow();
    expect(() => parseUsage(`${stat("x", 1, 1)}\n---\n${status}\n---\n`)).toThrow();
  });
});

describe("client", () => {
  const seen: { method: string; auth: string | null; type: string | null; text: string }[] = [];
  const server = Bun.serve({
    port: 0,
    hostname: "127.0.0.1",
    async fetch(request) {
      const path = new URL(request.url).pathname;
      seen.push({
        method: request.method,
        auth: request.headers.get("authorization"),
        type: request.headers.get("content-type"),
        text: await request.text(),
      });
      if (path === "/json") return Response.json({ ok: 1.5 });
      if (path === "/empty") return new Response("");
      if (path === "/choices") return new Response("{}", { status: 300 });
      if (path === "/moved")
        return new Response("", { status: 302, headers: { Location: "/json" } });
      if (path === "/hang") {
        await Bun.sleep(2000);
        return new Response("{}");
      }
      return new Response("missing", { status: 404 });
    },
  });
  afterEach(() => {
    seen.splice(0);
  });

  test("bodies are Python's ASCII-escaped JSON, with the token when there is one", async () => {
    expect(
      await new Client(server.port as number, "t").call("POST", "/json", { name: "é", n: 1 }),
    ).toEqual({
      ok: 1.5,
    });
    expect(await new Client(server.port as number).call("GET", "/json")).toEqual({ ok: 1.5 });
    expect(seen).toEqual([
      {
        method: "POST",
        auth: "Bearer t",
        type: "application/json",
        text: '{"name": "\\u00e9", "n": 1}',
      },
      { method: "GET", auth: null, type: "application/json", text: "" },
    ]);
  });

  test("an empty response is null", async () => {
    expect(await new Client(server.port as number).call("GET", "/empty")).toBeNull();
  });

  test("a status of 300 or more fails with the method and path, redirects included", async () => {
    const client = new Client(server.port as number);
    (await rejects(client.call("GET", "/missing"))).toThrow("GET /missing: HTTP 404");
    (await rejects(client.call("GET", "/moved"))).toThrow("GET /moved: HTTP 302");
    (await rejects(client.call("GET", "/choices"))).toThrow("GET /choices: HTTP 300");
    expect(seen.map((s) => s.method)).toEqual(["GET", "GET", "GET"]);
  });

  test("requests time out after 120 seconds by default", async () => {
    expect(new Client(1).timeout).toBe(120_000);
    (
      await rejects(new Client(server.port as number, undefined, 50).call("GET", "/hang"))
    ).toThrow();
  });
});

describe("fanOut", () => {
  test("all clients run at once and the wall time covers them all", async () => {
    let active = 0;
    let peak = 0;
    const indices: number[] = [];
    const seconds = await fanOut(5, async (index) => {
      active++;
      peak = Math.max(peak, active);
      indices.push(index);
      await Bun.sleep(30);
      active--;
    });
    expect(peak).toBe(5);
    expect(indices.sort()).toEqual([0, 1, 2, 3, 4]);
    expect(seconds).toBeGreaterThanOrEqual(0.025);
    expect(seconds).toBeLessThan(2);
  });

  test("the first failure is raised once every client has finished", async () => {
    let finished = false;
    (
      await rejects(
        fanOut(4, async (index) => {
          if (index === 0) {
            await Bun.sleep(40);
            finished = true;
          }
          if (index === 1) {
            await Bun.sleep(5);
            throw new Error("first");
          }
          if (index === 3) {
            await Bun.sleep(20);
            throw new Error("second");
          }
        }),
      )
    ).toThrow("first");
    expect(finished).toBe(true);
  });
});

/** A server that answers as CogniGraph does and records what it was sent. */
function fakeServer(options: { readyAfter?: number; failLua?: boolean; never?: boolean } = {}) {
  const state = {
    password: "",
    health: 0,
    usage: 0,
    counts: {} as Record<string, number>,
    bodies: {} as Record<string, string[]>,
    searchesAt: [] as number[],
    collections: [] as string[],
    logins: [] as string[],
  };
  const record = (key: string, text: string) => {
    state.counts[key] = (state.counts[key] ?? 0) + 1;
    state.bodies[key] = [...(state.bodies[key] ?? []), text];
  };
  const server = Bun.serve({
    port: 0,
    hostname: "127.0.0.1",
    async fetch(request) {
      const path = new URL(request.url).pathname;
      const text = await request.text();
      if (path === "/health") {
        state.health++;
        if (options.never || state.health <= (options.readyAfter ?? 0))
          return new Response("starting", { status: 503 });
        return Response.json({ status: "ok" });
      }
      if (path === "/api/auth/login") {
        state.logins.push(text);
        const given = JSON.parse(text);
        if (given.username !== "admin" || given.password !== state.password)
          return new Response("", { status: 401 });
        return Response.json({ token: "tok" });
      }
      if (request.headers.get("authorization") !== "Bearer tok")
        return new Response("", { status: 401 });
      if (path === "/api/collections") {
        state.collections.push(text);
        return Response.json({ name: "bench" });
      }
      if (path === "/api/search/text") state.searchesAt.push(state.usage);
      if (path === "/api/lua/execute" && options.failLua) return new Response("", { status: 500 });
      const key = path.startsWith("/api/documents/")
        ? "GET /api/documents/:key"
        : `${request.method} ${path}`;
      record(key, key.startsWith("GET") ? path : text);
      return Response.json({ ok: true });
    },
  });
  return { server, state };
}

/** Replaces docker: create, start and port drive the fake server; usage readings grow. */
function fakeDocker(state: ReturnType<typeof fakeServer>["state"], port: number) {
  const commands: string[][] = [];
  spy(docker, "output").mockImplementation((...args: string[]) => {
    commands.push(args);
    if (args[1] === "create") {
      const env = args.filter((_, i) => args[i - 1] === "--env");
      state.password = (
        env.find((e) => e.startsWith("COGNIGRAPH_ADMIN_PASSWORD=")) as string
      ).split("=")[1] as string;
      return "cid";
    }
    if (args[1] === "start") return "cid";
    if (args[1] === "port") return `127.0.0.1:${port}`;
    if (args[1] === "run") {
      state.usage++;
      const ticks = state.usage * state.usage * 10;
      return `1 (cognigraph) S 0 1 1 0 -1 4194560 10 0 0 0 ${ticks} ${state.usage} 0 0\n---\nVmHWM:\t ${2048 * state.usage} kB\nVmRSS:\t ${1024 * state.usage} kB`;
    }
    throw new Error(`unexpected ${args.join(" ")}`);
  });
  const removed: string[][] = [];
  spy(docker, "quiet").mockImplementation((args: string[]) => {
    removed.push(args);
  });
  const sleeps: number[] = [];
  spy(docker, "sleep").mockImplementation(async (ms: number) => {
    sleeps.push(ms);
  });
  return { commands, removed, sleeps };
}

const multiset = (lines: string[]) => sha([...lines].sort());
const expected = (phase: keyof typeof WORK, indices: number[], text: (c: Call) => string) =>
  multiset(indices.flatMap((i) => [...WORK[phase](i)].map(text)));
const range = (n: number) => Array.from({ length: n }, (_, i) => i);

describe("measure", () => {
  test("one round sends all the work, reads usage around each phase and removes the container", async () => {
    const { server, state } = fakeServer({ readyAfter: 2 });
    try {
      const { commands, removed, sleeps } = fakeDocker(state, server.port as number);
      const result = await measure("cognigraph:test", "linux/amd64");
      const create = commands[0] as string[];
      expect(create.slice(-3)).toEqual(["--platform", "linux/amd64", "cognigraph:test"]);
      const env = create.filter((_, i) => create[i - 1] === "--env");
      expect(state.password).toMatch(/^[A-Za-z0-9_-]{32}$/);
      expect(env.find((e) => e.startsWith("COGNIGRAPH_JWT_SECRET="))).toMatch(
        /^COGNIGRAPH_JWT_SECRET=[A-Za-z0-9_-]{43}$/,
      );
      expect(create[create.indexOf("--name") + 1]).toMatch(/^cognigraph-qa-compare-[0-9a-f]{8}$/);
      expect(commands[1]).toEqual(["docker", "start", "cid"]);
      expect(commands[2]).toEqual(["docker", "port", "cid", "3000/tcp"]);
      expect(commands[3]).toEqual([
        "docker",
        "run",
        "--rm",
        "--pid=container:cid",
        HELPER,
        "sh",
        "-c",
        "cat /proc/1/stat; echo ---; cat /proc/1/status",
      ]);
      expect(sleeps).toEqual([300, 300]);
      expect(state.logins.map((l) => JSON.parse(l))).toEqual([
        { username: "admin", password: state.password },
      ]);
      expect(state.collections).toEqual(['{"name": "bench", "type": "document"}']);
      expect(state.counts).toEqual({
        "POST /api/documents": 4000,
        "GET /api/documents/:key": 8000,
        "POST /api/search/query": 2400,
        "POST /api/search/text": 2550,
        "POST /api/lua/execute": 800,
      });
      expect(multiset(state.bodies["POST /api/documents"] as string[])).toBe(
        expected("write", range(8), body),
      );
      expect(multiset(state.bodies["GET /api/documents/:key"] as string[])).toBe(
        expected("point_read", range(16), (c) => c.path),
      );
      expect(multiset(state.bodies["POST /api/search/query"] as string[])).toBe(
        expected("cgql", range(16), body),
      );
      expect(multiset(state.bodies["POST /api/search/text"] as string[])).toBe(
        expected("text_search", [999, ...range(16)], body),
      );
      expect(multiset(state.bodies["POST /api/lua/execute"] as string[])).toBe(
        expected("lua", range(8), body),
      );
      // The index build (150 searches) runs after the CGQL readings and before the timed phase.
      expect(state.searchesAt.filter((u) => u === 6).length).toBe(150);
      expect(state.searchesAt.filter((u) => u === 7).length).toBe(2400);
      expect(state.usage).toBe(10);
      // Reading n is 10n^2 + n ticks; readings 2k-1 and 2k bracket phase k.
      expect(Object.keys(result)).toEqual([
        "write_wall_s",
        "write_cpu_s",
        "point_read_wall_s",
        "point_read_cpu_s",
        "cgql_wall_s",
        "cgql_cpu_s",
        "text_search_wall_s",
        "text_search_cpu_s",
        "lua_wall_s",
        "lua_cpu_s",
        "rss_mib",
        "peak_rss_mib",
      ]);
      const reading = (n: number) => (10 * n * n + n) / 100;
      expect([
        result.write_cpu_s,
        result.point_read_cpu_s,
        result.cgql_cpu_s,
        result.text_search_cpu_s,
        result.lua_cpu_s,
      ]).toEqual([1, 2, 3, 4, 5].map((k) => reading(2 * k) - reading(2 * k - 1)));
      expect(result.write_wall_s).toBeGreaterThan(0);
      expect([result.rss_mib, result.peak_rss_mib]).toEqual([10, 20]);
      expect(removed).toEqual([["docker", "rm", "--force", "--volumes", "cid"]]);
    } finally {
      server.stop(true);
    }
  }, 60_000);

  test("a failing phase still removes the container", async () => {
    const { server, state } = fakeServer({ failLua: true });
    try {
      const { removed } = fakeDocker(state, server.port as number);
      (await rejects(measure("img", undefined))).toThrow("POST /api/lua/execute: HTTP 500");
      expect(removed).toEqual([["docker", "rm", "--force", "--volumes", "cid"]]);
    } finally {
      server.stop(true);
    }
  }, 60_000);

  test("a server that never becomes healthy fails at the deadline and is removed", async () => {
    const { server, state } = fakeServer({ never: true });
    try {
      const { removed } = fakeDocker(state, server.port as number);
      const started = performance.now();
      (await rejects(measure("img", undefined, { deadline: 80 }))).toThrow("GET /health: HTTP 503");
      expect(performance.now() - started).toBeGreaterThanOrEqual(75);
      expect(state.health).toBeGreaterThan(1);
      expect(state.logins).toEqual([]);
      expect(removed).toEqual([["docker", "rm", "--force", "--volumes", "cid"]]);
    } finally {
      server.stop(true);
    }
  });

  test("each round gets fresh secrets and a fresh name", async () => {
    const names: string[] = [];
    spy(docker, "output").mockImplementation((...args: string[]) => {
      if (args[1] !== "create") throw new Error("stop after create");
      names.push(args.join(" "));
      return "cid";
    });
    spy(docker, "quiet").mockImplementation(() => {});
    (await rejects(measure("img", undefined))).toThrow("stop after create");
    (await rejects(measure("img", undefined))).toThrow("stop after create");
    expect(names[0]).not.toBe(names[1]);
    for (const part of ["--name", "COGNIGRAPH_ADMIN_PASSWORD", "COGNIGRAPH_JWT_SECRET"]) {
      const pick = (line: string) =>
        line.split(" ").find((w, i, all) => all[i - 1] === part || w.startsWith(`${part}=`));
      expect(pick(names[0] as string)).not.toBe(pick(names[1] as string));
    }
  });
});

describe("report", () => {
  test("summaries are medians and ranges rounded to three places", () => {
    expect(summarize([{ a: 3.0 }, { a: 1.00049 }, { a: 2.5 }])).toEqual({
      a: { median: 2.5, min: 1.0, max: 3.0 },
    });
    expect(summarize([{ a: 0.25 }, { a: 0.125 }])).toEqual({
      a: { median: 0.188, min: 0.125, max: 0.25 },
    });
  });

  test("the host is named as Python's platform module names it", () => {
    expect(hostInfo("Darwin", "arm64")).toEqual({ machine: "arm64", system: "Darwin" });
    expect(hostInfo("Linux", "x86_64")).toEqual({ machine: "x86_64", system: "Linux" });
    expect(hostInfo("Windows_NT", "x86_64").system).toBe("Windows");
  });

  test("rounds alternate images and the report and summary match Python's byte for byte", async () => {
    const keys = [
      "write_wall_s",
      "write_cpu_s",
      "point_read_wall_s",
      "point_read_cpu_s",
      "cgql_wall_s",
      "cgql_cpu_s",
      "text_search_wall_s",
      "text_search_cpu_s",
      "lua_wall_s",
      "lua_cpu_s",
      "rss_mib",
      "peak_rss_mib",
    ];
    const rows: Record<string, number[][]> = {
      "cognigraph:a": [
        [1.23456, 2.0, 0.5, 0.25, 3.0005, 1.0, 10.1, 0.1, 7.77777, 0.3, 120.5, 140.25],
        [1.5, 2.5, 0.75, 0.125, 2.9995, 1.0, 9.9, 0.2, 7.0, 0.31, 121.0, 141.0],
        [1.1, 3.0, 0.6, 0.0, 3.25, 2.0, 10.0, 0.15, 8.0, 0.29, 119.75, 139.5],
        [1.4, 2.25, 0.55, 0.5, 3.1, 1.5, 10.05, 0.12, 7.5, 0.35, 120.0, 140.0],
      ],
      "example.org/cognigraph:b": [
        [0.0001, 1e-5, 123456.789, 2.5, 0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 64.0, 64.0],
        [0.0004, 2e-5, 123456.788, 3.5, 0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 64.0, 65.0],
        [0.0006, 3e-5, 123456.787, 4.5, 0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 64.0, 66.0],
        [0.0009, 4e-5, 123456.786, 5.5, 0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 64.0, 67.0],
      ],
    };
    const calls: string[] = [];
    const seen: Record<string, number> = {};
    const measureFake = async (image: string, platform: string | undefined) => {
      calls.push(`${image} ${platform}`);
      seen[image] = (seen[image] ?? -1) + 1;
      const row = (rows[image] as number[][])[seen[image] as number] as number[];
      return Object.fromEntries(keys.map((k, i) => [k, row[i] as number]));
    };
    spy(docker, "output").mockImplementation((...args: string[]) => {
      if (args[1] === "version") return "29.10.1";
      if (args[1] === "image") {
        const id = (args.at(-1) as string).endsWith("a") ? "0123456789ab" : "fedcba987654";
        return `sha256:${id}${"cd".repeat(26)}`;
      }
      throw new Error(`unexpected ${args.join(" ")}`);
    });
    const dir = mkdtempSync(join(tmpdir(), "runtime-report-"));
    try {
      const lines: string[] = [];
      const output = join(dir, "nested/deeper/report.json");
      await run(
        parseArgs([
          "--rounds",
          "4",
          "--platform",
          "linux/amd64",
          "--output",
          output,
          "cognigraph:a",
          "example.org/cognigraph:b",
        ]),
        {
          measure: measureFake,
          host: () => ({ machine: "arm64", system: "Darwin" }),
          print: (l) => lines.push(l),
        },
      );
      expect(calls).toEqual(
        range(4).flatMap(() => [
          "cognigraph:a linux/amd64",
          "example.org/cognigraph:b linux/amd64",
        ]),
      );
      expect(`${lines.join("\n")}\n`).toBe(readFileSync(join(FIXTURE, "stdout.txt"), "utf8"));
      expect(readFileSync(output, "utf8")).toBe(readFileSync(join(FIXTURE, "report.json"), "utf8"));
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("without --output nothing is written and the summary is still printed", async () => {
    spy(docker, "output").mockImplementation((...args: string[]) =>
      args[1] === "version" ? "29.10.1" : `sha256:${"ab".repeat(32)}`,
    );
    const lines: string[] = [];
    const dir = mkdtempSync(join(tmpdir(), "runtime-nowrite-"));
    const cwd = process.cwd();
    try {
      process.chdir(dir);
      await run(parseArgs(["--rounds", "1", "img"]), {
        measure: async () => ({ write_wall_s: 1 }),
        host: () => ({ machine: "m", system: "s" }),
        print: (l) => lines.push(l),
      });
    } finally {
      process.chdir(cwd);
    }
    try {
      expect(readdirSync(dir)).toEqual([]);
      expect(lines).toEqual([
        "round 1/1 img: done",
        "\nimg (abababababab)",
        "  write_wall_s           median     1.000   range 1.000 to 1.000",
      ]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("arguments", () => {
  test("defaults and options in any order", () => {
    expect(parseArgs(["img"])).toEqual({ rounds: 5, images: ["img"] });
    expect(
      parseArgs(["--rounds=3", "a", "--platform", "linux/arm64", "b", "--output", "o/r.json"]),
    ).toEqual({
      rounds: 3,
      platform: "linux/arm64",
      output: "o/r.json",
      images: ["a", "b"],
    });
  });

  test("bad arguments exit 2 with argparse's message and write nothing", () => {
    const scratch = mkdtempSync(join(tmpdir(), "runtime-args-"));
    try {
      const cases: [string[], string][] = [
        [[], "error: the following arguments are required: images"],
        [["--rounds", "x", "img"], "error: argument --rounds: invalid int value: 'x'"],
        [["--rounds", "0", "img"], "error: argument --rounds: must be at least 1"],
        [["--bogus", "img"], "error: unrecognized arguments: --bogus"],
        [["img", "--output"], "error: argument --output: expected one argument"],
      ];
      for (const [argv, message] of cases) {
        const result = Bun.spawnSync(["bun", HARNESS, ...argv], {
          cwd: scratch,
          stdout: "pipe",
          stderr: "pipe",
        });
        const stderr = result.stderr.toString();
        expect([argv, result.exitCode, stderr.split("\n").at(-2)]).toEqual([argv, 2, message]);
        expect(stderr.startsWith("usage: bun runtime-build-comparison.ts [-h]")).toBe(true);
        expect(result.stdout.toString()).toBe("");
      }
      const help = Bun.spawnSync(["bun", HARNESS, "-h"], {
        cwd: scratch,
        stdout: "pipe",
        stderr: "pipe",
      });
      expect(help.exitCode).toBe(0);
      expect(help.stdout.toString()).toContain(
        "Comparison of CogniGraph container images under concurrent load.",
      );
      expect(readdirSync(scratch)).toEqual([]);
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });
});
