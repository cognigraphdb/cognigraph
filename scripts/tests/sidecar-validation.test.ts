// The sidecar validation harness forwards embedding calls through a recording
// proxy that counts any request carrying credentials, pins both generation
// lanes and the separate embedding endpoint, refuses a server log that does not
// confirm them, and scores hybrid retrieval without letting a skipped leg pass.
import { afterEach, describe, expect, test } from "bun:test";
import {
  CheckFailed,
  Checks,
  completionEndpoint,
  documentKey,
  hybridOutcome,
  logChecks,
  parseArgs,
  QUESTIONS,
  type RecordingProxy,
  sidecarConfig,
  startRecordingProxy,
} from "../../docs/verification/harnesses/sidecar-embedding-validation";

const SIDECAR_LINE =
  "INFO Embedding provider: OpenAI-compatible endpoint from COGNIGRAPH_EMBEDDING_BASE_URL";
const lanes = (model: string) => [
  `INFO Completion provider configured provider="openai" model="${model}"`,
  `INFO Side-view generation provider configured provider="openai" model="${model}"`,
];

describe("recording proxy", () => {
  const open: { stop: () => void }[] = [];
  afterEach(() => {
    for (const server of open.splice(0)) server.stop();
  });

  function upstream(handler: (request: Request) => Response | Promise<Response>) {
    const server = Bun.serve({ port: 0, hostname: "127.0.0.1", fetch: handler });
    open.push({ stop: () => server.stop(true) });
    return `http://127.0.0.1:${server.port}`;
  }
  function proxy(target: string): RecordingProxy {
    const started = startRecordingProxy(target);
    open.push(started);
    return started;
  }

  test("forwards the body to the target path and returns the upstream answer", async () => {
    const received: { path: string; body: string }[] = [];
    const base = upstream(async (request) => {
      received.push({ path: new URL(request.url).pathname, body: await request.text() });
      return Response.json({ data: [{ embedding: [0.5, 0.25] }] }, { status: 200 });
    });
    const recording = proxy(`${base}/v1/`);
    const response = await fetch(`${recording.url}/embeddings`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: '{"input":["ä"]}',
    });
    expect(response.status).toBe(200);
    expect(await response.json()).toEqual({ data: [{ embedding: [0.5, 0.25] }] });
    expect(received).toEqual([{ path: "/v1/embeddings", body: '{"input":["ä"]}' }]);
    expect(recording.url.endsWith("/v1")).toBe(true);
    expect(recording.seen()).toEqual({
      requests: 1,
      with_authorization: 0,
      paths: ["/v1/embeddings"],
    });
  });

  test("counts every request that carries an Authorization header, even an empty bearer", async () => {
    const base = upstream(() => Response.json({}));
    const recording = proxy(`${base}/v1`);
    for (const headers of <Record<string, string>[]>[
      {},
      { Authorization: "Bearer " },
      { authorization: "Bearer k" },
    ]) {
      await (
        await fetch(`${recording.url}/embeddings`, { method: "POST", headers, body: "{}" })
      ).arrayBuffer();
    }
    expect(recording.seen().requests).toBe(3);
    expect(recording.seen().with_authorization).toBe(2);
  });

  test("never forwards credentials upstream", async () => {
    const authorizations: (string | null)[] = [];
    const base = upstream((request) => {
      authorizations.push(request.headers.get("authorization"));
      return Response.json({});
    });
    const recording = proxy(`${base}/v1`);
    await (
      await fetch(`${recording.url}/embeddings`, {
        method: "POST",
        headers: { Authorization: "Bearer secret" },
        body: "{}",
      })
    ).arrayBuffer();
    expect(authorizations).toEqual([null]);
  });

  test("passes an upstream error status through", async () => {
    const base = upstream(() => Response.json({ error: "overloaded" }, { status: 503 }));
    const recording = proxy(`${base}/v1`);
    const response = await fetch(`${recording.url}/embeddings`, { method: "POST", body: "{}" });
    expect(response.status).toBe(503);
    expect(await response.json()).toEqual({ error: "overloaded" });
  });

  test("refuses a method other than POST and still records it", async () => {
    const base = upstream(() => Response.json({}));
    const recording = proxy(`${base}/v1`);
    const response = await fetch(`${recording.url}/models`);
    await response.arrayBuffer();
    expect(response.status).toBe(405);
    expect(recording.seen()).toEqual({ requests: 1, with_authorization: 0, paths: ["/v1/models"] });
  });
});

describe("server settings", () => {
  test("embeddings go to the proxy with no key, both generation lanes are pinned", () => {
    expect(sidecarConfig("http://127.0.0.1:9/v1", "granite", "gpt-x")).toEqual({
      COGNIGRAPH_EMBEDDING_PROVIDER: "openai",
      COGNIGRAPH_EMBEDDING_BASE_URL: "http://127.0.0.1:9/v1",
      COGNIGRAPH_EMBEDDING_MODEL: "granite",
      COGNIGRAPH_EMBEDDING_API_KEY: "",
      COGNIGRAPH_COMPLETION_PROVIDER: "openai",
      COGNIGRAPH_COMPLETION_MODEL: "gpt-x",
      COGNIGRAPH_SIDEVIEWS_PROVIDER: "openai",
      COGNIGRAPH_SIDEVIEWS_MODEL: "gpt-x",
    });
  });

  test("a named completion endpoint comes from PREFIX_URL and PREFIX_KEY of the harness environment", () => {
    const env = { DS_URL: "https://compat.example/v1", DS_KEY: "k-1", OTHER: "x" };
    expect(completionEndpoint(env, "DS")).toEqual({
      OPENAI_BASE_URL: "https://compat.example/v1",
      OPENAI_API_KEY: "k-1",
    });
    expect(completionEndpoint(env, null)).toEqual({});
  });

  test("a named completion endpoint must have both settings, and never names the key in the error", () => {
    expect(() => completionEndpoint({ DS_URL: "https://compat.example/v1" }, "DS")).toThrow(
      "DS_URL and DS_KEY must both be set",
    );
    expect(() => completionEndpoint({ DS_KEY: "k-1" }, "DS")).toThrow("DS_URL and DS_KEY");
    expect(() => completionEndpoint({ DS_URL: "", DS_KEY: "k-1" }, "DS")).toThrow(
      "DS_URL and DS_KEY",
    );
    let message = "";
    try {
      completionEndpoint({ DS_KEY: "k-secret" }, "DS");
    } catch (error) {
      message = (error as Error).message;
    }
    expect(message).not.toContain("k-secret");
  });

  test("the log must name the separate embedding endpoint and the pinned model on both lanes", () => {
    expect(logChecks([SIDECAR_LINE, ...lanes("gpt-x")], "gpt-x")).toEqual({
      separate_endpoint: true,
      pinned_lanes: true,
    });
    expect(logChecks(lanes("gpt-x"), "gpt-x").separate_endpoint).toBe(false);
    expect(logChecks([SIDECAR_LINE, ...lanes("gpt-x")], "gpt-x-mini").pinned_lanes).toBe(false);
    expect(logChecks([SIDECAR_LINE, lanes("gpt-x")[0] as string], "gpt-x").pinned_lanes).toBe(
      false,
    );
  });
});

describe("checks", () => {
  test("records passing and failing checks and stops at the first failure", () => {
    const checks = new Checks();
    checks.check(true, "first");
    expect(() => checks.check(0, "second")).toThrow(CheckFailed);
    expect(checks.results).toEqual([
      { check: "first", ok: true },
      { check: "second", ok: false },
    ]);
    expect(checks.passed()).toBe(false);
  });

  test("an empty run has not passed", () => {
    expect(new Checks().passed()).toBe(false);
  });
});

describe("hybrid outcome", () => {
  const hit = (target: string, top3: string[], skipped: Record<string, string> = {}) => ({
    question: "q",
    target,
    top3,
    skipped,
  });

  test("counts targets in the top three and allows one miss", () => {
    const hits = [
      hit("a", ["a"]),
      hit("b", ["x", "b"]),
      hit("c", ["x", "y", "c"]),
      hit("d", ["d"]),
      hit("e", ["x", "y", "z"]),
    ];
    expect(hybridOutcome(hits)).toEqual({ found: 4, total: 5, enough: true, none_skipped: true });
  });

  test("two misses are not enough", () => {
    const hits = [hit("a", ["a"]), hit("b", []), hit("c", ["x"]), hit("d", ["d"]), hit("e", ["e"])];
    expect(hybridOutcome(hits).enough).toBe(false);
  });

  test("a skipped leg fails even when every target is found", () => {
    const hits = [hit("a", ["a"], { side_views: "skipped: dimension mismatch" })];
    expect(hybridOutcome(hits)).toEqual({ found: 1, total: 1, enough: true, none_skipped: false });
  });

  test("no questions is not enough", () => {
    expect(hybridOutcome([]).enough).toBe(false);
  });

  test("the question set covers both kits and a non-English question", () => {
    expect(QUESTIONS.length).toBe(5);
    expect(new Set(QUESTIONS.map(([, target]) => target.split("-")[0])).size).toBe(2);
    expect(
      QUESTIONS.some(([question]) => [...question].some((c) => (c.codePointAt(0) ?? 0) > 127)),
    ).toBe(true);
  });

  test("document keys drop only the collection", () => {
    expect(documentKey("case_notes/digital-1")).toBe("digital-1");
    expect(documentKey("case_notes/a/b")).toBe("a/b");
    expect(documentKey("bare")).toBe("bare");
  });
});

describe("arguments", () => {
  const required = ["--bin", "b", "--env-dir", "e", "--sidecar-url", "u", "--model", "m"];

  test("defaults", () => {
    const args = parseArgs([...required, "--out", "o"]);
    expect(args.dims).toBe(768);
    expect(args.count).toBe(6);
    expect(args.completionModel).toBe("gpt-5.6-luna");
    expect(args.sidecarUrl).toBe("u");
    expect(args.bin.endsWith("/b")).toBe(true);
    expect(args.envDir.endsWith("/e")).toBe(true);
    expect(args.completionEnv).toBeNull();
  });

  test("overrides", () => {
    const args = parseArgs([
      ...required,
      "--out",
      "o",
      "--dims",
      "384",
      "--count",
      "2",
      "--completion-model",
      "gpt-y",
      "--completion-env",
      "DASHSCOPE_API",
    ]);
    expect([args.dims, args.count, args.completionModel, args.completionEnv]).toEqual([
      384,
      2,
      "gpt-y",
      "DASHSCOPE_API",
    ]);
  });

  test("every required flag is required", () => {
    for (let drop = 0; drop < required.length; drop += 2) {
      const argv = [...required.slice(0, drop), ...required.slice(drop + 2), "--out", "o"];
      expect(() => parseArgs(argv)).toThrow(`${required[drop]} is required`);
    }
    expect(() => parseArgs(required)).toThrow("--out is required");
  });

  test("refuses unknown flags, a flag without a value and non-integer numbers", () => {
    expect(() => parseArgs([...required, "--out", "o", "--runs", "3"])).toThrow(
      "unknown argument --runs",
    );
    expect(() => parseArgs([...required, "--out"])).toThrow("unknown argument --out");
    expect(() => parseArgs([...required, "--out", "o", "--dims", "7.5"])).toThrow(
      "--dims must be a positive integer",
    );
    expect(() => parseArgs([...required, "--out", "o", "--completion-env", "lower-case"])).toThrow(
      "--completion-env must be an environment variable prefix",
    );
    expect(() => parseArgs([...required, "--out", "o", "--count", "0"])).toThrow(
      "--count must be a positive integer",
    );
  });
});
