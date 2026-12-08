// Side views and Semantic Neurons work end to end when embeddings come from a
// local OpenAI-compatible sidecar (Hugging Face Text Embeddings Inference)
// while completions come from a separately configured provider.
//
// One Enterprise server with a temporary store:
//
// - embeddings: `COGNIGRAPH_EMBEDDING_BASE_URL` points at a recording proxy in
//   front of the sidecar, with no embedding key. The run fails if any request
//   to the sidecar carries an `Authorization` header;
// - completions: pinned provider and model. The server runs with --env-dir as
//   its working directory and loads the provider key from the `.env` file
//   there itself; this harness never reads that file. With
//   `--completion-env PREFIX` the completion lane goes instead to any
//   OpenAI-compatible endpoint: the harness hands `PREFIX_URL` and
//   `PREFIX_KEY` from its own environment to the server as `OPENAI_BASE_URL`
//   and `OPENAI_API_KEY` (Bun loads a `.env` in the current directory).
//
// Side views: the public forensics alpha and bravo chunks become documents and
// embedded chunks; the side-view job generates, embeds and stores side views;
// hybrid search with the side-view leg must retrieve the right document for
// known questions without skipping a leg.
//
// Semantic Neurons: the bravo kit with the triggers of its expected-fact rules
// removed is ingested and evaluated, candidates come from the stored side
// views, proposals are stored, accepted, re-ingested and re-evaluated; recall
// must rise and no forbidden fact may be built.
//
//   bun docs/verification/harnesses/sidecar-embedding-validation.ts --bin DIR --env-dir CODE_DIR \
//     --sidecar-url http://127.0.0.1:8081/v1 \
//     --model ibm-granite/granite-embedding-311m-multilingual-r2 --out OUT
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { quote } from "../../../scripts/lib/probe";
import { dumps, type Json, parseTyped, splitlines } from "../../../scripts/lib/pyjson";
import { type Api, login, SIDECAR_LOG, withServer } from "./embedding-recall-benchmark";
import { ablate, judge, modelsMatch } from "./sideview-gap-measurement";

const REPO = resolve(import.meta.dir, "../../..");
const KITS = join(REPO, "fixtures/semantic-neurons");
const SOURCE = "case_notes";
const CHUNKS = "case_chunks";
const SECRET_SHAPED = /\b(?:(?:sk|pk|rk)-[A-Za-z0-9_-]{16,}|AIza[0-9A-Za-z_-]{30,})/;

/** Questions a reader would ask, with the chunk that answers them. */
export const QUESTIONS: [string, string][] = [
  ["Which vehicle was seen at the cafe later that night?", "digital_forensics_case_bravo-0004"],
  ["Who controlled the Signal account in the conversation?", "digital_forensics_case_alpha-0003"],
  [
    "What did the analysts retract about the phone and Signal?",
    "digital_forensics_case_bravo-0002",
  ],
  ["Which phone did the associate use?", "digital_forensics_case_alpha-0002"],
  ["¿Qué vehículo se vio en la cafetería?", "digital_forensics_case_bravo-0004"],
];

// ---------------------------------------------------------------- proxy

type Seen = { requests: number; with_authorization: number; paths: string[] };
export type RecordingProxy = { url: string; seen: () => Seen; stop: () => void };

/**
 * Forward POSTs to `target` (an OpenAI-compatible base URL ending in `/v1`)
 * and count every request that carries an `Authorization` header. Credentials
 * are never forwarded.
 */
export function startRecordingProxy(target: string): RecordingProxy {
  const upstream = target.replace(/\/+$/, "");
  let requests = 0;
  let withAuthorization = 0;
  const paths = new Set<string>();
  const server = Bun.serve({
    port: 0,
    hostname: "127.0.0.1",
    idleTimeout: 0,
    async fetch(request) {
      const path = new URL(request.url).pathname;
      requests++;
      paths.add(path);
      if (request.headers.has("authorization")) withAuthorization++;
      if (request.method !== "POST") return new Response("POST only", { status: 405 });
      const forwarded = await fetch(upstream + path.replace(/^\/v1/, ""), {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: await request.arrayBuffer(),
        signal: AbortSignal.timeout(600_000),
      });
      return new Response(await forwarded.arrayBuffer(), {
        status: forwarded.status,
        headers: { "Content-Type": "application/json" },
      });
    },
  });
  return {
    url: `http://127.0.0.1:${server.port}/v1`,
    seen: () => ({
      requests,
      with_authorization: withAuthorization,
      paths: [...paths].sort(),
    }),
    stop: () => server.stop(true),
  };
}

// ---------------------------------------------------------------- settings and checks

/** Embeddings through the proxy with no key; both generation lanes pinned. */
export function sidecarConfig(
  proxyUrl: string,
  model: string,
  completionModel: string,
): Record<string, string> {
  return {
    COGNIGRAPH_EMBEDDING_PROVIDER: "openai",
    COGNIGRAPH_EMBEDDING_BASE_URL: proxyUrl,
    COGNIGRAPH_EMBEDDING_MODEL: model,
    COGNIGRAPH_EMBEDDING_API_KEY: "",
    COGNIGRAPH_COMPLETION_PROVIDER: "openai",
    COGNIGRAPH_COMPLETION_MODEL: completionModel,
    COGNIGRAPH_SIDEVIEWS_PROVIDER: "openai",
    COGNIGRAPH_SIDEVIEWS_MODEL: completionModel,
  };
}

/**
 * The completion endpoint named by `prefix`: `PREFIX_URL` and `PREFIX_KEY`
 * from `env`, as the server's OpenAI settings. No prefix leaves the server's
 * own configuration in place.
 */
export function completionEndpoint(
  env: Record<string, string | undefined>,
  prefix: string | null,
): Record<string, string> {
  if (prefix === null) return {};
  const url = env[`${prefix}_URL`];
  const key = env[`${prefix}_KEY`];
  if (!url || !key) throw new Error(`${prefix}_URL and ${prefix}_KEY must both be set`);
  return { OPENAI_BASE_URL: url, OPENAI_API_KEY: key };
}

/** What the server log confirms about the configured providers. */
export function logChecks(lines: string[], completionModel: string) {
  return {
    separate_endpoint: lines.some((line) => line.includes(SIDECAR_LOG)),
    pinned_lanes: modelsMatch(lines, completionModel),
  };
}

export class CheckFailed extends Error {}

export class Checks {
  readonly results: { check: string; ok: boolean }[] = [];

  check(condition: unknown, label: string): void {
    this.results.push({ check: label, ok: Boolean(condition) });
    if (!condition) throw new CheckFailed(label);
  }

  passed(): boolean {
    return this.results.length > 0 && this.results.every((result) => result.ok);
  }
}

type Hit = { question: string; target: string; top3: string[]; skipped: Record<string, Json> };

/** Targets in the top three (one miss allowed) and whether any leg was skipped. */
export function hybridOutcome(hits: Hit[]) {
  const found = hits.filter((hit) => hit.top3.includes(hit.target)).length;
  return {
    found,
    total: hits.length,
    enough: hits.length > 0 && found >= hits.length - 1,
    none_skipped: hits.every((hit) => Object.keys(hit.skipped).length === 0),
  };
}

/** `case_notes/key` → `key`. */
export const documentKey = (id: string) => (id.includes("/") ? id.slice(id.indexOf("/") + 1) : id);

// ---------------------------------------------------------------- arguments

export type Args = {
  bin: string;
  envDir: string;
  sidecarUrl: string;
  model: string;
  dims: number;
  completionModel: string;
  completionEnv: string | null;
  count: number;
  out: string;
};

export function parseArgs(argv: string[]): Args {
  const flags = [
    "--bin",
    "--env-dir",
    "--sidecar-url",
    "--model",
    "--dims",
    "--completion-model",
    "--completion-env",
    "--count",
    "--out",
  ];
  const values: Record<string, string> = {};
  for (let i = 0; i < argv.length; i++) {
    const flag = argv[i] as string;
    if (flags.includes(flag) && argv[i + 1] !== undefined) values[flag] = argv[++i] as string;
    else throw new Error(`unknown argument ${flag}`);
  }
  for (const flag of ["--bin", "--env-dir", "--sidecar-url", "--model", "--out"]) {
    if (!values[flag]) throw new Error(`${flag} is required`);
  }
  const completionEnv = values["--completion-env"] ?? null;
  if (completionEnv !== null && !/^[A-Z][A-Z0-9_]*$/.test(completionEnv)) {
    throw new Error("--completion-env must be an environment variable prefix");
  }
  const positive = (name: string, fallback: number) => {
    const text = values[name];
    if (text === undefined) return fallback;
    if (!/^\d+$/.test(text) || Number(text) < 1)
      throw new Error(`${name} must be a positive integer`);
    return Number(text);
  };
  return {
    bin: resolve(values["--bin"] as string),
    envDir: resolve(values["--env-dir"] as string),
    sidecarUrl: values["--sidecar-url"] as string,
    model: values["--model"] as string,
    dims: positive("--dims", 768),
    completionModel: values["--completion-model"] ?? "gpt-5.6-luna",
    completionEnv,
    count: positive("--count", 6),
    out: values["--out"] as string,
  };
}

// ---------------------------------------------------------------- live run

const readJson = (relative: string) => parseTyped(readFileSync(join(KITS, relative), "utf8"));

const kitChunks = (name: string): Json[] =>
  splitlines(readFileSync(join(KITS, `chunks/${name}.chunks.jsonl`), "utf8"))
    .filter((line) => line.trim())
    .map(parseTyped);

async function waitJob(api: Api, id: string, deadline = 1_800_000): Promise<Json> {
  const started = performance.now();
  while (performance.now() - started < deadline) {
    const job = await api.call("GET", `/api/jobs/${quote(id)}`);
    if (["succeeded", "failed", "canceled"].includes(job.status)) return job;
    await Bun.sleep(5000);
  }
  throw new Error(`job ${id} did not finish`);
}

async function sideViews(api: Api, args: Args, checks: Checks, record: Record<string, Json>) {
  const chunks = [
    ...kitChunks("digital_forensics_case_alpha"),
    ...kitChunks("digital_forensics_case_bravo"),
  ];
  for (const chunk of chunks) {
    await api.call("POST", "/api/documents", {
      collection: SOURCE,
      _key: chunk.id,
      title: chunk.title ?? "",
      text: chunk.text,
    });
  }
  const embedded = await api.call("POST", "/api/documents/embed", {
    collection: CHUNKS,
    items: chunks.map((chunk) => ({
      _key: chunk.id,
      document_id: `${SOURCE}/${chunk.id}`,
      text: chunk.text,
    })),
  });
  record.embedded = { model: embedded.model, stored: embedded.stored };
  checks.check(
    embedded.model === args.model && embedded.stored === chunks.length,
    "documents embedded by the sidecar model",
  );
  const submitted = await api.call(
    "POST",
    "/api/sideviews/generate",
    { collection: SOURCE, count: args.count },
    [202],
    { "Idempotency-Key": "sidecar-validation" },
  );
  const job = await waitJob(api, submitted.job.id);
  record.sideview_job = {
    status: job.status,
    progress: job.progress ?? null,
    error: job.error ?? null,
  };
  checks.check(job.status === "succeeded", "side-view job succeeded");
  const rows: Json[] = (
    await api.call("POST", "/api/search/query", {
      query:
        "FOR s IN side_views RETURN {id: s._key, document_id: s.document_id, question: s.question, dims: s._vector.dimension}",
    })
  ).results;
  record.side_views = rows;
  const covered = new Set(rows.map((row) => row.document_id));
  checks.check(
    chunks.every((chunk) => covered.has(`${SOURCE}/${chunk.id}`)),
    "side views stored for every document",
  );
  const dims = [...new Set(rows.map((row) => row.dims))].sort();
  checks.check(
    dims.length === 1 && dims[0] === args.dims,
    `side-view vectors have ${args.dims} dimensions (got ${dumps(dims)})`,
  );
  const hits: Hit[] = [];
  for (const [question, target] of QUESTIONS) {
    const response = await api.call("POST", "/api/search/hybrid", {
      query: question,
      documents_collection: SOURCE,
      embeddings_collection: CHUNKS,
      search_fields: ["text", "title"],
      include_side_views: true,
      threshold: -1.0,
      limit: 3,
    });
    const skipped: Record<string, Json> = {};
    for (const leg of ["bm25", "side_views"]) if (leg in response) skipped[leg] = response[leg];
    hits.push({
      question,
      target,
      top3: response.results.map((row: Json) => documentKey(row.document_id)),
      skipped,
    });
  }
  record.hybrid = hits;
  const outcome = hybridOutcome(hits);
  checks.check(outcome.none_skipped, "no hybrid leg skipped");
  checks.check(
    outcome.enough,
    `hybrid search with side views finds the answer in the top 3 (${outcome.found}/${outcome.total})`,
  );
}

async function neurons(api: Api, checks: Checks, record: Record<string, Json>) {
  const [ablated, ablation] = ablate(
    readJson("space_types/digital_forensics.json"),
    readJson("evaluations/forensics_case_bravo.json"),
  );
  const spec = readJson("evaluations/forensics_case_bravo.json");
  const spaceId: string = ablated.id;
  record.ablation = ablation;
  await api.call("POST", "/api/admin/import", {
    collections: {
      space_types: { type: "document", documents: { [spaceId]: { _key: spaceId, ...ablated } } },
    },
  });
  const bravo = kitChunks("digital_forensics_case_bravo");
  const ingest = () =>
    api.call("POST", "/api/construct/ingest", { space_type: spaceId, chunks: bravo });
  const evaluate = async () => {
    const result = await api.call("POST", "/api/construct/evaluate", {
      space_type: spaceId,
      eval: spec,
    });
    return {
      found: result.recall.found as number,
      total: result.recall.total as number,
      missing: [...(result.missing as string[])].sort(),
      violations: [...(result.violations as string[])].sort(),
    };
  };
  await ingest();
  const baseline = await evaluate();
  record.baseline = baseline;
  const selection = {
    collection: SOURCE,
    documents: bravo.map((chunk) => chunk.id),
    max_candidates: 100,
  };
  const dry = await api.call("POST", "/api/construct/propose", {
    space_type: spaceId,
    side_views: { ...selection, dry_run: true },
  });
  record.dry_run = dry.side_views;
  checks.check(dry.side_views.candidates.length > 0, "side views nominate gap candidates");
  const proposal = await api.call("POST", "/api/construct/propose", {
    space_type: spaceId,
    side_views: selection,
  });
  record.proposal = proposal;
  checks.check(proposal.stored > 0, "proposals stored from side views");
  const stored: Json[] = (
    await api.call(
      "GET",
      `/api/neurons?space_type=${quote(spaceId).replaceAll("%2F", "/")}&status=proposed`,
    )
  ).neurons;
  checks.check(
    stored.length > 0 && stored.every((neuron) => neuron.proposed_from === "side_views"),
    "proposals carry side-view provenance",
  );
  for (const neuron of stored) {
    await api.call(
      "POST",
      `/api/neurons/${quote(neuron._key)}/accept`,
      { note: "sidecar validation" },
      [200, 400],
    );
  }
  await ingest();
  const repaired = await evaluate();
  record.repaired = repaired;
  record.review = judge(baseline, repaired);
  checks.check(
    repaired.found > baseline.found,
    `recall rose from ${baseline.found} to ${repaired.found} of ${repaired.total}`,
  );
  checks.check(repaired.violations.length === 0, "no forbidden fact built");
}

export async function validate(args: Args, checks: Checks, record: Record<string, Json>) {
  const proxy = startRecordingProxy(args.sidecarUrl);
  try {
    const config = {
      ...sidecarConfig(proxy.url, args.model, args.completionModel),
      ...completionEndpoint(process.env, args.completionEnv),
    };
    record.completion_endpoint = args.completionEnv
      ? new URL(config.OPENAI_BASE_URL as string).host
      : "server configuration";
    await withServer(join(args.bin, "cognigraph-server"), args.envDir, config, async (server) => {
      const lines = server.logLines().filter((line) => line.toLowerCase().includes("provider"));
      record.provider_lines = lines;
      const logged = logChecks(lines, args.completionModel);
      checks.check(logged.separate_endpoint, "embeddings use the separate endpoint");
      checks.check(logged.pinned_lanes, "completions and side views keep their own pinned model");
      const api = await login(server.base);
      await sideViews(api, args, checks, record);
      await neurons(api, checks, record);
    });
  } finally {
    proxy.stop();
    record.sidecar_requests = proxy.seen();
  }
  const seen = proxy.seen();
  checks.check(
    seen.requests > 0 && seen.with_authorization === 0,
    `${seen.requests} sidecar requests, none with credentials`,
  );
}

if (import.meta.main) {
  let args: Args;
  try {
    args = parseArgs(process.argv.slice(2));
  } catch (error) {
    console.error(`usage error: ${(error as Error).message}`);
    process.exit(2);
  }
  mkdirSync(args.out, { recursive: true });
  const checks = new Checks();
  const record: Record<string, Json> = {};
  let error: string | null = null;
  try {
    await validate(args, checks, record);
  } catch (caught) {
    if (!(caught instanceof CheckFailed)) error = (caught as Error).message;
  }
  const status = checks.passed() && error === null ? "PASS" : "FAIL";
  const text = `${dumps({ status, error, checks: checks.results, ...record }, { indent: 2 })}\n`;
  writeFileSync(join(args.out, "validation.json"), text);
  for (const result of checks.results)
    console.log(`${result.ok ? "ok   " : "FAIL "}${result.check}`);
  if (error) console.log(`error: ${error.replace(SECRET_SHAPED, "[redacted]")}`);
  if (SECRET_SHAPED.test(text)) {
    console.error("a secret-shaped token reached the output; do not publish it");
    process.exit(1);
  }
  console.log(status);
  process.exit(status === "PASS" ? 0 : 1);
}
