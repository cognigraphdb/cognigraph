// Measure side views as a gap source for neuron proposals on the public
// forensics kits, under trigger ablation.
//
// Every public kit already constructs all of its expected facts, so this
// harness blanks the triggers of exactly the relation rules behind a kit's
// expected facts in a disposable copy of the space type. It then, per kit and
// repetition, on a fresh Enterprise server with an in-memory store:
//
// 1. installs the ablated space type (admin snapshot import), grounds the kit's
//    chunks and records the baseline evaluation;
// 2. stores the chunks as documents and generates side views for them;
// 3. runs the side-view detector as a dry run at min_support 1 and 2;
// 4. proposes neurons from the side views (min_support 1);
// 5. reviews every stored proposal against the evaluation: accept it alone,
//    re-ground, evaluate, retire it, re-ground. A proposal survives when it adds
//    expected facts and introduces no forbidden fact;
// 6. accepts all survivors together and records the repaired evaluation.
//
// Model calls are made only without --preflight. The server then runs with
// --env-dir as its working directory and loads provider keys from the `.env`
// file there itself; this harness never reads that file. Providers and models
// are pinned explicitly, storage paths are blanked or temporary, and the run
// aborts unless the server log confirms both generation lanes use --model.
//
//   bun docs/verification/harnesses/sideview-gap-measurement.ts \
//     --bin DIR_WITH_ENTERPRISE_cognigraph-server --preflight --out OUT
//   bun docs/verification/harnesses/sideview-gap-measurement.ts \
//     --bin DIR --env-dir CODE_DIR --runs 3 --out OUT
import {
  closeSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { freePort, quote } from "../../../scripts/lib/probe";
import {
  dumps,
  type Json,
  PyFloat,
  parseTyped,
  pyRound,
  splitlines,
} from "../../../scripts/lib/pyjson";

const REPO = resolve(import.meta.dir, "../../..");
const KITS_DIR = join(REPO, "fixtures/semantic-neurons");
export const KITS: Record<string, [string, string, string]> = {
  alpha: ["digital_forensics", "forensics_case_alpha", "digital_forensics_case_alpha"],
  bravo: ["digital_forensics", "forensics_case_bravo", "digital_forensics_case_bravo"],
};
const SOURCE = "kit_documents";
const PASSWORD = "synthetic-sideview-password";
const SECRET = "synthetic-sideview-jwt-secret-0123456789";
const FACT = /^\s*(.+?)\s*--([A-Za-z0-9_]+)-->\s*(.+?)\s*$/s;
export const SECRET_SHAPED = /\b(?:(?:sk|pk|rk)-[A-Za-z0-9_-]{16,}|AIza[0-9A-Za-z_-]{30,})/;
const SECRET_SHAPED_ALL = new RegExp(SECRET_SHAPED.source, "g");
const PROVIDER_MARKERS = ["provider configured", "Embedding provider", "Review judge"];
// biome-ignore lint/suspicious/noControlCharactersInRegex: terminal colour codes start with ESC.
const ANSI = /\x1b\[[0-9;]*m/g;

// ---------------------------------------------------------------- pure logic

export function parseFact(line: string): [string, string, string] {
  const match = line.match(FACT);
  if (!match) throw new Error(`not \`A --REL--> B\`: ${JSON.stringify(line)}`);
  return [match[1], match[2], match[3]] as [string, string, string];
}

function evalFacts(spec: Json, field: string): string[] {
  const seen: string[] = [];
  for (const question of spec.questions ?? []) {
    for (const line of question[field] ?? []) if (!seen.includes(line)) seen.push(line);
  }
  return seen;
}

const factKey = (parts: Json[]) => JSON.stringify(parts);

/** Copy `space` with no triggers on the rules behind expected facts. */
export function ablate(space: Json, spec: Json): [Json, Json] {
  const expected = new Map<string, string>();
  for (const line of evalFacts(spec, "expected_facts"))
    expected.set(factKey(parseFact(line)), line);
  const ablated = structuredClone(space);
  const hit = new Set<string>();
  let count = 0;
  for (const rule of ablated.relation_rules ?? []) {
    const key = factKey([rule.source, rule.relation, rule.target]);
    if (expected.has(key)) {
      rule.when_any = [];
      hit.add(key);
      count++;
    }
  }
  return [
    ablated,
    {
      ablated_rules: count,
      expected_facts: expected.size,
      expected_without_rule: [...expected].filter(([key]) => !hit.has(key)).map(([, line]) => line),
    },
  ];
}

/** Place a candidate fact relative to the kit's evaluation. */
export function classify(fact: string, spec: Json, missing: Set<string>): string {
  if (evalFacts(spec, "forbidden_facts").includes(fact)) return "forbidden";
  if (evalFacts(spec, "expected_facts").includes(fact)) {
    return missing.has(fact) ? "missing_expected" : "present_expected";
  }
  return "outside_evaluation";
}

type Evaluation = { missing: string[]; violations: string[] };

/** Evaluation-backed review of one accepted proposal. */
export function judge(baseline: Evaluation, after: Evaluation) {
  const added = baseline.missing.filter((fact) => !after.missing.includes(fact));
  const fresh = after.violations.filter((fact) => !baseline.violations.includes(fact));
  return {
    added_expected: added,
    new_violations: fresh,
    survived: added.length > 0 && fresh.length === 0,
  };
}

/** Only the provider configuration lines, with secret-shaped tokens masked. */
export function providerLines(log: string): string[] {
  return splitlines(log)
    .map((line) => line.replace(ANSI, "").trim())
    .filter((line) => PROVIDER_MARKERS.some((marker) => line.includes(marker)))
    .map((line) => line.replace(SECRET_SHAPED_ALL, "[redacted]"));
}

const escapeRegex = (text: string) => text.replace(/[.*+?^${}()|[\]\\/-]/g, "\\$&");

export function modelsMatch(lines: string[], model: string): boolean {
  const pattern = new RegExp(`model="?${escapeRegex(model)}"?(\\s|$|,)`);
  for (const lane of [
    "Completion provider configured",
    "Side-view generation provider configured",
  ]) {
    const found = lines.filter((line) => line.includes(lane));
    if (!found.length || !found.every((line) => pattern.test(line))) return false;
  }
  return true;
}

type Metric = { runs: number[]; min?: number; max?: number; mean?: PyFloat };

export function summarize(runs: { kit: string; metrics: Record<string, number> }[]) {
  const summary: Record<string, Record<string, Metric>> = {};
  for (const run of runs) {
    summary[run.kit] ??= {};
    const kit = summary[run.kit] as Record<string, Metric>;
    for (const [name, value] of Object.entries(run.metrics)) {
      kit[name] ??= { runs: [] };
      (kit[name] as Metric).runs.push(value);
    }
  }
  for (const kit of Object.values(summary)) {
    for (const metric of Object.values(kit)) {
      const values = metric.runs;
      metric.min = Math.min(...values);
      metric.max = Math.max(...values);
      metric.mean = new PyFloat(pyRound(values.reduce((a, b) => a + b, 0) / values.length, 3));
    }
  }
  return summary;
}

/** datetime.now(timezone.utc).isoformat() */
export function isoUtc(date: Date = new Date()): string {
  const seconds = date.toISOString().slice(0, 19);
  const ms = date.getUTCMilliseconds();
  return ms ? `${seconds}.${String(ms).padStart(3, "0")}000+00:00` : `${seconds}+00:00`;
}

// ---------------------------------------------------------------- live run

export class Api {
  token: string | null = null;
  constructor(
    readonly base: string,
    readonly record: Json[],
  ) {}

  async call(
    method: string,
    path: string,
    body?: Json,
    status: number[] = [200],
    headers: Record<string, string> = {},
    timeout = 900_000,
  ): Promise<Json> {
    const requestHeaders: Record<string, string> = {
      "Content-Type": "application/json",
      ...headers,
    };
    if (this.token) requestHeaders.Authorization = `Bearer ${this.token}`;
    const response = await fetch(this.base + path, {
      method,
      headers: requestHeaders,
      body: body === undefined ? undefined : dumps(body, { ensureAscii: true }),
      signal: AbortSignal.timeout(timeout),
    });
    const text = await response.text();
    const result = text ? parseTyped(text) : null;
    const login = path.includes("auth/login");
    this.record.push({
      method,
      path,
      status: response.status,
      request: login ? { username: body.username } : (body ?? null),
      response: login ? { token: "[redacted]" } : result,
    });
    if (!status.includes(response.status)) {
      throw new Error(`${method} ${path} -> ${response.status}: ${text.slice(0, 500)}`);
    }
    return result;
  }
}

type Server = { base: string; logText: () => string };

/** The server environment: nothing inherited but PATH, HOME and TMPDIR. */
export function serverEnv(
  inherited: Record<string, string | undefined>,
  listen: number,
  store: string,
  providers: boolean,
  model: string,
): Record<string, string> {
  const env: Record<string, string> = {};
  for (const key of ["PATH", "HOME", "TMPDIR"])
    if (inherited[key] !== undefined) env[key] = inherited[key] as string;
  Object.assign(env, {
    // Explicit settings win over the env directory's `.env` (dotenv never
    // overrides). Storage roots are blanked or temporary so the owner's data
    // can never be opened.
    COGNIGRAPH_PORT: String(listen),
    COGNIGRAPH_HOST: "127.0.0.1",
    COGNIGRAPH_AUTH_ENABLED: "true",
    COGNIGRAPH_ADMIN_PASSWORD: PASSWORD,
    COGNIGRAPH_HOST_ADMIN_PASSWORD: PASSWORD,
    COGNIGRAPH_JWT_SECRET: SECRET,
    COGNIGRAPH_NATIVE_PATH: join(store, "sideview.redb"),
    COGNIGRAPH_DATA_DIR: "",
    COGNIGRAPH_ARTIFACT_CAS_ROOT: "",
    COGNIGRAPH_ARTIFACT_SOURCE: "disabled",
    COGNIGRAPH_M26_LIVE_FIXTURE_DIR: "",
    COGNIGRAPH_GOVERNANCE_ROOT_PUBLIC_KEY: "",
    COGNIGRAPH_STORAGE_MODE: "resident",
    COGNIGRAPH_VECTOR_MODE: "embedded",
    COGNIGRAPH_QUERY_CACHE_ENABLED: "false",
    COGNIGRAPH_RATE_LIMIT_PER_MINUTE: "0",
    COGNIGRAPH_REQUEST_TIMEOUT_SECS: "900",
    COGNIGRAPH_JUDGE_MODEL: "",
    COGNIGRAPH_JUDGE_PARTNER_MODEL: "",
    COGNIGRAPH_LOG_FORMAT: "text",
  });
  if (providers) {
    Object.assign(env, {
      COGNIGRAPH_COMPLETION_PROVIDER: "openai",
      COGNIGRAPH_COMPLETION_MODEL: model,
      COGNIGRAPH_SIDEVIEWS_PROVIDER: "openai",
      COGNIGRAPH_SIDEVIEWS_MODEL: model,
    });
    // The embedding lane stays as the env directory configures it: side views
    // need embeddings to be stored, but the detector reads only their text.
    // The configured provider is recorded from the log.
  } else {
    // Preflight runs outside the env directory; blank keys leave both
    // generation lanes unconfigured.
    Object.assign(env, {
      COGNIGRAPH_EMBEDDING_PROVIDER: "none",
      OPENAI_API_KEY: "",
      GEMINI_API_KEY: "",
    });
  }
  return env;
}

async function withServer<T>(
  binary: string,
  cwd: string,
  providers: boolean,
  model: string,
  body: (server: Server) => Promise<T>,
): Promise<T> {
  const listen = freePort();
  const store = mkdtempSync(join(tmpdir(), "cg-sideview-store-"));
  const env = serverEnv(process.env, listen, store, providers, model);
  const logPath = join(store, "server.log");
  const log = openSync(logPath, "w");
  const base = `http://127.0.0.1:${listen}`;
  const logText = () => readFileSync(logPath, "utf8");
  // Spawned inside the try: a binary that cannot start still has its store removed.
  let child: ReturnType<typeof Bun.spawn> | undefined;
  try {
    child = Bun.spawn([binary], { cwd, env, stdout: log, stderr: log });
    let ready = false;
    for (let attempt = 0; attempt < 200 && !ready; attempt++) {
      if (child.exitCode !== null || child.signalCode !== null) {
        const tail = splitlines(logText()).slice(-5);
        throw new Error(
          `server exited: ${tail.map((line) => line.replace(SECRET_SHAPED_ALL, "[redacted]")).join(" | ")}`,
        );
      }
      try {
        const response = await fetch(`${base}/health/database`, {
          signal: AbortSignal.timeout(2000),
        });
        await response.arrayBuffer();
        ready = response.ok;
      } catch {
        // not listening yet
      }
      if (!ready) await Bun.sleep(100);
    }
    if (!ready) throw new Error("server readiness timed out");
    return await body({ base, logText });
  } finally {
    if (child && child.exitCode === null && child.signalCode === null) {
      child.kill("SIGTERM");
      // A cleared timer: a pending sleep would hold the process open after the run.
      let timer: ReturnType<typeof setTimeout> | undefined;
      const stopped = await Promise.race([
        child.exited.then(() => true),
        new Promise<boolean>((done) => {
          timer = setTimeout(() => done(false), 30_000);
        }),
      ]);
      clearTimeout(timer);
      if (!stopped) {
        child.kill("SIGKILL");
        await child.exited;
      }
    }
    closeSync(log);
    rmSync(store, { recursive: true, force: true });
  }
}

const readJson = (relative: string) => parseTyped(readFileSync(join(KITS_DIR, relative), "utf8"));

function kitChunks(name: string): Json[] {
  return splitlines(readFileSync(join(KITS_DIR, `chunks/${name}.chunks.jsonl`), "utf8"))
    .filter((line) => line.trim())
    .map(parseTyped);
}

async function evaluation(api: Api, spaceId: string, spec: Json) {
  const result = await api.call("POST", "/api/construct/evaluate", {
    space_type: spaceId,
    eval: spec,
  });
  const sorted = (items: string[]) => [...items].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
  return {
    found: result.recall.found,
    total: result.recall.total,
    missing: sorted(result.missing),
    violations: sorted(result.violations),
  };
}

const ground = (api: Api, spaceId: string, chunks: Json[]) =>
  api.call("POST", "/api/construct/ingest", { space_type: spaceId, chunks });

async function waitJob(api: Api, location: string, deadline = 1_800_000) {
  const started = performance.now();
  while (performance.now() - started < deadline) {
    const job = await api.call("GET", location);
    if (["succeeded", "failed", "canceled"].includes(job.status)) return job;
    await Bun.sleep(3000);
  }
  throw new Error(`job ${location} did not finish`);
}

type Args = {
  bin: string;
  envDir: string | null;
  model: string;
  kits: string[];
  runs: number;
  count: number;
  preflight: boolean;
  out: string;
};

const count = (items: Json[], test: (item: Json) => boolean) => items.filter(test).length;

export async function measureKit(
  args: Args,
  kit: string,
  repetition: number,
  partial: Record<string, Json>,
) {
  const [spaceName, evalName, chunkName] = KITS[kit] as [string, string, string];
  const space = readJson(`space_types/${spaceName}.json`);
  const spec = readJson(`evaluations/${evalName}.json`);
  const chunks = kitChunks(chunkName);
  const [ablated, ablation] = ablate(space, spec);
  const spaceId = ablated.id;
  const record: Json[] = [];
  const result: Record<string, Json> = {
    kit,
    repetition,
    preflight: args.preflight,
    ablation,
    started_at: isoUtc(),
    exchanges: record,
  };
  partial.result = result;
  const cwd = args.preflight
    ? mkdtempSync(join(tmpdir(), "cg-sideview-cwd-"))
    : (args.envDir as string);
  try {
    await withServer(
      join(args.bin, "cognigraph-server"),
      cwd,
      !args.preflight,
      args.model,
      async ({ base, logText }) => {
        const api = new Api(base, record);
        const lines = providerLines(logText());
        result.providers = lines;
        if (!args.preflight && !modelsMatch(lines, args.model)) {
          throw new Error(`server is not configured for ${args.model}: ${JSON.stringify(lines)}`);
        }
        if (!args.preflight && !lines.some((line) => line.includes("Embedding provider:"))) {
          throw new Error(`no embedding provider configured: ${JSON.stringify(lines)}`);
        }
        api.token = (
          await api.call("POST", "/api/auth/login", { username: "admin", password: PASSWORD })
        ).token;
        await api.call("POST", "/api/admin/import", {
          collections: {
            space_types: {
              type: "document",
              documents: { [spaceId]: { _key: spaceId, ...ablated } },
            },
          },
        });
        await ground(api, spaceId, chunks);
        const baseline = await evaluation(api, spaceId, spec);
        result.baseline = baseline;
        for (const chunk of chunks) {
          await api.call("POST", "/api/documents", {
            collection: SOURCE,
            _key: chunk.id,
            title: chunk.title ?? "",
            text: chunk.text,
          });
        }
        const idempotency = { "Idempotency-Key": `sideview-${kit}-${repetition}` };
        if (args.preflight) {
          await api.call(
            "POST",
            "/api/sideviews/generate",
            { collection: SOURCE },
            [400],
            idempotency,
          );
          await api.call(
            "POST",
            "/api/construct/propose",
            { space_type: spaceId, side_views: { collection: SOURCE } },
            [400, 500, 503],
          );
        } else {
          const submitted = await api.call(
            "POST",
            "/api/sideviews/generate",
            { collection: SOURCE, count: args.count },
            [202],
            idempotency,
          );
          const job = await waitJob(api, `/api/jobs/${quote(submitted.job.id)}`);
          result.sideview_job = {
            status: job.status,
            progress: job.progress ?? null,
            error: job.error ?? null,
          };
          if (job.status !== "succeeded")
            throw new Error(`side-view job ${job.status}: ${job.error ?? null}`);
        }
        const dry: Record<string, Json> = {};
        for (const support of [1, 2]) {
          const response = await api.call("POST", "/api/construct/propose", {
            space_type: spaceId,
            side_views: {
              collection: SOURCE,
              min_support: support,
              max_candidates: 100,
              dry_run: true,
            },
          });
          dry[support] = response.side_views;
        }
        result.dry_run = dry;
        const missing = new Set<string>(baseline.missing);
        for (const report of Object.values(dry)) {
          for (const candidate of report.candidates)
            candidate.class = classify(candidate.fact, spec, missing);
        }
        const [one, two] = [dry[1].candidates as Json[], dry[2].candidates as Json[]];
        const metrics: Record<string, Json> = {
          side_views: dry[1].scanned,
          baseline_found: baseline.found,
          expected_total: baseline.total,
          candidates_s1: one.length,
          candidates_s2: two.length,
          candidates_missing_expected_s1: count(one, (c) => c.class === "missing_expected"),
          candidates_forbidden_s1: count(one, (c) => c.class === "forbidden"),
          candidates_outside_eval_s1: count(one, (c) => c.class === "outside_evaluation"),
          candidates_missing_expected_s2: count(two, (c) => c.class === "missing_expected"),
          candidates_forbidden_s2: count(two, (c) => c.class === "forbidden"),
        };
        for (const reason of [
          "no_matching_rule",
          "ambiguous_relation",
          "endpoints_connected",
          "below_min_support",
        ]) {
          metrics[`skipped_${reason}_s1`] = count(dry[1].skipped, (s) => s.reason === reason);
        }
        if (!args.preflight && one.length) {
          const proposal = await api.call("POST", "/api/construct/propose", {
            space_type: spaceId,
            side_views: { collection: SOURCE, min_support: 1, max_candidates: 100 },
          });
          result.proposal = proposal;
          const listed = await api.call(
            "GET",
            `/api/neurons?space_type=${quote(spaceId).replaceAll("%2F", "/")}&status=proposed`,
          );
          const neurons = new Map<string, Json>(listed.neurons.map((doc: Json) => [doc._key, doc]));
          result.proposed_neurons = [...neurons.values()];
          const reviews: Json[] = [];
          for (const stored of proposal.proposed) {
            const key = stored.id;
            const accepted = await api.call(
              "POST",
              `/api/neurons/${quote(key)}/accept`,
              { note: "evaluation-backed review" },
              [200, 400],
            );
            if (record.at(-1).status !== 200) {
              reviews.push({
                id: key,
                fact: stored.fact,
                accept_refused: accepted,
                survived: false,
              });
              continue;
            }
            await ground(api, spaceId, chunks);
            const verdict = judge(baseline, await evaluation(api, spaceId, spec));
            await api.call("POST", `/api/neurons/${quote(key)}/retire`, { note: "review done" });
            await ground(api, spaceId, chunks);
            const restored = await evaluation(api, spaceId, spec);
            if (dumps(restored) !== dumps(baseline)) {
              throw new Error(`retiring ${key} did not restore the baseline: ${dumps(restored)}`);
            }
            reviews.push({
              id: key,
              fact: stored.fact,
              triggers: stored.triggers ?? null,
              class: classify(stored.fact, spec, missing),
              ...verdict,
            });
          }
          result.reviews = reviews;
          const survivors = reviews.filter((review) => review.survived);
          Object.assign(metrics, {
            proposals_stored: proposal.stored,
            proposal_skips: proposal.skipped.length,
            survived: survivors.length,
            survived_forbidden: count(survivors, (review) => review.class === "forbidden"),
          });
          if (survivors.length) {
            // Retired neurons cannot be accepted again, so the combined repair
            // re-authors every survivor under a new id with the same content,
            // accepts them together and re-evaluates.
            for (const review of survivors) {
              const source = neurons.get(review.id);
              const copyKey = `${review.id}-combined`;
              await api.call("POST", "/api/neurons", {
                space_type: spaceId,
                id: copyKey,
                type: source.type,
                source: source.source,
                relation: source.relation,
                target: source.target,
                triggers: source.triggers ?? [],
                evidence: source.evidence ?? [],
                confidence: source.confidence ?? 0.5,
              });
              await api.call("POST", `/api/neurons/${quote(copyKey)}/accept`, {
                note: "combined repair",
              });
            }
            await ground(api, spaceId, chunks);
            const repaired = await evaluation(api, spaceId, spec);
            result.repaired = { ...repaired, ...judge(baseline, repaired) };
            metrics.repaired_found = repaired.found;
            metrics.repaired_violations = repaired.violations.length;
          } else {
            metrics.repaired_found = baseline.found;
            metrics.repaired_violations = baseline.violations.length;
          }
        } else if (!args.preflight) {
          Object.assign(metrics, {
            proposals_stored: 0,
            proposal_skips: 0,
            survived: 0,
            survived_forbidden: 0,
            repaired_found: baseline.found,
            repaired_violations: baseline.violations.length,
          });
        }
        result.metrics = metrics;
        result.providers = providerLines(logText());
      },
    );
  } finally {
    if (args.preflight) rmSync(cwd, { recursive: true, force: true });
  }
  result.finished_at = isoUtc();
  return result;
}

function usage(message?: string): never {
  if (message) console.error(message);
  console.error(
    "usage: bun sideview-gap-measurement.ts --bin DIR --out OUT [--preflight | --env-dir DIR] [--model M] [--kits alpha,bravo] [--runs N] [--count N]",
  );
  process.exit(2);
}

export function parseArgs(argv: string[]): Args {
  const values: Record<string, string> = {};
  let preflight = false;
  for (let i = 0; i < argv.length; i++) {
    const flag = argv[i] as string;
    if (flag === "--preflight") preflight = true;
    else if (
      ["--bin", "--env-dir", "--model", "--kits", "--runs", "--count", "--out"].includes(flag) &&
      argv[i + 1] !== undefined
    ) {
      values[flag] = argv[++i] as string;
    } else usage(`unknown argument ${flag}`);
  }
  if (!values["--bin"] || !values["--out"]) usage("--bin and --out are required");
  if (!preflight && !values["--env-dir"]) usage("--env-dir is required unless --preflight");
  const integer = (name: string, fallback: number) => {
    const text = values[name];
    if (text === undefined) return fallback;
    if (!/^[+-]?\d+$/.test(text.trim())) usage(`${name} must be an integer`);
    return Number(text);
  };
  return {
    bin: resolve(values["--bin"] as string),
    envDir: values["--env-dir"] ? resolve(values["--env-dir"]) : null,
    model: values["--model"] ?? "gpt-5.6-luna",
    kits: (values["--kits"] ?? "alpha,bravo").split(","),
    runs: integer("--runs", 3),
    count: integer("--count", 12),
    preflight,
    out: values["--out"] as string,
  };
}

if (import.meta.main) {
  const args = parseArgs(process.argv.slice(2));
  mkdirSync(args.out, { recursive: true });
  const runs: Json[] = [];
  for (let repetition = 1; repetition <= (args.preflight ? 1 : args.runs); repetition++) {
    for (const kit of args.kits) {
      const partial: Record<string, Json> = {};
      let result: Json;
      try {
        result = await measureKit(args, kit, repetition, partial);
      } catch (error) {
        const failed = {
          kit,
          repetition,
          error: (error as Error).message,
          failed_at: isoUtc(),
          ...partial,
        };
        writeFileSync(
          join(args.out, `failed-${kit}-${repetition}.json`),
          `${dumps(failed, { indent: 2 })}\n`,
        );
        throw error;
      }
      const name = `${args.preflight ? "preflight" : "run"}-${kit}-${repetition}.json`;
      writeFileSync(join(args.out, name), `${dumps(result, { indent: 2 })}\n`);
      runs.push(result);
      console.log(`${kit} #${repetition}: ${dumps(result.metrics, { ensureAscii: true })}`);
    }
  }
  const summary = {
    model: args.preflight ? null : args.model,
    count: args.count,
    runs: runs.length,
    kits: summarize(runs),
  };
  writeFileSync(
    join(args.out, args.preflight ? "preflight-summary.json" : "summary.json"),
    `${dumps(summary, { indent: 2, ensureAscii: true })}\n`,
  );
  for (const name of readdirSync(args.out).filter((n) => n.endsWith(".json"))) {
    if (SECRET_SHAPED.test(readFileSync(join(args.out, name), "utf8"))) {
      console.error("a secret-shaped token reached the output; do not publish it");
      process.exit(1);
    }
  }
  console.log(args.preflight ? "PASS: preflight" : "PASS: measurement recorded");
}
