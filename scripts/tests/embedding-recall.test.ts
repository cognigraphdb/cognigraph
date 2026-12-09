// The embedding recall benchmark selects distinct drugs deterministically,
// chunks labels without losing text, refuses queries that leak a drug name,
// reads ranks only from the legs being measured, reports metrics with
// reproducible bootstrap intervals and retries only provider throttling.
// Expected values and the report fixture were produced by the earlier Python
// harness under CPython 3.13.
import { afterEach, describe, expect, test } from "bun:test";
import {
  cpSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  Api,
  bootstrapCi,
  CONFIGS,
  chunkLabel,
  dimensionsLogged,
  drugKey,
  EMBEDDER_SETTINGS,
  EMBEDDERS,
  embeddingEndpoint,
  fakeEmbedding,
  fold,
  HOSTED_ENDPOINTS,
  leaks,
  metrics,
  nameTokens,
  pairedDelta,
  parseArgs,
  providerBatchFor,
  rankOf,
  requestedDimensions,
  SIDECAR_EMBEDDERS,
  searchBody,
  selectLabels,
  serverEnv,
  storedDimensions,
  summarize,
  transient,
  writeReport,
} from "../../docs/verification/harnesses/embedding-recall-benchmark";
import { dumps, floatRepr, PyFloat } from "../lib/pyjson";
import { rejects } from "./rejects";

const FIXTURE = join(import.meta.dir, "fixtures/embedding-recall");

describe("drug keys", () => {
  test("first ingredient word before the labeler", () => {
    expect(drugKey("BETAMETHASONE DIPROPIONATE CREAM, AUGMENTED [SUN PHARMA]")).toBe(
      "BETAMETHASONE",
    );
    expect(drugKey("Lipitor (atorvastatin calcium) tablet [Pfizer]")).toBe("LIPITOR");
    expect(drugKey("  [ODD] ")).toBe("");
    // A word starts with a letter; digits and hyphens may follow.
    expect(drugKey("7-UP syrup [Y]")).toBe("UP");
    expect(drugKey("B12-Complex tablet [V]")).toBe("B12-COMPLEX");
    expect(drugKey("Co-Trimoxazole DS")).toBe("CO-TRIMOXAZOLE");
  });

  test("name tokens drop dosage forms, salts and short words", () => {
    expect(nameTokens("AMITRIPTYLINE HCL TABLET, FILM COATED [DIRECT_RX]")).toEqual(
      new Set(["AMITRIPTYLINE"]),
    );
    expect(nameTokens("Lipitor (atorvastatin calcium) tablet [Pfizer]")).toEqual(
      new Set(["LIPITOR", "ATORVASTATIN"]),
    );
    expect(
      [...nameTokens("Co-Trimoxazole DS (sulfamethoxazole-trimethoprim) [X-Labs]")].sort(),
    ).toEqual(["CO-TRIMOXAZOLE", "SULFAMETHOXAZOLE-TRIMETHOPRIM"]);
  });
});

describe("selection", () => {
  const rows = [
    "ALPHA TABLET [A]",
    "ALPHA CAPSULE [B]",
    "BETA CREAM [C]",
    "GAMMA HCL TABLET [D]",
    "DELTA [E]",
  ].map((title, i) => ({ set_id: `s${i}`, title }));
  const all = () => true;

  test("rank is seeded and distinct by drug", () => {
    const first = selectLabels(rows, "seed-1", 3, all);
    expect(selectLabels([...rows].reverse(), "seed-1", 3, all)).toEqual(first);
    const keys = first.map((id) => drugKey(rows.find((r) => r.set_id === id)?.title ?? ""));
    expect(new Set(keys).size).toBe(keys.length);
    expect(selectLabels(rows, "seed-2", 3, all)).not.toEqual(first);
  });

  test("the order is the SHA-256 of seed:set_id, as the Python selection ranked it", () => {
    expect(selectLabels(rows, "seed-1", 4, all)).toEqual(["s0", "s4", "s3", "s2"]);
  });

  test("ineligible labels are skipped and short supply is an error", () => {
    expect(selectLabels(rows, "s", 2, (row) => row.set_id !== "s2")).not.toContain("s2");
    // Excluding the first-ranked label frees its drug for the next label of the same drug.
    expect(selectLabels(rows, "seed-1", 2, (row) => row.set_id !== "s0")).toEqual(["s1", "s4"]);
    expect(() => selectLabels(rows, "s", 5, all)).toThrow(
      "only 4 eligible distinct labels, 5 requested",
    );
  });
});

describe("chunking", () => {
  test("sections split at sentences under the limit and keep every word", () => {
    const doc = {
      set_id: "x",
      sections: [
        { title: "1 INDICATIONS", text: "One two three. Four five six. Seven eight nine." },
        { title: "2 DOSAGE", text: "A".repeat(50) },
        { title: "EMPTY", text: "   " },
      ],
    };
    const chunks = chunkLabel(doc, 30);
    expect(chunks.every((c) => c.text.length <= 30)).toBe(true);
    expect(chunks.map((c) => c._key)).toEqual(
      chunks.map((_, i) => `x-${String(i).padStart(3, "0")}`),
    );
    expect(chunks.every((c) => c.document_id === "labels/x")).toBe(true);
    const joined = chunks.map((c) => c.text).join(" ");
    for (const word of ["One", "three.", "Four", "nine.", "1 INDICATIONS", "2 DOSAGE"])
      expect(joined).toContain(word);
    const dosage = chunks.filter((c) => c.section === "2 DOSAGE").map((c) => c.text);
    expect(dosage.reduce((n, t) => n + (t.split("\n")[1]?.match(/A/g)?.length ?? 0), 0)).toBe(50);
    expect(joined).not.toContain("EMPTY");
  });

  test("missing titles and texts, non-ASCII titles and long words, exactly as Python chunked them", () => {
    const doc = {
      set_id: "u",
      sections: [
        { title: " Ünïcode ", text: `Héllo wörld.  Second sentence?  Third!${" x".repeat(30)}` },
        { title: null, text: null },
        { text: `No title here. ${"y".repeat(25)}` },
      ],
    };
    const prefix = "Ünïcode\n";
    expect(chunkLabel(doc, 24).map((c) => [c._key, c.section, c.text])).toEqual([
      ["u-000", "Ünïcode", `${prefix}Héllo wörld.`],
      ["u-001", "Ünïcode", `${prefix}Second sentence?`],
      ["u-002", "Ünïcode", `${prefix}Third! x x x x x`],
      ["u-003", "Ünïcode", `${prefix}x x x x x x x x`],
      ["u-004", "Ünïcode", `${prefix}x x x x x x x x`],
      ["u-005", "Ünïcode", `${prefix}x x x x x x x x`],
      ["u-006", "Ünïcode", `${prefix}x`],
      ["u-007", "", "\nNo title here."],
      ["u-008", "", `\n${"y".repeat(23)}`],
      ["u-009", "", "\nyy"],
    ]);
  });

  test("the default limit is 2,000 characters including the section title", () => {
    const chunks = chunkLabel({ set_id: "d", sections: [{ title: "T", text: "z".repeat(4000) }] });
    expect(chunks.map((c) => c.text.length)).toEqual([2000, 2000, 6]);
  });
});

describe("leaks", () => {
  test("word prefix, accent and case insensitive", () => {
    const tokens = new Set(["ATORVASTATIN", "LIPITOR"]);
    expect(leaks("Pill like lipitor for cholesterol", tokens)).toEqual(["LIPITOR"]);
    expect(leaks("Comprimido de atorvastatína", tokens)).toEqual(["ATORVASTATIN"]);
    expect(leaks("statins for high cholesterol", tokens)).toEqual([]);
    expect(leaks("LIPITORS", tokens)).toEqual(["LIPITOR"]);
    expect(leaks("a relipitor mention", tokens)).toEqual([]);
  });

  test("compatibility forms fold first; letters without a decomposition stay apart", () => {
    expect(
      leaks("Ｌｉｐｉｔｏｒ ﬁne Æther", new Set(["LIPITOR", "FINE", "AETHER", "ÆTHER"])),
    ).toEqual(["FINE", "LIPITOR"]);
    expect(fold("Crème brûlée ﬁ")).toBe("CREME BRULEE FI");
  });
});

describe("ranks", () => {
  const results = [
    { document_id: "labels/a", score: 0.02 },
    { document_id: "labels/b", score: 0.01 },
    { document_id: "labels/c", score: 0.0 },
  ];

  test("rank is one-based and zero or missing scores do not count", () => {
    expect(rankOf("b", results)).toBe(2);
    expect(rankOf("c", results)).toBeNull();
    expect(rankOf("z", results)).toBeNull();
    expect(rankOf("b", [{ document_id: "labels/a" }, { document_id: "labels/b", score: 1 }])).toBe(
      1,
    );
  });

  test("parsed float scores count by value", () => {
    const parsed = [
      { document_id: "labels/a", score: new PyFloat(0.0) },
      { document_id: "labels/b", score: new PyFloat(0.5) },
    ];
    expect(rankOf("b", parsed)).toBe(1);
    expect(rankOf("a", parsed)).toBeNull();
  });
});

describe("metrics", () => {
  test("recall and MRR at ten", () => {
    const m = metrics([1, 3, null, 12]);
    expect(m.n).toBe(4);
    expect(m["recall@1"]).toBeCloseTo(0.25);
    expect(m["recall@5"]).toBeCloseTo(0.5);
    expect(m["recall@10"]).toBeCloseTo(0.5);
    expect(m["mrr@10"]).toBeCloseTo((1 + 1 / 3) / 4);
    expect(metrics([])).toEqual({
      n: 0,
      "recall@1": 0,
      "recall@5": 0,
      "recall@10": 0,
      "mrr@10": 0,
    });
  });

  test("bootstrap is deterministic, brackets the mean and matches Python's draws", () => {
    const values = [1.0, 0.0, 0.5, 1.0, 0.25, 0.0, 1.0, 0.5];
    const [low, high] = bootstrapCi(values, { seed: 7 });
    expect([low, high]).toEqual(bootstrapCi(values, { seed: 7 }));
    expect([low, high]).toEqual([0.25, 0.8125]);
    expect(bootstrapCi(values, { seed: 7, iters: 40 })).toEqual([0.21875, 0.8125]);
    // Means are compensated sums, as Python's sum() adds floats.
    expect(bootstrapCi([0.1, 0.1, 0.1, 0.2], { seed: 3, iters: 10 }).map(floatRepr)).toEqual([
      "0.1",
      "0.15000000000000002",
    ]);
    expect(bootstrapCi([0.5, 0.5, 0.5, 0.5, 0.5])).toEqual([0.5, 0.5]);
    // Constant values are returned as they are, not as a drawn mean.
    expect(bootstrapCi([0.1, 0.1, 0.1])).toEqual([0.1, 0.1]);
    expect(bootstrapCi([], { seed: 1 })).toEqual([0, 0]);
  });

  test("paired difference uses the same queries", () => {
    const [delta, low, high] = pairedDelta([1.0, 0.5, 0.0], [0.5, 0.5, 0.0], { seed: 1 });
    expect([delta, low, high]).toEqual([0.16666666666666666, 0.0, 0.5]);
    expect(pairedDelta(Array(10).fill(0.1), Array(10).fill(0.0), { seed: 1 })).toEqual([
      0.1, 0.1, 0.1,
    ]);
    expect(() => pairedDelta([1.0], [1.0, 0.0])).toThrow(
      "paired comparison needs the same queries",
    );
  });
});

describe("summary and report", () => {
  test("summaries round floats to four places, keep counts and order groups by key", () => {
    const ranks: Record<string, [number | null, number | null]> = {
      q1: [1, 3],
      q2: [null, 2],
      q3: [12, 1],
      q4: [5, null],
      q5: [2, 2],
    };
    const searches = [];
    for (const [id, [en, de]] of Object.entries(ranks)) {
      for (const [lang, rank] of [
        ["en", en],
        ["de", de],
      ] as const) {
        for (const config of ["vector", "vector+sv"]) {
          const shifted = config === "vector" ? rank : rank && rank > 1 ? rank - 1 : rank;
          searches.push({ id, lang, target: `t${id}`, config, rank: shifted });
        }
      }
    }
    expect(dumps(summarize(searches))).toBe(
      '{"de/vector": {"n": 5, "recall@1": 0.2, "recall@5": 0.8, "recall@10": 0.8, "mrr@10": 0.4667, "mrr@10_ci": [0.2, 0.7667], "recall@5_ci": [0.4, 1.0]}, "de/vector+sv": {"n": 5, "recall@1": 0.6, "recall@5": 0.8, "recall@10": 0.8, "mrr@10": 0.7, "mrr@10_ci": [0.3, 1.0], "recall@5_ci": [0.4, 1.0]}, "en/vector": {"n": 5, "recall@1": 0.2, "recall@5": 0.6, "recall@10": 0.6, "mrr@10": 0.34, "mrr@10_ci": [0.04, 0.7], "recall@5_ci": [0.2, 1.0]}, "en/vector+sv": {"n": 5, "recall@1": 0.4, "recall@5": 0.6, "recall@10": 0.6, "mrr@10": 0.45, "mrr@10_ci": [0.05, 0.85], "recall@5_ci": [0.2, 1.0]}}',
    );
  });

  test("report.json and report.md are byte-identical to the Python report on the same results", () => {
    const dir = mkdtempSync(join(tmpdir(), "recall-report-"));
    try {
      for (const name of readdirSync(FIXTURE).filter((n) => n.startsWith("results-"))) {
        cpSync(join(FIXTURE, name), join(dir, name));
      }
      writeReport(dir, "gemini-2");
      for (const name of ["report.json", "report.md"]) {
        expect([name, readFileSync(join(dir, name), "utf8")]).toEqual([
          name,
          readFileSync(join(FIXTURE, name), "utf8"),
        ]);
      }
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("each vector configuration has best and collapsed parent-hit variants; BM25 alone has none", () => {
    for (const base of ["vector", "vector+sv", "hybrid", "hybrid+sv"]) {
      for (const mode of ["best", "collapsed"]) {
        expect(CONFIGS[`${mode}:${base}`]).toEqual({ ...CONFIGS[base], parent_hits: mode });
      }
    }
    expect(Object.keys(CONFIGS).filter((name) => name.endsWith(":bm25"))).toEqual([]);
    for (const name of ["bm25", "vector", "vector+sv", "hybrid", "hybrid+sv", "hybrid+sv0.35"]) {
      expect(CONFIGS[name]).not.toHaveProperty("parent_hits");
    }
  });

  test("every search names its parent_hits mode, so the base configurations stay sum whatever the server's default", () => {
    for (const name of ["vector", "vector+sv", "hybrid", "hybrid+sv", "hybrid+sv0.35", "bm25"]) {
      expect(searchBody("q", name).parent_hits).toBe("sum");
    }
    for (const base of ["vector", "hybrid+sv"]) {
      for (const mode of ["best", "collapsed"]) {
        expect(searchBody("q", `${mode}:${base}`).parent_hits).toBe(mode);
      }
    }
    expect(searchBody("what dose", "hybrid").query).toBe("what dose");
    expect(searchBody("q", "hybrid").vector_weight).toEqual(CONFIGS.hybrid?.vector_weight);
  });

  test("each hybrid configuration has evidence-weighted variants under every parent_hits mode", () => {
    for (const base of ["hybrid", "hybrid+sv"]) {
      expect(CONFIGS[`evidence:${base}`]).toEqual({
        ...CONFIGS[base],
        bm25_weight_mode: "evidence",
      });
      for (const mode of ["best", "collapsed"]) {
        expect(CONFIGS[`evidence:${mode}:${base}`]).toEqual({
          ...CONFIGS[`${mode}:${base}`],
          bm25_weight_mode: "evidence",
        });
      }
    }
    expect(
      Object.keys(CONFIGS).filter(
        (name) => name.startsWith("evidence:") && !name.includes("hybrid"),
      ),
    ).toEqual([]);
  });

  test("every search names its bm25_weight_mode, so every other configuration keeps its weights as given", () => {
    for (const name of Object.keys(CONFIGS)) {
      expect(searchBody("q", name).bm25_weight_mode).toBe(
        name.startsWith("evidence:") ? "evidence" : "fixed",
      );
    }
    expect(searchBody("q", "evidence:best:hybrid").parent_hits).toBe("best");
    expect(searchBody("q", "evidence:hybrid").parent_hits).toBe("sum");
  });

  test("an evidence variant is paired with its fixed-weight configuration and with vector search", () => {
    const dir = mkdtempSync(join(tmpdir(), "recall-evidence-"));
    try {
      const fixed = [1, 3, null, 2];
      const evidence = [1, 2, 4, null];
      const vector = [2, 1, 1, 1];
      const ranks: Record<string, (number | null)[]> = {
        "best:hybrid": fixed,
        "evidence:best:hybrid": evidence,
        "best:vector": vector,
        hybrid: fixed,
        vector,
      };
      const searches = Object.entries(ranks).flatMap(([config, list]) =>
        list.map((rank, i) => ({
          id: `q${i}`,
          lang: "pt",
          target: "t",
          config,
          rank,
          top: [],
          skipped: {},
        })),
      );
      const result = { chunks: 1, side_views: 0, models: ["m"], searches, model: "m" };
      writeFileSync(join(dir, "results-x.json"), `${dumps(result)}\n`);
      writeReport(dir, "x");
      const report = JSON.parse(readFileSync(join(dir, "report.json"), "utf8"));
      const rr = (list: (number | null)[]) => list.map((r) => (r ? 1 / r : 0));
      const round = (v: number) => Math.round(v * 10000) / 10000;
      const pair = (a: (number | null)[], b: (number | null)[], seed: number) =>
        pairedDelta(rr(a), rr(b), { seed }).map(round);
      expect(report.evidence_vs_fixed).toEqual({
        "x/pt/evidence:best:hybrid": pair(evidence, fixed, 29),
      });
      expect(report.evidence_vs_vector).toEqual({
        "x/pt/evidence:best:hybrid": pair(evidence, vector, 31),
      });
      expect(Object.keys(report.parent_hits_vs_sum)).toEqual([
        "x/pt/best:hybrid",
        "x/pt/best:vector",
      ]);
      expect(readFileSync(join(dir, "report.md"), "utf8")).toContain(
        "evidence:best:hybrid: MRR@10 by language",
      );
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a variant is paired with the same embedder's sum configuration and gets its own table", () => {
    const dir = mkdtempSync(join(tmpdir(), "recall-variants-"));
    try {
      const sum = [1, 3, null, 2];
      const best = [2, 1, 1, null];
      const ranks: Record<string, (number | null)[]> = { hybrid: sum, "best:hybrid": best };
      const searches = Object.entries(ranks).flatMap(([config, list]) =>
        list.map((rank, i) => ({
          id: `q${i}`,
          lang: "en",
          target: "t",
          config,
          rank,
          top: [],
          skipped: {},
        })),
      );
      const result = { chunks: 1, side_views: 0, models: ["m"], searches, model: "m" };
      writeFileSync(join(dir, "results-x.json"), `${dumps(result)}\n`);
      writeReport(dir, "x");
      const report = JSON.parse(readFileSync(join(dir, "report.json"), "utf8"));
      const rr = (list: (number | null)[]) => list.map((r) => (r ? 1 / r : 0));
      const [delta, low, high] = pairedDelta(rr(best), rr(sum), {
        seed: 23,
      });
      const round = (v: number) => Math.round(v * 10000) / 10000;
      expect(report.parent_hits_vs_sum).toEqual({
        "x/en/best:hybrid": [round(delta), round(low), round(high)],
      });
      expect(readFileSync(join(dir, "report.md"), "utf8")).toContain(
        "best:hybrid: MRR@10 by language",
      );
      expect(readFileSync(join(dir, "report.md"), "utf8")).not.toContain("collapsed:hybrid");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("fake embeddings", () => {
  test("hashed word counts over folded lowercase words, normalized, as the Python fake wrote them", () => {
    const vector = fakeEmbedding("Tablets for Atorvastatína; tablets, dose 20mg");
    const nonzero = vector.flatMap((v, i) => (v ? [[i, floatRepr(v)]] : []));
    expect(nonzero).toEqual([
      [11, "0.2886751345948129"],
      [16, "0.2886751345948129"],
      [39, "0.2886751345948129"],
      [43, "0.8660254037844387"],
    ]);
    expect(fakeEmbedding("123 !!")).toEqual(Array(64).fill(0));
  });
});

describe("transient errors", () => {
  test("provider throttling behind a 500 is retried but real errors are not", () => {
    expect(transient(500, "Backend error: Gemini API error (429 Too Many Requests)")).toBe(true);
    expect(transient(503, "anything")).toBe(true);
    expect(transient(500, "Backend error: collection not found")).toBe(false);
    expect(transient(400, "rate limit mentioned in a validation error")).toBe(false);
    for (const code of [429, 502, 504]) expect(transient(code, "")).toBe(true);
    for (const text of [
      "Request TIMED OUT",
      "model overloaded",
      "temporarily unavailable",
      "resource exhausted",
    ]) {
      expect(transient(500, text)).toBe(true);
    }
    expect(transient(401, "429")).toBe(false);
  });
});

describe("api", () => {
  const servers: { stop: (force: boolean) => void }[] = [];
  afterEach(() => {
    for (const server of servers.splice(0)) server.stop(true);
  });
  function fake(handler: (count: number, body: string) => Response) {
    const seen: { body: string; auth: string | null }[] = [];
    const server = Bun.serve({
      hostname: "127.0.0.1",
      port: 0,
      async fetch(request) {
        const body = await request.text();
        seen.push({ body, auth: request.headers.get("authorization") });
        return handler(seen.length, body);
      },
    });
    servers.push(server);
    return { base: `http://127.0.0.1:${server.port}`, seen };
  }

  test("throttling is retried with Python's backoff and counted", async () => {
    const server = fake((n) =>
      n < 3
        ? new Response("Gemini API error (429 Too Many Requests)", { status: 500 })
        : Response.json({ ok: 2.0 }),
    );
    const sleeps: number[] = [];
    const api = new Api(server.base, async (seconds) => {
      sleeps.push(seconds);
    });
    api.token = "t";
    const result = await api.call("POST", "/api/search/hybrid", { query: "Müller" });
    expect(dumps(result)).toBe('{"ok": 2}');
    expect([api.retries, sleeps]).toEqual([2, [2, 4]]);
    expect(server.seen[0]).toEqual({ body: '{"query": "M\\u00fcller"}', auth: "Bearer t" });
  });

  test("a real error is raised at once with secret-shaped text masked", async () => {
    const key = `sk-${"a".repeat(20)}`;
    const server = fake(() => new Response(`collection not found ${key}`, { status: 500 }));
    const sleeps: number[] = [];
    const api = new Api(server.base, async (s) => {
      sleeps.push(s);
    });
    (await rejects(api.call("GET", "/x"))).toThrow(
      "GET /x -> 500: collection not found [redacted]",
    );
    expect([server.seen.length, sleeps]).toEqual([1, []]);
  });

  test("throttling that never ends raises after eight attempts", async () => {
    const server = fake(() => new Response("busy", { status: 503 }));
    const sleeps: number[] = [];
    const api = new Api(server.base, async (s) => {
      sleeps.push(s);
    });
    (await rejects(api.call("GET", "/x"))).toThrow("GET /x -> 503: busy");
    expect([server.seen.length, api.retries, sleeps]).toEqual([8, 7, [2, 4, 8, 16, 32, 60, 60]]);
  });

  test("connection failures are retried, then raised", async () => {
    const closed = fake(() => new Response());
    servers.pop()?.stop(true);
    const sleeps: number[] = [];
    const api = new Api(closed.base, async (s) => {
      sleeps.push(s);
    });
    (await rejects(api.call("GET", "/x"))).toBeInstanceOf(Error);
    expect([api.retries, sleeps]).toEqual([0, [2, 4, 8, 16, 32, 60, 60]]);
  });

  test("an integral float in a response stays a float", async () => {
    const server = fake(() => new Response('{"score": 1.0, "n": 2}'));
    expect(dumps(await new Api(server.base, async () => {}).call("GET", "/x"))).toBe(
      '{"score": 1.0, "n": 2}',
    );
  });

  test("listed statuses pass and an empty body is null", async () => {
    const server = fake((n) =>
      n === 1 ? new Response(null, { status: 202 }) : new Response("{}"),
    );
    const api = new Api(server.base, async () => {});
    expect(await api.call("POST", "/x", undefined, [202])).toBeNull();
    expect(server.seen[0]?.auth).toBeNull();
  });
});

describe("embedders", () => {
  test("each -hints embedder is its base embedder with input hints on; no other embedder sets them", () => {
    expect(EMBEDDERS["gemini-2-hints"]).toEqual(EMBEDDERS["gemini-2"]);
    expect(EMBEDDERS["qwen3-8b-sidecar-hints"]).toEqual(EMBEDDERS["qwen3-8b-sidecar"]);
    const hinted = Object.fromEntries(
      Object.entries(EMBEDDER_SETTINGS).filter(
        ([, settings]) => "COGNIGRAPH_EMBEDDING_INPUT_HINTS" in settings,
      ),
    );
    expect(hinted).toEqual({
      "gemini-2-hints": { COGNIGRAPH_EMBEDDING_INPUT_HINTS: "true" },
      "qwen3-8b-sidecar-hints": { COGNIGRAPH_EMBEDDING_INPUT_HINTS: "true" },
    });
  });

  test("each openai-large-N embedder asks text-embedding-3-large for N dimensions and sets nothing else", () => {
    for (const size of ["1536", "1024", "512", "256"]) {
      expect(EMBEDDERS[`openai-large-${size}`]).toEqual(EMBEDDERS["openai-large"]);
      expect(EMBEDDER_SETTINGS[`openai-large-${size}`]).toEqual({
        COGNIGRAPH_EMBEDDING_DIMENSIONS: size,
      });
    }
    const sized = Object.keys(EMBEDDER_SETTINGS).filter(
      (name) => "COGNIGRAPH_EMBEDDING_DIMENSIONS" in (EMBEDDER_SETTINGS[name] as object),
    );
    expect(sized.sort()).toEqual([
      "openai-large-1024",
      "openai-large-1536",
      "openai-large-256",
      "openai-large-512",
    ]);
  });

  test("requestedDimensions reads the setting, or none", () => {
    expect(requestedDimensions({ COGNIGRAPH_EMBEDDING_DIMENSIONS: "512" })).toBe(512);
    expect(requestedDimensions({ COGNIGRAPH_EMBEDDING_INPUT_HINTS: "true" })).toBeNull();
    expect(requestedDimensions({})).toBeNull();
  });

  test("storedDimensions lists each collection's distinct sizes and refuses a mismatch", () => {
    expect(storedDimensions({ label_chunks: [512, 512], sv: [512] }, 512)).toEqual({
      label_chunks: [512],
      sv: [512],
    });
    expect(storedDimensions({ label_chunks: [3072, 3072], sv: [3072] }, null)).toEqual({
      label_chunks: [3072],
      sv: [3072],
    });
    expect(() => storedDimensions({ label_chunks: [512, 3072], sv: [512] }, 512)).toThrow(
      "label_chunks",
    );
    expect(() => storedDimensions({ label_chunks: [256], sv: [3072] }, 256)).toThrow("sv");
    expect(() => storedDimensions({ label_chunks: [], sv: [256] }, 256)).toThrow("label_chunks");
    expect(() => storedDimensions({ label_chunks: [null, 256], sv: [256] }, 256)).toThrow(
      "label_chunks",
    );
    expect(() => storedDimensions({ label_chunks: [1024, 3072], sv: [3072] }, null)).toThrow(
      "label_chunks",
    );
  });

  test("dimensionsLogged requires the start line naming the requested size", () => {
    const line =
      "INFO cognigraph_server: Embedding dimensions requested from the model dimensions=512";
    expect(dimensionsLogged([line], 512)).toBe(true);
    expect(dimensionsLogged([line], 256)).toBe(false);
    expect(dimensionsLogged([line.replace("512", "5120")], 512)).toBe(false);
    expect(dimensionsLogged([], null)).toBe(true);
    expect(dimensionsLogged([line], null)).toBe(false);
  });

  test("the Qwen3 sidecar entries use the Hugging Face name, which the server recognises as Qwen3", () => {
    expect(EMBEDDERS["qwen3-8b-sidecar"]).toEqual(["openai", "Qwen/Qwen3-Embedding-8B"]);
    expect((EMBEDDERS["qwen3-8b-sidecar"] as string[])[1]?.toLowerCase()).toContain(
      "qwen3-embedding",
    );
  });

  test("the Granite R2 and Qwen3 sidecar embedders reach a sidecar through the OpenAI-compatible provider", () => {
    expect([...SIDECAR_EMBEDDERS].sort()).toEqual([
      "bge-m3-sidecar",
      "gemini-2-vertex",
      "granite-r2-311m",
      "granite-r2-97m",
      "qwen3-8b-sidecar",
      "qwen3-8b-sidecar-hints",
    ]);
    expect(EMBEDDERS["bge-m3-sidecar"]).toEqual(["openai", "BAAI/bge-m3"]);
    // Gemini on Vertex AI through the local bridge, under the model name the
    // Gemini Developer API run used.
    expect(EMBEDDERS["gemini-2-vertex"]).toEqual(["openai", "gemini-embedding-2"]);
    expect(EMBEDDERS["granite-r2-311m"]).toEqual([
      "openai",
      "ibm-granite/granite-embedding-311m-multilingual-r2",
    ]);
    expect(EMBEDDERS["granite-r2-97m"]).toEqual([
      "openai",
      "ibm-granite/granite-embedding-97m-multilingual-r2",
    ]);
  });
});

describe("embedding endpoints", () => {
  const env = { DASHSCOPE_API_URL: "https://compat.example/v1", DASHSCOPE_API_KEY: "k-1" };

  test("DashScope v4 and v3 use the OpenAI-compatible provider at the endpoint named in the environment", () => {
    expect(EMBEDDERS["dashscope-v4"]).toEqual(["openai", "text-embedding-v4"]);
    expect(EMBEDDERS["dashscope-v3"]).toEqual(["openai", "text-embedding-v3"]);
    expect(HOSTED_ENDPOINTS).toEqual({
      "dashscope-v4": { prefix: "DASHSCOPE_API", batch: 10 },
      "dashscope-v3": { prefix: "DASHSCOPE_API", batch: 10 },
    });
    expect(embeddingEndpoint("dashscope-v4", env, "http://sidecar/v1")).toEqual({
      COGNIGRAPH_EMBEDDING_BASE_URL: "https://compat.example/v1",
      COGNIGRAPH_EMBEDDING_API_KEY: "k-1",
    });
  });

  test("a sidecar embedder gets the sidecar URL and no key; a provider embedder gets nothing", () => {
    expect(embeddingEndpoint("granite-r2-311m", env, "http://sidecar/v1")).toEqual({
      COGNIGRAPH_EMBEDDING_BASE_URL: "http://sidecar/v1",
    });
    expect(embeddingEndpoint("openai-small", env, "http://sidecar/v1")).toEqual({});
    expect(embeddingEndpoint("qwen3-8b", env, "http://sidecar/v1")).toEqual({});
  });

  test("a hosted endpoint without both settings is refused without naming the key", () => {
    expect(() => embeddingEndpoint("dashscope-v3", { DASHSCOPE_API_KEY: "k-secret" }, "s")).toThrow(
      "DASHSCOPE_API_URL and DASHSCOPE_API_KEY must both be set",
    );
    expect(() =>
      embeddingEndpoint(
        "dashscope-v3",
        { DASHSCOPE_API_URL: "https://x/v1", DASHSCOPE_API_KEY: "" },
        "s",
      ),
    ).toThrow("must both be set");
    try {
      embeddingEndpoint("dashscope-v3", { DASHSCOPE_API_KEY: "k-secret" }, "s");
    } catch (error) {
      expect((error as Error).message).not.toContain("k-secret");
    }
  });

  test("provider batches: Ollama 8, a hosted endpoint its own limit, everything else 32", () => {
    expect(providerBatchFor("qwen3-8b")).toBe(8);
    expect(providerBatchFor("dashscope-v4")).toBe(10);
    expect(providerBatchFor("dashscope-v3")).toBe(10);
    expect(providerBatchFor("openai-small")).toBe(32);
    expect(providerBatchFor("qwen3-8b-sidecar")).toBe(32);
  });
});

describe("server environment", () => {
  const inherited = {
    PATH: "/bin",
    HOME: "/h",
    TMPDIR: "/t",
    OPENAI_API_KEY: "sk-owner",
    COGNIGRAPH_DATA_DIR: "/o",
  };

  test("only PATH, HOME and TMPDIR are inherited; storage roots blanked; the config wins last", () => {
    const env = serverEnv(inherited, 4321, "/store", {
      COGNIGRAPH_EMBEDDING_PROVIDER: "gemini",
      COGNIGRAPH_LOG_FORMAT: "json",
    });
    expect(env.OPENAI_API_KEY).toBeUndefined();
    expect(env).toMatchObject({
      PATH: "/bin",
      HOME: "/h",
      TMPDIR: "/t",
      COGNIGRAPH_PORT: "4321",
      COGNIGRAPH_HOST: "127.0.0.1",
      COGNIGRAPH_AUTH_ENABLED: "true",
      COGNIGRAPH_NATIVE_PATH: "/store/recall.redb",
      COGNIGRAPH_DATA_DIR: "",
      COGNIGRAPH_ARTIFACT_CAS_ROOT: "",
      COGNIGRAPH_ARTIFACT_SOURCE: "disabled",
      COGNIGRAPH_M26_LIVE_FIXTURE_DIR: "",
      COGNIGRAPH_GOVERNANCE_ROOT_PUBLIC_KEY: "",
      COGNIGRAPH_REQUEST_TIMEOUT_SECS: "1800",
      COGNIGRAPH_JWT_TTL_SECS: "86400",
      COGNIGRAPH_CGQL_MAX_SOURCE_ROWS: "0",
      COGNIGRAPH_CGQL_TIME_BUDGET_MS: "0",
      COGNIGRAPH_EMBEDDING_PROVIDER: "gemini",
      COGNIGRAPH_LOG_FORMAT: "json",
    });
    expect(env.COGNIGRAPH_ADMIN_PASSWORD).toBe(env.COGNIGRAPH_HOST_ADMIN_PASSWORD);
    expect(env.COGNIGRAPH_JWT_SECRET?.length).toBeGreaterThanOrEqual(32);
  });
});

describe("frozen inputs", () => {
  const HARNESS = join(
    import.meta.dir,
    "../../docs/verification/harnesses/embedding-recall-benchmark.ts",
  );
  const text = "Indicated for high cholesterol.";
  const sha = new Bun.CryptoHasher("sha256").update(text).digest("hex");

  function world(queries: object[], recorded = sha) {
    const root = mkdtempSync(join(tmpdir(), "recall-inputs-"));
    const temp = join(root, "tmp");
    mkdirSync(join(root, "data/documents"), { recursive: true });
    mkdirSync(join(root, "inputs"));
    mkdirSync(temp);
    const labels = [
      { set_id: "L1", title: "Lipitor tablet [P]", target: true, text_sha256: recorded },
      { set_id: "L2", title: "Zocor tablet [M]", target: false, text_sha256: sha },
    ];
    for (const label of labels) {
      writeFileSync(
        join(root, `data/documents/${label.set_id}.json`),
        JSON.stringify({
          set_id: label.set_id,
          title: label.title,
          text,
          text_sha256: sha,
          sections: [],
        }),
      );
    }
    writeFileSync(join(root, "inputs/selection.json"), JSON.stringify({ labels }));
    writeFileSync(
      join(root, "inputs/queries.jsonl"),
      queries.map((q) => `${JSON.stringify(q)}\n`).join(""),
    );
    writeFileSync(join(root, "inputs/sideviews.jsonl"), "");
    const run = () =>
      Bun.spawnSync(
        [
          "bun",
          HARNESS,
          "--inputs",
          join(root, "inputs"),
          "run",
          "--data",
          join(root, "data"),
          "--bin",
          join(root, "missing"),
          "--env-dir",
          root,
          "--embedder",
          "openai-small",
          "--out",
          join(root, "out"),
        ],
        { cwd: root, env: { ...process.env, TMPDIR: temp }, stdout: "pipe", stderr: "pipe" },
      );
    return { root, temp, run };
  }

  test("a local label whose text changed is refused before anything runs", () => {
    const { root, run } = world([], "0".repeat(64));
    try {
      const result = run();
      expect([result.exitCode, result.stderr.toString().trim()]).toEqual([
        1,
        "L1: local text differs from the frozen selection",
      ]);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("a query that names its drug, or targets an unselected label, is refused", () => {
    for (const [query, message] of [
      [
        { id: "q1", lang: "pt", target: "L1", text: "remédio como Lipitor" },
        "query q1 (pt) names the drug: ['LIPITOR']",
      ],
      [
        { id: "q2", lang: "en", target: "L9", text: "for cholesterol" },
        "query q2: target L9 is not a selected target label",
      ],
      [
        { id: "q4", lang: "en", target: "L2", text: "for cholesterol" },
        "query q4: target L2 is not a selected target label",
      ],
    ] as const) {
      const { root, run } = world([query]);
      try {
        const result = run();
        expect([result.exitCode, result.stderr.toString().trim()]).toEqual([1, message]);
      } finally {
        rmSync(root, { recursive: true, force: true });
      }
    }
  });

  test("clean inputs reach the server, and a binary that cannot start leaves no temporary folder", () => {
    const { root, temp, run } = world([
      { id: "q3", lang: "en", target: "L1", text: "for high cholesterol" },
    ]);
    try {
      const result = run();
      expect(result.exitCode).toBe(1);
      expect(result.stderr.toString()).toContain("missing/cognigraph-server");
      expect(readdirSync(temp)).toEqual([]);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

describe("arguments", () => {
  const HARNESS = join(
    import.meta.dir,
    "../../docs/verification/harnesses/embedding-recall-benchmark.ts",
  );

  test("defaults per command as the Python parser had them; paths resolved", () => {
    expect(parseArgs(["preflight", "--bin", "b"])).toMatchObject({
      command: "preflight",
      bin: join(process.cwd(), "b"),
      workers: 4,
      labels: 20,
      queries: 20,
    });
    expect(parseArgs(["report", "--results", "r"])).toMatchObject({
      reference: "gemini-2",
      results: join(process.cwd(), "r"),
    });
    expect(parseArgs(["sideviews", "--bin", "/b", "--env-dir", "/e"])).toMatchObject({
      model: "gpt-5.6-luna",
      count: 10,
    });
    expect(
      parseArgs(["run", "--bin", "/b", "--env-dir", "/e", "--embedder", "bge-m3", "--out", "/o"]),
    ).toMatchObject({
      ollamaUrl: "http://127.0.0.1:11434",
      sidecarUrl: "http://127.0.0.1:8081/v1",
      embedder: "bge-m3",
    });
    expect(
      parseArgs([
        "run",
        "--bin",
        "/b",
        "--env-dir",
        "/e",
        "--embedder",
        "granite-r2-97m",
        "--sidecar-url",
        "http://embed:80/v1",
        "--out",
        "/o",
      ]),
    ).toMatchObject({ sidecarUrl: "http://embed:80/v1" });
    const select = parseArgs(["--inputs", "/i", "select"]);
    expect([select.inputs, select.data?.endsWith("/data/dailymed-pilot")]).toEqual(["/i", true]);
    expect(parseArgs(["--inputs=/j", "preflight", "--bin=/b", "--labels=3"])).toMatchObject({
      inputs: "/j",
      bin: "/b",
      labels: 3,
    });
  });

  test("a missing, unknown or malformed argument exits 2 before anything runs", () => {
    const scratch = mkdtempSync(join(tmpdir(), "recall-args-"));
    try {
      for (const argv of [
        [],
        ["nope"],
        ["run", "--bin", "/b", "--env-dir", "/e", "--out", "o"],
        ["run", "--bin", "/b", "--env-dir", "/e", "--out", "o", "--embedder", "gpt"],
        ["preflight"],
        ["preflight", "--bin", "/b", "--labels", "x"],
        ["preflight", "--bin", "/b", "--extra", "1"],
        ["report"],
        ["brief", "--data", "d"],
        ["select", "--inputs", "/i"],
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
