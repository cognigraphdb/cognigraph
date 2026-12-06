// The side-view gap measurement harness ablates exactly the rules behind a
// kit's expected facts, classifies candidates against the kit's evaluation,
// judges review survival from evaluation deltas, keeps secrets out of saved
// logs, aggregates repetitions without hiding variance and records every
// exchange. Expected strings come from CPython where Python formatting matters.
import { afterEach, describe, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  Api,
  ablate,
  classify,
  isoUtc,
  judge,
  modelsMatch,
  parseArgs,
  parseFact,
  providerLines,
  SECRET_SHAPED,
  serverEnv,
  summarize,
} from "../../docs/verification/harnesses/sideview-gap-measurement";
import { dumps, pyRound } from "../lib/pyjson";
import { rejects } from "./rejects";

const rule = (source: string, relation: string, target: string, triggers = ["a trigger"]) => ({
  source,
  relation,
  target,
  when_any: [...triggers],
});
const SPACE = {
  id: "forensics",
  entities: [],
  relation_rules: [
    rule("A", "USES", "B"),
    rule("A", "USES", "B", ["second copy"]),
    rule("B", "RUNS", "C"),
    rule("C", "SEES", "D", ["{source} sees {target}"]),
  ],
};
const SPEC = {
  space_id: "case:x",
  questions: [
    {
      id: "q1",
      expected_facts: ["A --USES--> B", "C --SEES--> D"],
      forbidden_facts: ["B --RUNS--> C"],
    },
    { id: "q2", expected_facts: ["A --USES--> B"], forbidden_facts: [] },
  ],
};

describe("ablation", () => {
  test("blanks every rule behind an expected fact and nothing else", () => {
    const original = structuredClone(SPACE);
    const [ablated, report] = ablate(SPACE, SPEC);
    expect(SPACE).toEqual(original);
    expect(
      ablated.relation_rules.map((r: (typeof SPACE.relation_rules)[0]) => [
        r.source,
        r.relation,
        r.target,
        r.when_any,
      ]),
    ).toEqual([
      ["A", "USES", "B", []],
      ["A", "USES", "B", []],
      ["B", "RUNS", "C", ["a trigger"]],
      ["C", "SEES", "D", []],
    ]);
    expect(report).toEqual({ ablated_rules: 3, expected_facts: 2, expected_without_rule: [] });
  });

  test("an expected fact without a rule is reported, not invented", () => {
    const [ablated, report] = ablate(SPACE, {
      space_id: "s",
      questions: [{ id: "q", expected_facts: ["X --R--> Y"] }],
    });
    expect(ablated.relation_rules).toEqual(SPACE.relation_rules);
    expect(report.expected_without_rule).toEqual(["X --R--> Y"]);
  });

  test("malformed fact lines are refused", () => {
    expect(() =>
      ablate(SPACE, { space_id: "s", questions: [{ id: "q", expected_facts: ["not a fact"] }] }),
    ).toThrow("not `A --REL--> B`");
  });

  test("two spellings of one fact count once and report the last spelling", () => {
    const spec = { questions: [{ expected_facts: ["X --R--> Y", "  X  --R-->  Y "] }] };
    const [, report] = ablate(SPACE, spec);
    expect(report).toEqual({
      ablated_rules: 0,
      expected_facts: 1,
      expected_without_rule: ["  X  --R-->  Y "],
    });
    expect(parseFact("  X  --R-->  Y ")).toEqual(["X", "R", "Y"]);
  });

  test("a space without rules and a spec without questions are empty, not errors", () => {
    expect(ablate({ id: "s" }, {})).toEqual([
      { id: "s" },
      { ablated_rules: 0, expected_facts: 0, expected_without_rule: [] },
    ]);
  });
});

describe("classification", () => {
  test("each candidate lands in exactly one class", () => {
    const missing = new Set(["A --USES--> B"]);
    expect(classify("A --USES--> B", SPEC, missing)).toBe("missing_expected");
    expect(classify("C --SEES--> D", SPEC, missing)).toBe("present_expected");
    expect(classify("B --RUNS--> C", SPEC, missing)).toBe("forbidden");
    expect(classify("D --NEAR--> A", SPEC, missing)).toBe("outside_evaluation");
  });
});

describe("survival", () => {
  const base = { missing: ["A --USES--> B", "C --SEES--> D"], violations: [] as string[] };
  test("a proposal survives only by adding expected facts without violations", () => {
    expect(judge(base, { missing: ["C --SEES--> D"], violations: [] })).toEqual({
      added_expected: ["A --USES--> B"],
      new_violations: [],
      survived: true,
    });
  });

  test("no gain or any new violation fails review", () => {
    expect(judge(base, { ...base }).survived).toBe(false);
    const verdict = judge(base, { missing: [], violations: ["B --RUNS--> C"] });
    expect(verdict.new_violations).toEqual(["B --RUNS--> C"]);
    expect(verdict.survived).toBe(false);
  });

  test("a pre-existing violation is not blamed on the proposal", () => {
    expect(
      judge(
        { missing: ["A --USES--> B"], violations: ["B --RUNS--> C"] },
        { missing: [], violations: ["B --RUNS--> C"] },
      ).survived,
    ).toBe(true);
  });
});

describe("log redaction", () => {
  test("keeps only provider lines and masks secret-shaped tokens", () => {
    const log = [
      'INFO Completion provider configured model="gpt-5.6-luna"',
      'INFO Side-view generation provider configured model="gpt-5.6-luna"',
      "INFO Embedding provider: OpenAI",
      "DEBUG request header authorization=Bearer sk-proj-abcdefghijklmnop",
      "INFO something unrelated sk-live-0123456789abcdef",
      "WARN Completion provider configured key=sk-abcdefghijklmnopqrstu",
    ].join("\n");
    const lines = providerLines(log);
    expect(lines).toHaveLength(4);
    expect(lines.every((line) => !line.includes("sk-"))).toBe(true);
    expect(lines.at(-1)).toContain("[redacted]");
    expect(providerLines("  Review judge ready  \r\n")).toEqual(["Review judge ready"]);
  });

  test("ordinary words are not mistaken for keys", () => {
    for (const text of ["skyscrapers-and-bridges", "risk-assessment-report", "pk-12", "AIzaleas"]) {
      expect(SECRET_SHAPED.test(text)).toBe(false);
    }
    expect(SECRET_SHAPED.test(`AIza${"x".repeat(35)}`)).toBe(true);
    expect(SECRET_SHAPED.test(`rk-${"a".repeat(16)}`)).toBe(true);
    expect(SECRET_SHAPED.test(`rk-${"a".repeat(15)}`)).toBe(false);
  });

  test("a key glued to a non-ASCII letter is still masked", () => {
    // Python's Unicode \b skipped this one; masking more is the safe direction.
    expect(providerLines(`Embedding provider: ésk-${"a".repeat(20)}`)).toEqual([
      "Embedding provider: é[redacted]",
    ]);
  });

  test("terminal colour codes are stripped before matching", () => {
    const log =
      '\x1b[2m2026\x1b[0m \x1b[32m INFO\x1b[0m Completion provider configured \x1b[3mmodel\x1b[0m\x1b[2m=\x1b[0m"gpt-5.6-luna"\n' +
      '\x1b[32m INFO\x1b[0m Side-view generation provider configured \x1b[3mmodel\x1b[0m\x1b[2m=\x1b[0m"gpt-5.6-luna"';
    const lines = providerLines(log);
    expect(lines.every((line) => !line.includes("\x1b"))).toBe(true);
    expect(modelsMatch(lines, "gpt-5.6-luna")).toBe(true);
  });

  test("the model check requires both generation lanes on the authorized model", () => {
    const good = [
      'Completion provider configured model="gpt-5.6-luna"',
      "Side-view generation provider configured model=gpt-5.6-luna",
    ];
    expect(modelsMatch(good, "gpt-5.6-luna")).toBe(true);
    expect(modelsMatch(good.slice(0, 1), "gpt-5.6-luna")).toBe(false);
    expect(
      modelsMatch(
        [good[0] as string, "Side-view generation provider configured model=gpt-5.6-terra"],
        "gpt-5.6-luna",
      ),
    ).toBe(false);
    // The model name is literal text: its dots match only dots, and a longer name is another model.
    expect(modelsMatch(good, "gpt-5x6-luna")).toBe(false);
    expect(
      modelsMatch(
        good.map((line) => line.replace("5.6", "5x6")),
        "gpt-5.6-luna",
      ),
    ).toBe(false);
    // Every line of a lane must name the model, not just one of them.
    expect(
      modelsMatch([...good, "Completion provider configured model=gpt-5.6-terra"], "gpt-5.6-luna"),
    ).toBe(false);
    expect(
      modelsMatch(
        ["Completion provider configured model=gpt-5.6-luna-pro", good[1] as string],
        "gpt-5.6-luna",
      ),
    ).toBe(false);
    expect(
      modelsMatch(
        ["Completion provider configured model=gpt-5.6-luna, x", good[1] as string],
        "gpt-5.6-luna",
      ),
    ).toBe(true);
  });
});

describe("summary", () => {
  test("reports every repetition and the range, with Python's rounded mean", () => {
    const runs = [
      { kit: "bravo", metrics: { candidates: 3, survived: 2 } },
      { kit: "bravo", metrics: { candidates: 5, survived: 2 } },
      { kit: "alpha", metrics: { candidates: 1, survived: 0 } },
    ];
    const summary = summarize(runs);
    expect(dumps(summary.bravo?.candidates)).toBe(
      '{"runs": [3, 5], "min": 3, "max": 5, "mean": 4.0}',
    );
    expect(summary.bravo?.survived?.runs).toEqual([2, 2]);
    expect(dumps(summary.alpha?.candidates?.mean)).toBe("1.0");
    expect(summarize([])).toEqual({});
    const thirds = summarize([1, 2, 2].map((n) => ({ kit: "k", metrics: { m: n } })));
    expect(dumps(thirds.k?.m?.mean)).toBe("1.667");
  });

  test("round(x, 3) as CPython rounds: exact binary value, ties to even", () => {
    const cases: [number, number][] = [
      [0.0625, 0.062],
      [-0.0625, -0.062],
      [4.0625, 4.062],
      [4.0635, 4.064],
      [1.0005, 1.0],
      [0.0005, 0.001],
      [2.675, 2.675],
      [1 / 3, 0.333],
      [2 / 3, 0.667],
      [10 / 3, 3.333],
      [0.1235, 0.123],
      [0.1245, 0.124],
      [123.4565, 123.457],
      [1e-7, 0],
    ];
    for (const [value, rounded] of cases) expect(pyRound(value, 3)).toBe(rounded);
    // Exact ties go to the even digit; a value just above a tie only past the
    // twentieth decimal still rounds up.
    expect([pyRound(0.375, 2), pyRound(0.125, 2), pyRound(2.5, 0), pyRound(3.5, 0)]).toEqual([
      0.38, 0.12, 2, 4,
    ]);
    expect(pyRound(0.00005, 4)).toBe(0.0001);
  });
});

describe("timestamps", () => {
  test("as datetime.isoformat() writes UTC", () => {
    expect(isoUtc(new Date(Date.UTC(2026, 11, 6, 1, 2, 3, 123)))).toBe(
      "2026-12-06T01:02:03.123000+00:00",
    );
    expect(isoUtc(new Date(Date.UTC(2026, 11, 6, 1, 2, 3, 0)))).toBe("2026-12-06T01:02:03+00:00");
    expect(isoUtc(new Date(Date.UTC(2026, 11, 6, 1, 2, 3, 5)))).toBe(
      "2026-12-06T01:02:03.005000+00:00",
    );
  });
});

describe("exchanges", () => {
  const servers: { stop: (force: boolean) => void }[] = [];
  afterEach(() => {
    for (const server of servers.splice(0)) server.stop(true);
  });
  function fake(handler: (request: Request, body: string) => Response) {
    const seen: {
      method: string;
      path: string;
      body: string;
      auth: string | null;
      key: string | null;
    }[] = [];
    const server = Bun.serve({
      hostname: "127.0.0.1",
      port: 0,
      async fetch(request) {
        const body = await request.text();
        const url = new URL(request.url);
        seen.push({
          method: request.method,
          path: url.pathname + url.search,
          body,
          auth: request.headers.get("authorization"),
          key: request.headers.get("idempotency-key"),
        });
        return handler(request, body);
      },
    });
    servers.push(server);
    return { base: `http://127.0.0.1:${server.port}`, seen };
  }

  test("every exchange is recorded, login credentials and tokens redacted", async () => {
    const server = fake((request) =>
      new URL(request.url).pathname === "/api/auth/login"
        ? Response.json({ token: "tok-1" })
        : Response.json({ confidence: 0.5, n: 2.0 }),
    );
    const record: unknown[] = [];
    const api = new Api(server.base, record);
    api.token = (
      await api.call("POST", "/api/auth/login", { username: "admin", password: "pw" })
    ).token;
    const result = await api.call("POST", "/api/neurons", { id: "n1" }, [200], {
      "Idempotency-Key": "k1",
    });
    expect(dumps(result)).toBe('{"confidence": 0.5, "n": 2}');
    expect(server.seen[1]).toMatchObject({ auth: "Bearer tok-1", key: "k1", body: '{"id": "n1"}' });
    expect(record).toEqual([
      {
        method: "POST",
        path: "/api/auth/login",
        status: 200,
        request: { username: "admin" },
        response: { token: "[redacted]" },
      },
      {
        method: "POST",
        path: "/api/neurons",
        status: 200,
        request: { id: "n1" },
        response: result,
      },
    ]);
  });

  test("an unexpected status is recorded first, then raised; listed statuses pass", async () => {
    const server = fake(() => Response.json({ error: "no" }, { status: 400 }));
    const record: { status: number; response: unknown }[] = [];
    const api = new Api(server.base, record);
    (await rejects(api.call("GET", "/api/jobs/x"))).toThrow("GET /api/jobs/x -> 400");
    expect(record[0]).toMatchObject({ status: 400, response: { error: "no" } });
    expect(await api.call("POST", "/api/sideviews/generate", { collection: "c" }, [400])).toEqual({
      error: "no",
    });
    expect(server.seen[1]?.auth).toBeNull();
  });

  test("request bodies are ASCII-escaped, as json.dumps sends them", async () => {
    const server = fake(() => Response.json({}));
    await new Api(server.base, []).call("POST", "/api/documents", { text: "Müller ✓", n: 1.0 });
    expect(server.seen[0]?.body).toBe('{"text": "M\\u00fcller \\u2713", "n": 1}');
  });

  test("an integral float in a response stays a float", async () => {
    const server = fake(() => new Response('{"n": 2.0, "big": 9007199254740993}'));
    const result = await new Api(server.base, []).call("GET", "/api/jobs/j");
    expect(dumps(result)).toBe('{"n": 2.0, "big": 9007199254740993}');
  });

  test("an empty body is recorded as null", async () => {
    const server = fake(() => new Response(null, { status: 200 }));
    const record: { response: unknown }[] = [];
    expect(await new Api(server.base, record).call("DELETE", "/x")).toBeNull();
    expect(record[0]?.response).toBeNull();
  });
});

describe("server environment", () => {
  const inherited = {
    PATH: "/bin",
    HOME: "/h",
    TMPDIR: "/t",
    OPENAI_API_KEY: "sk-owner",
    COGNIGRAPH_DATA_DIR: "/owner",
  };

  test("only PATH, HOME and TMPDIR are inherited; storage roots are blanked or temporary", () => {
    const env = serverEnv(inherited, 4321, "/store", true, "m-1");
    expect(env.PATH).toBe("/bin");
    expect(env.HOME).toBe("/h");
    expect(env.TMPDIR).toBe("/t");
    expect(env.OPENAI_API_KEY).toBeUndefined();
    expect(env).toMatchObject({
      COGNIGRAPH_PORT: "4321",
      COGNIGRAPH_HOST: "127.0.0.1",
      COGNIGRAPH_AUTH_ENABLED: "true",
      COGNIGRAPH_NATIVE_PATH: "/store/sideview.redb",
      COGNIGRAPH_DATA_DIR: "",
      COGNIGRAPH_ARTIFACT_CAS_ROOT: "",
      COGNIGRAPH_ARTIFACT_SOURCE: "disabled",
      COGNIGRAPH_M26_LIVE_FIXTURE_DIR: "",
      COGNIGRAPH_GOVERNANCE_ROOT_PUBLIC_KEY: "",
      COGNIGRAPH_JUDGE_MODEL: "",
      COGNIGRAPH_JUDGE_PARTNER_MODEL: "",
      COGNIGRAPH_LOG_FORMAT: "text",
    });
    expect(env.COGNIGRAPH_ADMIN_PASSWORD).toBe(env.COGNIGRAPH_HOST_ADMIN_PASSWORD);
    expect(env.COGNIGRAPH_JWT_SECRET?.length).toBeGreaterThanOrEqual(32);
    expect(serverEnv({}, 1, "/s", false, "m").PATH).toBeUndefined();
  });

  test("a measurement pins both generation lanes to the model and leaves embeddings alone", () => {
    const env = serverEnv(inherited, 1, "/s", true, "m-1");
    expect(env).toMatchObject({
      COGNIGRAPH_COMPLETION_PROVIDER: "openai",
      COGNIGRAPH_COMPLETION_MODEL: "m-1",
      COGNIGRAPH_SIDEVIEWS_PROVIDER: "openai",
      COGNIGRAPH_SIDEVIEWS_MODEL: "m-1",
    });
    expect("COGNIGRAPH_EMBEDDING_PROVIDER" in env).toBe(false);
    expect("GEMINI_API_KEY" in env).toBe(false);
  });

  test("a preflight blanks both keys and the embedding provider and pins no model", () => {
    const env = serverEnv(inherited, 1, "/s", false, "m-1");
    expect(env).toMatchObject({
      COGNIGRAPH_EMBEDDING_PROVIDER: "none",
      OPENAI_API_KEY: "",
      GEMINI_API_KEY: "",
    });
    expect("COGNIGRAPH_COMPLETION_MODEL" in env).toBe(false);
    expect("COGNIGRAPH_SIDEVIEWS_PROVIDER" in env).toBe(false);
  });
});

describe("arguments", () => {
  const HARNESS = `${import.meta.dir}/../../docs/verification/harnesses/sideview-gap-measurement.ts`;

  test("defaults as the Python harness had them; paths resolved", () => {
    const args = parseArgs(["--bin", "bins", "--out", "o", "--preflight"]);
    expect(args).toEqual({
      bin: `${process.cwd()}/bins`,
      envDir: null,
      model: "gpt-5.6-luna",
      kits: ["alpha", "bravo"],
      runs: 3,
      count: 12,
      preflight: true,
      out: "o",
    });
    const full = parseArgs([
      "--bin",
      "/b",
      "--env-dir",
      "/e",
      "--out",
      "o",
      "--kits",
      "bravo",
      "--runs",
      "2",
      "--count",
      "5",
      "--model",
      "m",
    ]);
    expect(full).toMatchObject({
      envDir: "/e",
      kits: ["bravo"],
      runs: 2,
      count: 5,
      model: "m",
      preflight: false,
    });
  });

  test("missing or malformed arguments exit 2 before anything runs", () => {
    // Run from a scratch folder: a regression that gets past the checks
    // writes its output there, and the folder must stay empty.
    const scratch = mkdtempSync(join(tmpdir(), "sideview-args-"));
    try {
      for (const argv of [
        ["--bin", "/b", "--preflight"],
        ["--out", "o", "--preflight"],
        ["--bin", "/b", "--out", "o"],
        ["--bin", "/b", "--out", "o", "--preflight", "--runs", "x"],
        ["--bin", "/b", "--out", "o", "--preflight", "--extra"],
        ["--bin", "/b", "--out", "o", "--preflight", "--count"],
      ]) {
        const result = Bun.spawnSync(["bun", HARNESS, ...argv], {
          cwd: scratch,
          stdout: "pipe",
          stderr: "pipe",
        });
        expect([argv.join(" "), result.exitCode]).toEqual([argv.join(" "), 2]);
      }
      expect(readdirSync(scratch)).toEqual([]);
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });
});

describe("cleanup", () => {
  test("a binary that cannot start leaves no temporary folders behind", () => {
    const scratch = mkdtempSync(join(tmpdir(), "sideview-cleanup-"));
    try {
      const temp = join(scratch, "tmp");
      mkdirSync(temp);
      const result = Bun.spawnSync(
        [
          "bun",
          `${import.meta.dir}/../../docs/verification/harnesses/sideview-gap-measurement.ts`,
          "--bin",
          join(scratch, "missing"),
          "--preflight",
          "--out",
          join(scratch, "out"),
          "--kits",
          "alpha",
        ],
        { cwd: scratch, env: { ...process.env, TMPDIR: temp }, stdout: "pipe", stderr: "pipe" },
      );
      expect(result.exitCode).toBe(1);
      expect(readdirSync(join(scratch, "out"))).toEqual(["failed-alpha-1.json"]);
      expect(readdirSync(temp)).toEqual([]);
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });
});
