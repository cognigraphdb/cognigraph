// The HTTP probe the live checks share: clean environments, exact statuses,
// a loopback embedding stub and servers that must start and stop cleanly.
import { describe, expect, test } from "bun:test";
import { chmodSync, existsSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  cli,
  embeddings,
  filteredEnv,
  http,
  login,
  rejectedStart,
  statusOf,
  strictEnv,
  withServer,
} from "../lib/probe";

function folder(): string {
  return mkdtempSync(join(tmpdir(), "cg-probe-test-"));
}

// A stand-in server: an executable Bun script driven by the environment.
function fake(dir: string, body: string): string {
  const path = join(dir, "fake-server");
  writeFileSync(path, `#!/usr/bin/env bun\n${body}\n`);
  chmodSync(path, 0o755);
  return path;
}

const SERVES = `
const server = Bun.serve({
  hostname: process.env.COGNIGRAPH_HOST,
  port: Number(process.env.COGNIGRAPH_PORT),
  fetch(request) {
    const url = new URL(request.url);
    if (url.pathname === "/health/database") return Response.json({ status: "connected" });
    if (url.pathname === "/env") return Response.json(process.env);
    if (url.pathname === "/api/auth/login") return request.json().then((b) => Response.json({ token: "t-" + b.username }));
    return new Response(null, { status: 404 });
  },
});
process.on("SIGTERM", () => { server.stop(true); process.exit(Number(process.env.EXIT_ON_TERM ?? 0)); });
`;

describe("environments", () => {
  test("the filtered environment drops every product and provider setting", () => {
    const env = filteredEnv({
      PATH: "/bin",
      HOME: "/h",
      COGNIGRAPH_AUTH_ENABLED: "false",
      OPENAI_API_KEY: "k",
      GEMINI_API_KEY: "k",
      DEEPSEEK_API_KEY: "k",
      ZHIPU_API_KEY: "k",
      OLLAMA_HOST: "x",
      ARANGO_URL: "x",
      OTHER: "kept",
      UNDEFINED: undefined,
    });
    expect(env).toEqual({ PATH: "/bin", HOME: "/h", OTHER: "kept" });
  });

  test("the strict environment keeps only the path, home and temporary folder", () => {
    expect(strictEnv({ PATH: "/bin", HOME: "/h", TMPDIR: "/t", USER: "u", LANG: "C" })).toEqual({
      PATH: "/bin",
      HOME: "/h",
      TMPDIR: "/t",
    });
    expect(strictEnv({ PATH: "/bin" })).toEqual({ PATH: "/bin" });
  });
});

describe("http", () => {
  test("an unexpected status fails with the path and body, an expected one parses", async () => {
    const server = Bun.serve({
      hostname: "127.0.0.1",
      port: 0,
      async fetch(request) {
        const url = new URL(request.url);
        if (url.pathname === "/empty") return new Response(null, { status: 204 });
        return Response.json(
          {
            method: request.method,
            auth: request.headers.get("authorization"),
            type: request.headers.get("content-type"),
            body: request.method === "GET" ? null : await request.json(),
          },
          { status: url.pathname === "/denied" ? 403 : 200 },
        );
      },
    });
    const base = `http://127.0.0.1:${server.port}`;
    try {
      expect(await http(base, "/x")).toEqual({
        method: "GET",
        auth: null,
        type: "application/json",
        body: null,
      });
      // A body means POST unless a method is given.
      expect(await http(base, "/x", { a: 1 }, "tok")).toMatchObject({
        method: "POST",
        auth: "Bearer tok",
        body: { a: 1 },
      });
      expect(await http(base, "/x", { a: 1 }, "tok", "PATCH")).toMatchObject({ method: "PATCH" });
      expect(await http(base, "/denied", undefined, undefined, undefined, 403)).toMatchObject({
        method: "GET",
      });
      await expect(http(base, "/denied")).rejects.toThrow("/denied answered 403");
      await expect(http(base, "/x", undefined, undefined, undefined, 404)).rejects.toThrow(
        "/x answered 200",
      );
      expect(await http(base, "/empty", undefined, undefined, undefined, 204)).toBeNull();
      expect(await statusOf(base, "/denied", {}, "t")).toBe(403);
      expect(await statusOf(base, "/x", {}, "t")).toBe(200);
    } finally {
      server.stop(true);
    }
  });
});

describe("embeddings", () => {
  test("the stub answers one unit vector per input, for a string or a list", async () => {
    const stub = embeddings();
    try {
      const ask = async (input: unknown) =>
        (await (
          await fetch(`${stub.url}/embeddings`, { method: "POST", body: JSON.stringify({ input }) })
        ).json()) as { data: { embedding: number[]; index: number }[]; usage: unknown };
      const one = await ask("text");
      expect(one.data).toEqual([{ embedding: [1, 0], index: 0 }]);
      expect(one.usage).toEqual({ prompt_tokens: 1, total_tokens: 1 });
      expect((await ask(["a", "b", "c"])).data.map((d) => d.index)).toEqual([0, 1, 2]);
      expect(stub.url).toMatch(/^http:\/\/127\.0\.0\.1:\d+\/v1$/);
    } finally {
      stub.stop();
    }
  });
});

describe("withServer", () => {
  test("a server is reachable with authentication on, then stopped cleanly", async () => {
    const dir = folder();
    try {
      const binary = fake(dir, SERVES);
      const seen = await withServer(
        binary,
        dir,
        { EXTRA: "1" },
        { PATH: process.env.PATH ?? "" },
        async (base) => {
          expect(await login(base, "viewer")).toBe("t-viewer");
          return (await http(base, "/env")) as Record<string, string>;
        },
      );
      expect(seen.COGNIGRAPH_AUTH_ENABLED).toBe("true");
      expect(seen.COGNIGRAPH_HOST).toBe("127.0.0.1");
      expect(seen.COGNIGRAPH_CGQL_MUTATIONS_ENABLED).toBe("true");
      expect(seen.COGNIGRAPH_JWT_SECRET).toBeTruthy();
      expect(seen.EXTRA).toBe("1");
      expect(seen.HOME).toBeUndefined();
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("the configuration overrides the defaults", async () => {
    const dir = folder();
    try {
      const binary = fake(dir, SERVES);
      const seen = await withServer(
        binary,
        dir,
        { COGNIGRAPH_AUTH_ENABLED: "false" },
        { PATH: process.env.PATH ?? "" },
        async (base) => (await http(base, "/env")) as Record<string, string>,
      );
      expect(seen.COGNIGRAPH_AUTH_ENABLED).toBe("false");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a server that exits during start fails with its output", async () => {
    const dir = folder();
    try {
      const binary = fake(dir, 'console.error("refused: synthetic"); process.exit(78);');
      await expect(
        withServer(binary, dir, {}, { PATH: process.env.PATH ?? "" }, async () => "unreached"),
      ).rejects.toThrow("refused: synthetic");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a server that stops with a failure exit fails the check", async () => {
    const dir = folder();
    try {
      const binary = fake(dir, SERVES);
      await expect(
        withServer(
          binary,
          dir,
          { EXIT_ON_TERM: "3" },
          { PATH: process.env.PATH ?? "" },
          async () => "done",
        ),
      ).rejects.toThrow("exited 3");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a failing check still stops the server", async () => {
    const dir = folder();
    try {
      const binary = fake(
        dir,
        `${SERVES}\nawait Bun.write(process.cwd() + "/pid", String(process.pid));`,
      );
      await expect(
        withServer(binary, dir, {}, { PATH: process.env.PATH ?? "" }, async () => {
          throw new Error("check failed");
        }),
      ).rejects.toThrow("check failed");
      const pid = Number(await Bun.file(join(dir, "pid")).text());
      expect(() => process.kill(pid, 0)).toThrow();
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("refusals", () => {
  test("a rejected start must fail and name the Enterprise feature", () => {
    const dir = folder();
    try {
      const env = { PATH: process.env.PATH ?? "" };
      rejectedStart(
        fake(dir, 'console.error("enterprise_feature_required"); process.exit(78);'),
        dir,
        {},
        env,
      );
      expect(() => rejectedStart(fake(dir, "process.exit(0);"), dir, {}, env)).toThrow("started");
      expect(() =>
        rejectedStart(fake(dir, 'console.error("other"); process.exit(1);'), dir, {}, env),
      ).toThrow("enterprise_feature_required");
      expect(readdirSync(dir)).toEqual(["fake-server"]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("the CLI must succeed, or fail naming the Enterprise feature", () => {
    const dir = folder();
    try {
      const env = { PATH: process.env.PATH ?? "" };
      const echo = fake(dir, "console.log(JSON.stringify(process.argv.slice(2)));");
      expect(JSON.parse(cli(echo, "http://h", ["query", "RETURN 1"], { token: "t", env }))).toEqual(
        ["--url", "http://h", "--token", "t", "query", "RETURN 1"],
      );
      expect(() => cli(echo, "http://h", ["x"], { success: false, env })).toThrow("x");
      const refused = fake(dir, 'console.error("enterprise_feature_required"); process.exit(1);');
      cli(refused, "http://h", ["job", "list"], { success: false, env });
      expect(() => cli(refused, "http://h", ["job", "list"], { env })).toThrow("job list");
      const other = fake(dir, 'console.error("connection refused"); process.exit(1);');
      expect(() => cli(other, "http://h", ["job", "list"], { success: false, env })).toThrow(
        "enterprise_feature_required",
      );
      expect(existsSync(join(dir, "fake-server"))).toBe(true);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
