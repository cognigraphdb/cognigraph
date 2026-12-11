// Embedding recall benchmark for side-view retrieval.
//
// Compares embedding models on the same DailyMed corpus, the same side-view
// texts and the same queries, through the product's own hybrid search
// (`POST /api/search/hybrid`, RRF over BM25, chunk vectors and side-view
// vectors). Queries are lay descriptions with drug names removed, in English
// and translated into other languages, each with one target label.
//
// Subcommands, in order:
//
//   select     choose the labels from the local DailyMed pilot corpus and
//              write selection.json into --inputs
//   brief      write per-target excerpts used to author the queries
//   sideviews  generate side views once (model calls) and freeze their text
//              in sideviews.jsonl in --inputs
//   run        one embedder: load labels, embed chunks and side views, run
//              every query under every configuration (embedding calls)
//   report     metrics, 95% bootstrap intervals and paired differences
//   preflight  the whole run path on a subset against a local fake embedder
//
// Frozen inputs default to the private evidence package next to this
// checkout (--inputs overrides). The server runs with --env-dir as its
// working directory and loads provider keys from `.env` there itself; this
// harness never reads that file. Providers and models are pinned per embedder
// and checked against the server's own report, and storage roots are blanked
// or temporary.
//
//   bun docs/verification/harnesses/embedding-recall-benchmark.ts select --data data/dailymed-pilot
//   bun docs/verification/harnesses/embedding-recall-benchmark.ts run --bin DIR --env-dir CODE_DIR \
//     --data data/dailymed-pilot --embedder openai-small --out OUT
//
// Reports, selections and briefs are written byte for byte as the earlier
// Python harness wrote them: Python's JSON text, float repr, rounding, sum()
// and random.Random draws for the bootstrap.
import { createHash } from "node:crypto";
import {
  closeSync,
  existsSync,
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
import { freePort } from "../../../scripts/lib/probe";
import {
  byCodePoint,
  dumps,
  floatRepr,
  type Json,
  PyFloat,
  parseTyped,
  pyRound,
  pySum,
  splitlines,
} from "../../../scripts/lib/pyjson";
import { PyRandom } from "../../../scripts/lib/pyrandom";

const REPO = resolve(import.meta.dir, "../../..");
// Frozen inputs (selection, queries, side views) are labelled evaluation
// data, so they live in the private evidence repository.
let FIXTURE = resolve(REPO, "../evidence/runs/2026-09-23-cg-98-embedding-recall/inputs");
const SEED = "cognigraph-cg98-embedding-recall-v1";
const LABELS = 200;
const TARGETS = 100;
const INDICATIONS = "34067-9";
const PASSWORD = "synthetic-recall-password";
const SECRET = "synthetic-recall-jwt-secret-0123456789";
const SECRET_SHAPED = /\b(?:(?:sk|pk|rk)-[A-Za-z0-9_-]{16,}|AIza[0-9A-Za-z_-]{30,})/g;
// biome-ignore lint/suspicious/noControlCharactersInRegex: terminal colour codes start with ESC.
const ANSI = /\x1b\[[0-9;]*m/g;
const TRANSIENT =
  /429|too many requests|resource exhausted|rate limit|timed out|timeout|overloaded|temporarily unavailable/i;
// Python's str.isspace() set, which str.strip(), str.split() and re's \s use.
const PY_SPACE_CLASS =
  "\\t\\n\\v\\f\\r\\x1c-\\x1f \\x85\\xa0\\u1680\\u2000-\\u200a\\u2028\\u2029\\u202f\\u205f\\u3000";
const PY_STRIP = new RegExp(`^[${PY_SPACE_CLASS}]+|[${PY_SPACE_CLASS}]+$`, "g");
const PY_SPACES = new RegExp(`[${PY_SPACE_CLASS}]+`);
const SENTENCE_END = new RegExp(`(?<=[.!?])[${PY_SPACE_CLASS}]+`);

export const EMBEDDERS: Record<string, [string, string]> = {
  "openai-small": ["openai", "text-embedding-3-small"],
  "openai-large": ["openai", "text-embedding-3-large"],
  // The same model asked for fewer dimensions (COGNIGRAPH_EMBEDDING_DIMENSIONS).
  "openai-large-1536": ["openai", "text-embedding-3-large"],
  "openai-large-1024": ["openai", "text-embedding-3-large"],
  "openai-large-512": ["openai", "text-embedding-3-large"],
  "openai-large-256": ["openai", "text-embedding-3-large"],
  "gemini-2": ["gemini", "gemini-embedding-2"],
  "gemini-2-hints": ["gemini", "gemini-embedding-2"],
  // The same model on Vertex AI, through vertex-embedding-bridge.ts at
  // --sidecar-url, for Google access by Application Default Credentials.
  "gemini-2-vertex": ["openai", "gemini-embedding-2"],
  "qwen3-8b": ["ollama", "qwen3-embedding:8b"],
  // Qwen3-Embedding 8B behind an OpenAI-compatible sidecar; the Hugging Face
  // name is what the server matches to apply the Qwen3 query instruction.
  "qwen3-8b-sidecar": ["openai", "Qwen/Qwen3-Embedding-8B"],
  "qwen3-8b-sidecar-hints": ["openai", "Qwen/Qwen3-Embedding-8B"],
  // Alibaba Cloud Model Studio (DashScope), OpenAI-compatible mode.
  "dashscope-v4": ["openai", "text-embedding-v4"],
  "dashscope-v3": ["openai", "text-embedding-v3"],
  "bge-m3": ["ollama", "bge-m3"],
  "bge-m3-sidecar": ["openai", "BAAI/bge-m3"],
  "granite-r2-311m": ["openai", "ibm-granite/granite-embedding-311m-multilingual-r2"],
  "granite-r2-97m": ["openai", "ibm-granite/granite-embedding-97m-multilingual-r2"],
};
// Embedders served by a local OpenAI-compatible sidecar (such as Text
// Embeddings Inference) at --sidecar-url, through COGNIGRAPH_EMBEDDING_BASE_URL.
export const SIDECAR_EMBEDDERS = new Set([
  "bge-m3-sidecar",
  "gemini-2-vertex",
  "granite-r2-311m",
  "granite-r2-97m",
  "qwen3-8b-sidecar",
  "qwen3-8b-sidecar-hints",
]);
// Embedders served by a hosted OpenAI-compatible endpoint other than the
// provider's own: `PREFIX_URL` and `PREFIX_KEY` from the harness environment
// (Bun loads a `.env` in the current directory) become the server's separate
// embedding endpoint settings. `batch` is the endpoint's inputs-per-request limit.
export const HOSTED_ENDPOINTS: Record<string, { prefix: string; batch: number }> = {
  "dashscope-v4": { prefix: "DASHSCOPE_API", batch: 10 },
  "dashscope-v3": { prefix: "DASHSCOPE_API", batch: 10 },
};

/** The separate embedding endpoint settings an embedder adds, if any. */
export function embeddingEndpoint(
  embedder: string,
  env: Record<string, string | undefined>,
  sidecarUrl: string,
): Record<string, string> {
  if (SIDECAR_EMBEDDERS.has(embedder)) return { COGNIGRAPH_EMBEDDING_BASE_URL: sidecarUrl };
  const hosted = HOSTED_ENDPOINTS[embedder];
  if (!hosted) return {};
  const url = env[`${hosted.prefix}_URL`];
  const key = env[`${hosted.prefix}_KEY`];
  if (!url || !key) {
    throw new Error(`${hosted.prefix}_URL and ${hosted.prefix}_KEY must both be set`);
  }
  return { COGNIGRAPH_EMBEDDING_BASE_URL: url, COGNIGRAPH_EMBEDDING_API_KEY: key };
}

/**
 * Inputs per provider request. The server's Ollama client gives each request
 * 120 s, so large local models need smaller batches; hosted endpoints cap it.
 */
export function providerBatchFor(embedder: string): number {
  if (EMBEDDERS[embedder]?.[0] === "ollama") return 8;
  return HOSTED_ENDPOINTS[embedder]?.batch ?? 32;
}

export const SIDECAR_LOG = "OpenAI-compatible endpoint from COGNIGRAPH_EMBEDDING_BASE_URL";
// Server settings an embedder adds to its provider and model.
export const EMBEDDER_SETTINGS: Record<string, Record<string, string>> = {
  "gemini-2-hints": { COGNIGRAPH_EMBEDDING_INPUT_HINTS: "true" },
  "qwen3-8b-sidecar-hints": { COGNIGRAPH_EMBEDDING_INPUT_HINTS: "true" },
  "openai-large-1536": { COGNIGRAPH_EMBEDDING_DIMENSIONS: "1536" },
  "openai-large-1024": { COGNIGRAPH_EMBEDDING_DIMENSIONS: "1024" },
  "openai-large-512": { COGNIGRAPH_EMBEDDING_DIMENSIONS: "512" },
  "openai-large-256": { COGNIGRAPH_EMBEDDING_DIMENSIONS: "256" },
};

const DIMENSIONS_LOG = "Embedding dimensions requested from the model";

/** The vector size an embedder's settings request, if any. */
export function requestedDimensions(settings: Record<string, string>): number | null {
  const value = settings.COGNIGRAPH_EMBEDDING_DIMENSIONS;
  return value === undefined ? null : Number(value);
}

/** Whether the start log names exactly the requested size, or no size when none was requested. */
export function dimensionsLogged(lines: string[], expected: number | null): boolean {
  const logged = lines.filter((line) => line.includes(DIMENSIONS_LOG));
  if (expected === null) return logged.length === 0;
  return logged.some((line) => new RegExp(`dimensions=${expected}(?![0-9])`).test(line));
}

/**
 * Each collection's distinct stored vector sizes (from the read-only
 * `_vector.dimension` marker). Every collection must hold one size, the
 * requested one when a size was requested.
 */
export function storedDimensions(
  sizes: Record<string, (number | null)[]>,
  expected: number | null,
): Record<string, number[]> {
  const distinct: Record<string, number[]> = {};
  for (const [collection, values] of Object.entries(sizes)) {
    const found = [...new Set(values)];
    if (
      found.length !== 1 ||
      typeof found[0] !== "number" ||
      (expected !== null && found[0] !== expected)
    ) {
      throw new Error(
        `${collection} holds vectors of sizes ${JSON.stringify(found)}, expected ${expected ?? "one size"}`,
      );
    }
    distinct[collection] = found as number[];
  }
  return distinct;
}
const HINTS_LOG = "Embedding input hints on";
const PROVIDER_LOG: Record<string, string> = {
  openai: "Embedding provider: OpenAI",
  gemini: "Embedding provider: Gemini",
  ollama: "Embedding provider: Ollama",
};
const COMMON = {
  documents_collection: "labels",
  embeddings_collection: "label_chunks",
  side_views_collection: "sv",
  search_fields: ["content", "title"],
  threshold: new PyFloat(-1.0),
  limit: 10,
  // Named on every search: the server's default changed from sum to best,
  // and the base configurations are the sum side of every pairing.
  parent_hits: "sum",
  // Named on every search for the same reason: the server's default weighs
  // the BM25 leg by its term coverage, and every configuration but the
  // evidence variants keeps its weights as given.
  bm25_weight_mode: "fixed",
};
export const CONFIGS: Record<string, Record<string, Json>> = {
  bm25: {
    bm25_weight: new PyFloat(1.0),
    vector_weight: new PyFloat(0.0),
    include_side_views: false,
  },
  vector: {
    bm25_weight: new PyFloat(0.0),
    vector_weight: new PyFloat(1.0),
    include_side_views: false,
  },
  "vector+sv": {
    bm25_weight: new PyFloat(0.0),
    vector_weight: new PyFloat(0.5),
    include_side_views: true,
    side_view_weight: new PyFloat(0.5),
  },
  hybrid: {
    bm25_weight: new PyFloat(0.5),
    vector_weight: new PyFloat(0.5),
    include_side_views: false,
  },
  "hybrid+sv": {
    bm25_weight: new PyFloat(0.5),
    vector_weight: new PyFloat(0.5),
    include_side_views: true,
    side_view_weight: new PyFloat(0.5),
  },
  "hybrid+sv0.35": {
    bm25_weight: new PyFloat(0.5),
    vector_weight: new PyFloat(0.5),
    include_side_views: true,
    side_view_weight: new PyFloat(0.35),
  },
};
// How a vector leg's several hits for one parent document count (`parent_hits`):
// every configuration with a vector leg also runs with only each parent's best
// hit and with the leg collapsed to its parents, and the report pairs each
// variant with the same configuration under the default sum.
export const PARENT_HITS = ["best", "collapsed"] as const;
for (const base of ["vector", "vector+sv", "hybrid", "hybrid+sv"]) {
  for (const mode of PARENT_HITS) {
    CONFIGS[`${mode}:${base}`] = { ...(CONFIGS[base] as Record<string, Json>), parent_hits: mode };
  }
}
// The server's default BM25 weighting: the leg's weight scaled by its term
// coverage. Each hybrid configuration, under every parent_hits mode, also runs
// that way; the report pairs it with the same configuration at a fixed
// weight and with vector search under the same mode.
export const EVIDENCE = "evidence:";
for (const base of ["hybrid", "hybrid+sv"]) {
  for (const config of [base, ...PARENT_HITS.map((mode) => `${mode}:${base}`)]) {
    CONFIGS[`${EVIDENCE}${config}`] = {
      ...(CONFIGS[config] as Record<string, Json>),
      bm25_weight_mode: "evidence",
    };
  }
}
/** The hybrid search body for one query under one configuration. */
export function searchBody(query: string, config: string): Record<string, Json> {
  return { query, ...COMMON, ...CONFIGS[config] };
}
const FORM_WORDS = new Set(
  `TABLET TABLETS CAPSULE CAPSULES CREAM OINTMENT GEL LOTION SOLUTION SUSPENSION INJECTION INJECTABLE
ORAL ORALLY TOPICAL FILM COATED EXTENDED DELAYED RELEASE CHEWABLE DISINTEGRATING POWDER KIT SPRAY
NASAL OPHTHALMIC OTIC PATCH SYRUP ELIXIR LIQUID CONCENTRATE EMULSION AEROSOL INHALATION INHALANT
FOAM SHAMPOO SUPPOSITORY VAGINAL RECTAL TRANSDERMAL AUGMENTED HYDROCHLORIDE SODIUM POTASSIUM
CALCIUM MAGNESIUM SULFATE ACETATE CITRATE PHOSPHATE MALEATE TARTRATE BITARTRATE SUCCINATE FUMARATE
MESYLATE BESYLATE BROMIDE CHLORIDE DIHYDRATE MONOHYDRATE ANHYDROUS WITH INTRAVENOUS INTRAMUSCULAR
SUBCUTANEOUS SINGLE DOSE VIAL VIALS PREFILLED SYRINGE UNIT BULK PACKAGE PHARMACY DIRECT FOR USE
SUSTAINED CONTROLLED ACTION GRANULE GRANULES PELLETS PELLET SHEET SHEETS TROCHE LOZENGE WAFER
STRIP STRIPS DROPS DROP METERED PUMP SWAB SWABS CLOTH DRESSING IMPLANT RING INSERT SYSTEM DEVICE
MICRONIZED HEMIHYDRATE TRIHYDRATE HYCLATE DISODIUM FREE BASE ACID SALT DELIVERY ONCE DAILY`.split(
    /\s+/,
  ),
);

// ---------------------------------------------------------------- Python str helpers

const codePoints = (text: string) => Array.from(text);
const pyLen = (text: string) => codePoints(text).length;
const pySlice = (text: string, start: number, end?: number) =>
  codePoints(text).slice(start, end).join("");
const pyStrip = (text: string) => text.replace(PY_STRIP, "");
const pySplit = (text: string) => pyStrip(text).split(PY_SPACES).filter(Boolean);
const num = (value: Json): Json => (value instanceof PyFloat ? value.value : value);
const sha256 = (text: string) => createHash("sha256").update(text).digest("hex");
const sortedStrings = (items: Iterable<string>) => [...items].sort(byCodePoint);

/** Python's comparison of equal-length string tuples. */
function byTuple(a: string[], b: string[]): number {
  for (let i = 0; i < a.length; i++) {
    const order = byCodePoint(a[i] as string, b[i] as string);
    if (order) return order;
  }
  return 0;
}

/** datetime.now(timezone.utc).isoformat() */
function isoUtc(date: Date = new Date()): string {
  const seconds = date.toISOString().slice(0, 19);
  const ms = date.getUTCMilliseconds();
  return ms ? `${seconds}.${String(ms).padStart(3, "0")}000+00:00` : `${seconds}+00:00`;
}

/** repr() of a summary row: a dict of numbers, floats and float lists. */
function pyRepr(value: Json): string {
  if (value instanceof PyFloat) return floatRepr(value.value);
  if (Array.isArray(value)) return `[${value.map(pyRepr).join(", ")}]`;
  if (value !== null && typeof value === "object") {
    return `{${Object.entries(value)
      .map(([k, v]) => `'${k}': ${pyRepr(v)}`)
      .join(", ")}}`;
  }
  return String(value);
}

// ---------------------------------------------------------------- pure logic

const head = (title: string) => title.split("[")[0] as string;

export function drugKey(title: string): string {
  const words = head(title).match(/[A-Za-z][A-Za-z0-9-]*/g);
  return words ? (words[0] as string).toUpperCase() : "";
}

export function nameTokens(title: string): Set<string> {
  const words = head(title).match(/[A-Za-z][A-Za-z-]*/g) ?? [];
  return new Set(
    words
      .filter((word) => word.length >= 4 && !FORM_WORDS.has(word.toUpperCase()))
      .map((w) => w.toUpperCase()),
  );
}

export function selectLabels(
  rows: { set_id: string; title: string }[],
  seed: string,
  count: number,
  eligible: (row: { set_id: string; title: string }) => boolean,
): string[] {
  const ranked = rows
    .map((row) => [sha256(`${seed}:${row.set_id}`), row] as const)
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    .map(([, row]) => row);
  const chosen: string[] = [];
  const seen = new Set<string>();
  for (const row of ranked) {
    const key = drugKey(row.title);
    if (!key || seen.has(key) || !eligible(row)) continue;
    seen.add(key);
    chosen.push(row.set_id);
    if (chosen.length === count) return chosen;
  }
  throw new Error(`only ${chosen.length} eligible distinct labels, ${count} requested`);
}

/** Greedy packing: sentences, then words, then hard slices (code points). */
function pieces(text: string, limit: number): string[] {
  const units: string[] = [];
  for (const sentence of pyStrip(text).split(SENTENCE_END)) {
    if (pyLen(sentence) <= limit) {
      units.push(sentence);
      continue;
    }
    for (const word of pySplit(sentence)) {
      const points = codePoints(word);
      for (let i = 0; i < points.length; i += limit)
        units.push(points.slice(i, i + limit).join(""));
    }
  }
  const out: string[] = [];
  let current = "";
  for (const unit of units) {
    if (!unit) continue;
    const candidate = current ? `${current} ${unit}` : unit;
    if (pyLen(candidate) <= limit) current = candidate;
    else {
      out.push(current);
      current = unit;
    }
  }
  if (current) out.push(current);
  return out;
}

type Chunk = { _key: string; document_id: string; section: string; text: string };

export function chunkLabel(doc: Json, maxChars = 2000): Chunk[] {
  const chunks: Chunk[] = [];
  for (const section of doc.sections ?? []) {
    const text = pyStrip(section.text || "");
    if (!text) continue;
    const title = pyStrip(section.title || "");
    const prefix = `${title}\n`;
    for (const piece of pieces(text, maxChars - pyLen(prefix))) {
      chunks.push({
        _key: `${doc.set_id}-${String(chunks.length).padStart(3, "0")}`,
        document_id: `labels/${doc.set_id}`,
        section: title,
        text: prefix + piece,
      });
    }
  }
  return chunks;
}

/** NFKD without combining marks, upper-cased. */
export function fold(text: string): string {
  return text
    .normalize("NFKD")
    .replace(/\p{Mn}/gu, "")
    .toUpperCase();
}

export function leaks(text: string, tokens: Set<string>): string[] {
  const words = fold(text).match(/[A-Z0-9]+/g) ?? [];
  return sortedStrings([...tokens].filter((token) => words.some((word) => word.startsWith(token))));
}

export function rankOf(target: string, results: Json[]): number | null {
  let position = 0;
  for (const result of results) {
    if (!num(result.score)) continue;
    position++;
    if (result.document_id === `labels/${target}`) return position;
  }
  return null;
}

/** Provider throttling surfaces as HTTP 500 with the provider's message. */
export function transient(code: number, text: string): boolean {
  return [429, 502, 503, 504].includes(code) || (code === 500 && TRANSIENT.test(text));
}

const reciprocal = (rank: number | null, cutoff = 10) =>
  rank && rank <= cutoff ? 1.0 / rank : 0.0;

export function metrics(ranks: (number | null)[]): Record<string, number> {
  const n = ranks.length;
  const result: Record<string, number> = { n };
  for (const k of [1, 5, 10]) {
    result[`recall@${k}`] = n ? ranks.filter((r) => r && r <= k).length / n : 0.0;
  }
  result["mrr@10"] = n ? pySum(ranks.map((r) => reciprocal(r))) / n : 0.0;
  return result;
}

type Draws = { iters?: number; seed?: number; alpha?: number };

export function bootstrapCi(
  values: number[],
  { iters = 2000, seed = 0, alpha = 0.05 }: Draws = {},
): [number, number] {
  if (new Set(values).size <= 1) {
    const value = values.length ? (values[0] as number) : 0.0;
    return [value, value];
  }
  const rng = new PyRandom(seed);
  const n = values.length;
  const means: number[] = [];
  for (let i = 0; i < iters; i++) {
    means.push(pySum(Array.from({ length: n }, () => values[rng.randrange(n)] as number)) / n);
  }
  means.sort((a, b) => a - b);
  return [
    means[Math.trunc(iters * (alpha / 2))] as number,
    means[Math.trunc(iters * (1 - alpha / 2)) - 1] as number,
  ];
}

export function pairedDelta(
  a: number[],
  b: number[],
  { iters = 2000, seed = 0 }: Draws = {},
): [number, number, number] {
  if (a.length !== b.length) throw new Error("paired comparison needs the same queries");
  const diffs = a.map((x, i) => x - (b[i] as number));
  const [low, high] = bootstrapCi(diffs, { iters, seed });
  return [pySum(diffs) / diffs.length, low, high];
}

const round4 = (value: number) => new PyFloat(pyRound(value, 4));

type Search = { id: string; lang: string; config: string; rank: number | null };

export function summarize(searches: Search[]): Record<string, Json> {
  const groups = new Map<string, Search[]>();
  for (const row of searches) {
    const key = `${row.lang}/${row.config}`;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key)?.push(row);
  }
  const out: Record<string, Json> = {};
  for (const key of sortedStrings(groups.keys())) {
    const rows = [...(groups.get(key) as Search[])].sort((a, b) => byCodePoint(a.id, b.id));
    const ranks = rows.map((row) => row.rank);
    const m: Record<string, Json> = metrics(ranks);
    const summary: Record<string, Json> = {};
    for (const [name, value] of Object.entries(m))
      summary[name] = name === "n" ? value : round4(value);
    let [low, high] = bootstrapCi(
      ranks.map((r) => reciprocal(r)),
      { seed: 11 },
    );
    summary["mrr@10_ci"] = [round4(low), round4(high)];
    [low, high] = bootstrapCi(
      ranks.map((r) => (r && r <= 5 ? 1.0 : 0.0)),
      { seed: 13 },
    );
    summary["recall@5_ci"] = [round4(low), round4(high)];
    out[key] = summary;
  }
  return out;
}

export function writeReport(resultsDir: string, reference: string): string {
  const names = readdirSync(resultsDir)
    .filter((name) => name.startsWith("results-") && name.endsWith(".json"))
    .sort(byCodePoint);
  const report: Record<string, Json> = { embedders: {}, [`paired_vs_${reference}`]: {} };
  const perQuery = new Map<string, { key: string[]; values: Map<string, number> }>();
  for (const file of names) {
    const name = file.slice("results-".length, -".json".length);
    const result = parseTyped(readFileSync(join(resultsDir, file), "utf8"));
    report.embedders[name] = {
      model: result.model,
      chunks: result.chunks,
      side_views: result.side_views,
      metrics: summarize(result.searches),
    };
    for (const row of result.searches) {
      const key = [name, row.lang, row.config];
      const id = JSON.stringify(key);
      if (!perQuery.has(id)) perQuery.set(id, { key, values: new Map() });
      perQuery.get(id)?.values.set(row.id, reciprocal(row.rank));
    }
  }
  const ordered = [...perQuery.values()].sort((a, b) => byTuple(a.key, b.key));
  const lookup = (key: string[]) => perQuery.get(JSON.stringify(key))?.values;
  const paired = (values: Map<string, number>, other: Map<string, number>, seed: number) => {
    const ids = sortedStrings(values.keys());
    const missing = ids.find((id) => !other.has(id));
    if (missing !== undefined) throw new Error(`query ${missing} has no paired result`);
    const [delta, low, high] = pairedDelta(
      ids.map((id) => values.get(id) as number),
      ids.map((id) => other.get(id) as number),
      { seed },
    );
    return [round4(delta), round4(low), round4(high)];
  };
  for (const { key, values } of ordered) {
    const [name, lang, config] = key as [string, string, string];
    const other = lookup([reference, lang, config]);
    if (name === reference || !other) continue;
    report[`paired_vs_${reference}`][`${name}/${lang}/${config}`] = paired(values, other, 17);
  }
  report.side_view_lift = {};
  for (const { key, values } of ordered) {
    const [name, lang, config] = key as [string, string, string];
    if (!config.endsWith("+sv")) continue;
    const base = lookup([name, lang, config.slice(0, -"+sv".length)]);
    if (!base) throw new Error(`${name}/${lang}/${config} has no configuration without side views`);
    report.side_view_lift[`${name}/${lang}/${config}`] = paired(values, base, 19);
  }
  const evidence = ordered.filter(({ key }) => (key[2] as string).startsWith(EVIDENCE));
  if (evidence.length) {
    report.evidence_vs_fixed = {};
    report.evidence_vs_vector = {};
    for (const { key, values } of evidence) {
      const [name, lang, config] = key as [string, string, string];
      const fixedConfig = config.slice(EVIDENCE.length);
      const fixed = lookup([name, lang, fixedConfig]);
      if (!fixed) throw new Error(`${name}/${lang}/${config} has no fixed-weight configuration`);
      report.evidence_vs_fixed[`${name}/${lang}/${config}`] = paired(values, fixed, 29);
      const vector = lookup([name, lang, fixedConfig.replace("hybrid", "vector")]);
      if (vector)
        report.evidence_vs_vector[`${name}/${lang}/${config}`] = paired(values, vector, 31);
    }
  }
  const variants = ordered.filter(
    ({ key }) => (key[2] as string).includes(":") && !(key[2] as string).startsWith(EVIDENCE),
  );
  if (variants.length) {
    report.parent_hits_vs_sum = {};
    for (const { key, values } of variants) {
      const [name, lang, config] = key as [string, string, string];
      const sum = lookup([name, lang, config.slice(config.indexOf(":") + 1)]);
      if (!sum) throw new Error(`${name}/${lang}/${config} has no sum configuration`);
      report.parent_hits_vs_sum[`${name}/${lang}/${config}`] = paired(values, sum, 23);
    }
  }
  writeFileSync(
    join(resultsDir, "report.json"),
    `${dumps(report, { indent: 2, ensureAscii: true })}\n`,
  );
  const langs = sortedStrings(
    new Set(
      Object.values(report.embedders).flatMap((r: Json) =>
        Object.keys(r.metrics).map((k) => k.split("/")[0] as string),
      ),
    ),
  );
  const lines: string[] = [];
  const measured = new Set([...perQuery.values()].map(({ key }) => key[2]));
  for (const config of Object.keys(CONFIGS)) {
    if (config.includes(":") && !measured.has(config)) continue;
    lines.push(`\n${config}: MRR@10 by language`);
    lines.push(`| embedder | ${langs.join(" | ")} |`);
    lines.push(`|---|${"---|".repeat(langs.length)}`);
    for (const [name, data] of Object.entries(report.embedders) as [string, Json][]) {
      const cells = langs.map((lang) => {
        const value = data.metrics[`${lang}/${config}`]?.["mrr@10"];
        return value === undefined ? "-" : pyRepr(value);
      });
      lines.push(`| ${name} | ${cells.join(" | ")} |`);
    }
  }
  const text = lines.join("\n");
  writeFileSync(join(resultsDir, "report.md"), `${text}\n`);
  return text;
}

/** The preflight embedder: hashed word counts, normalized; deterministic and free. */
export function fakeEmbedding(text: string): number[] {
  const vector = Array<number>(64).fill(0.0);
  for (const word of fold(text)
    .toLowerCase()
    .match(/[a-z]+/g) ?? []) {
    const digest = createHash("md5").update(word).digest();
    const slot = (digest.at(-1) as number) % 64;
    vector[slot] = (vector[slot] as number) + 1.0;
  }
  const norm = Math.sqrt(pySum(vector.map((v) => v * v))) || 1.0;
  return vector.map((v) => v / norm);
}

// ---------------------------------------------------------------- corpus

type Row = { set_id: string; title: string };

function loadRows(data: string): Row[] {
  return splitlines(readFileSync(join(data, "manifest-rx.jsonl"), "utf8"))
    .filter((line) => pyStrip(line))
    .map((line) => {
      const row = parseTyped(line);
      return { set_id: row.set_id, title: row.title };
    });
}

const loadDoc = (data: string, setId: string) =>
  parseTyped(readFileSync(join(data, "documents", `${setId}.json`), "utf8"));

const indications = (doc: Json): string =>
  (doc.sections ?? []).find((s: Json) => s.code === INDICATIONS)?.text ?? "";

const selection = () => parseTyped(readFileSync(join(FIXTURE, "selection.json"), "utf8"));

class Exit extends Error {}

function corpus(data: string): [Json, Json[]] {
  const chosen = selection();
  const docs = chosen.labels.map((label: Json) => {
    const doc = loadDoc(data, label.set_id);
    if (doc.text_sha256 !== label.text_sha256) {
      throw new Exit(`${label.set_id}: local text differs from the frozen selection`);
    }
    return doc;
  });
  return [chosen, docs];
}

function cmdSelect(args: Args): void {
  const data = args.data as string;
  const rows = loadRows(data);
  const eligible = (row: Row) => pyLen(indications(loadDoc(data, row.set_id))) >= 200;
  const chosen = selectLabels(rows, SEED, LABELS, eligible);
  const labels = chosen.map((setId, index) => {
    const doc = loadDoc(data, setId);
    return {
      set_id: setId,
      title: doc.title,
      drug_key: drugKey(doc.title),
      target: index < TARGETS,
      text_sha256: doc.text_sha256,
      char_count: doc.char_count,
      chunks: chunkLabel(doc).length,
    };
  });
  const runPath = join(data, "run.json");
  const run = existsSync(runPath) ? parseTyped(readFileSync(runPath, "utf8")) : {};
  mkdirSync(FIXTURE, { recursive: true });
  const record = {
    seed: SEED,
    labels_requested: LABELS,
    targets: TARGETS,
    source: "DailyMed human prescription labels from the local pilot corpus",
    source_snapshot: run.catalog_dates ?? null,
    source_generated_at: run.generated_at ?? null,
    rule: "SHA-256 rank of seed:set_id; first label per distinct first title word; indications >= 200 chars",
    labels,
  };
  writeFileSync(
    join(FIXTURE, "selection.json"),
    `${dumps(record, { indent: 2, ensureAscii: true })}\n`,
  );
  console.log(
    `selected ${labels.length} labels, ${labels.reduce((n, l) => n + l.chunks, 0)} chunks`,
  );
}

function cmdBrief(args: Args): void {
  const [chosen, docs] = corpus(args.data as string);
  const out: Json[] = [];
  chosen.labels.forEach((label: Json, i: number) => {
    if (!label.target) return;
    const doc = docs[i];
    const sections = new Map<Json, Json>();
    for (const s of doc.sections)
      sections.set(s.title === undefined ? "" : s.title, s.text === undefined ? "" : s.text);
    out.push({
      set_id: label.set_id,
      title: doc.title,
      forbidden: sortedStrings(nameTokens(doc.title)),
      indications: pySlice(indications(doc), 0, 1500),
      section_titles: [...sections.keys()].slice(0, 25),
    });
  });
  writeFileSync(args.out as string, out.map((row) => `${dumps(row)}\n`).join(""));
  console.log(`${out.length} briefs -> ${args.out}`);
}

function loadQueries(): Json[] {
  const rows = splitlines(readFileSync(join(FIXTURE, "queries.jsonl"), "utf8"))
    .filter((line) => pyStrip(line))
    .map(parseTyped);
  const chosen = new Map<string, Json>(
    selection().labels.map((label: Json) => [label.set_id, label]),
  );
  for (const row of rows) {
    const label = chosen.get(row.target);
    if (!label?.target)
      throw new Exit(`query ${row.id}: target ${row.target} is not a selected target label`);
    const found = leaks(row.text, nameTokens(label.title));
    if (found.length)
      throw new Exit(
        `query ${row.id} (${row.lang}) names the drug: [${found.map((f) => `'${f}'`).join(", ")}]`,
      );
  }
  return rows;
}

// ---------------------------------------------------------------- server

type Sleep = (seconds: number) => Promise<void>;
const realSleep: Sleep = (seconds) => Bun.sleep(seconds * 1000);

export class Api {
  token: string | null = null;
  retries = 0;
  constructor(
    readonly base: string,
    private readonly sleep: Sleep = realSleep,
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
    const payload = body === undefined ? undefined : dumps(body, { ensureAscii: true });
    const attempts = 8;
    for (let attempt = 0; attempt < attempts; attempt++) {
      let response: Response;
      let text: string;
      try {
        response = await fetch(this.base + path, {
          method,
          headers: requestHeaders,
          body: payload,
          signal: AbortSignal.timeout(timeout),
        });
        text = await response.text();
      } catch (error) {
        if (attempt === attempts - 1) throw error;
        await this.sleep(Math.min(60, 2 ** (attempt + 1)));
        continue;
      }
      const code = response.status;
      if (!status.includes(code) && transient(code, text) && attempt < attempts - 1) {
        this.retries++;
        await this.sleep(Math.min(60, 2 ** (attempt + 1)));
        continue;
      }
      if (!status.includes(code)) {
        throw new Error(
          `${method} ${path} -> ${code}: ${pySlice(text, 0, 400).replace(SECRET_SHAPED, "[redacted]")}`,
        );
      }
      return text ? parseTyped(text) : null;
    }
    throw new Error("unreachable");
  }
}

/** The server environment: nothing inherited but PATH, HOME and TMPDIR. */
export function serverEnv(
  inherited: Record<string, string | undefined>,
  listen: number,
  store: string,
  config: Record<string, string>,
): Record<string, string> {
  const env: Record<string, string> = {};
  for (const key of ["PATH", "HOME", "TMPDIR"]) {
    if (inherited[key] !== undefined) env[key] = inherited[key] as string;
  }
  return Object.assign(env, {
    // Explicit settings win over `.env` in cwd (dotenv never overrides).
    COGNIGRAPH_PORT: String(listen),
    COGNIGRAPH_HOST: "127.0.0.1",
    COGNIGRAPH_AUTH_ENABLED: "true",
    COGNIGRAPH_ADMIN_PASSWORD: PASSWORD,
    COGNIGRAPH_HOST_ADMIN_PASSWORD: PASSWORD,
    COGNIGRAPH_JWT_SECRET: SECRET,
    COGNIGRAPH_NATIVE_PATH: join(store, "recall.redb"),
    COGNIGRAPH_DATA_DIR: "",
    COGNIGRAPH_ARTIFACT_CAS_ROOT: "",
    COGNIGRAPH_ARTIFACT_SOURCE: "disabled",
    COGNIGRAPH_M26_LIVE_FIXTURE_DIR: "",
    COGNIGRAPH_GOVERNANCE_ROOT_PUBLIC_KEY: "",
    COGNIGRAPH_STORAGE_MODE: "resident",
    COGNIGRAPH_VECTOR_MODE: "embedded",
    COGNIGRAPH_QUERY_CACHE_ENABLED: "false",
    COGNIGRAPH_RATE_LIMIT_PER_MINUTE: "0",
    COGNIGRAPH_REQUEST_TIMEOUT_SECS: "1800",
    COGNIGRAPH_LOG_FORMAT: "text",
    COGNIGRAPH_JUDGE_MODEL: "",
    COGNIGRAPH_JUDGE_PARTNER_MODEL: "",
    COGNIGRAPH_JWT_TTL_SECS: "86400",
    COGNIGRAPH_CGQL_MAX_SOURCE_ROWS: "0",
    COGNIGRAPH_CGQL_TIME_BUDGET_MS: "0",
    ...config,
  });
}

type Server = { base: string; logLines: () => string[] };

export async function withServer<T>(
  binary: string,
  cwd: string,
  config: Record<string, string>,
  body: (server: Server) => Promise<T>,
): Promise<T> {
  const listen = freePort();
  const store = mkdtempSync(join(tmpdir(), "cg-recall-store-"));
  const env = serverEnv(process.env, listen, store, config);
  const logPath = join(store, "server.log");
  const log = openSync(logPath, "w");
  const base = `http://127.0.0.1:${listen}`;
  const logLines = () =>
    splitlines(readFileSync(logPath, "utf8")).map((line) =>
      pyStrip(line.replace(ANSI, "")).replace(SECRET_SHAPED, "[redacted]"),
    );
  // Spawned inside the try: a binary that cannot start still has its store removed.
  let child: ReturnType<typeof Bun.spawn> | undefined;
  try {
    child = Bun.spawn([binary], { cwd, env, stdout: log, stderr: log });
    let ready = false;
    for (let attempt = 0; attempt < 300 && !ready; attempt++) {
      if (child.exitCode !== null || child.signalCode !== null) {
        throw new Error(`server exited: ${logLines().slice(-5).join(" | ")}`);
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
    return await body({ base, logLines });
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

export async function login(base: string): Promise<Api> {
  const api = new Api(base);
  api.token = (
    await api.call("POST", "/api/auth/login", { username: "admin", password: PASSWORD })
  ).token;
  return api;
}

async function putLabels(api: Api, docs: Json[]): Promise<void> {
  for (const doc of docs) {
    await api.call("POST", "/api/documents", {
      collection: "labels",
      _key: doc.set_id,
      title: doc.title,
      content: doc.text,
    });
  }
}

async function embed(
  api: Api,
  collection: string,
  items: Json[],
  expectedModel: string | null,
  batch = 100,
  providerBatch = 32,
): Promise<string[]> {
  const models = new Set<Json>();
  for (let start = 0; start < items.length; start += batch) {
    const response = await api.call("POST", "/api/documents/embed", {
      collection,
      items: items.slice(start, start + batch),
      batch_size: providerBatch,
    });
    models.add(response.model ?? null);
  }
  if (expectedModel && (models.size !== 1 || !models.has(expectedModel))) {
    throw new Error(
      `${collection} embedded with ${JSON.stringify([...models])}, expected ${expectedModel}`,
    );
  }
  return sortedStrings([...models].filter(Boolean));
}

/** str.split("/", 1)[-1] */
const afterFirstSlash = (id: string) => (id.includes("/") ? id.slice(id.indexOf("/") + 1) : id);

/** ThreadPoolExecutor.map: at most `workers` in flight, results in input order. */
async function mapPool<T, R>(
  items: T[],
  workers: number,
  work: (item: T) => Promise<R>,
): Promise<R[]> {
  const results: R[] = new Array(items.length);
  let next = 0;
  const lane = async () => {
    while (next < items.length) {
      const index = next++;
      results[index] = await work(items[index] as T);
    }
  };
  await Promise.all(Array.from({ length: Math.max(1, Math.min(workers, items.length)) }, lane));
  return results;
}

// ---------------------------------------------------------------- side views

async function cmdSideviews(args: Args): Promise<void> {
  const [, docs] = corpus(args.data as string);
  // The job embeds each side view as it stores it; only the text is kept
  // here (every embedder re-embeds it), so a high-throughput embedder is
  // pinned for this step.
  const config = {
    COGNIGRAPH_COMPLETION_PROVIDER: "openai",
    COGNIGRAPH_COMPLETION_MODEL: args.model as string,
    COGNIGRAPH_SIDEVIEWS_PROVIDER: "openai",
    COGNIGRAPH_SIDEVIEWS_MODEL: args.model as string,
    COGNIGRAPH_EMBEDDING_PROVIDER: "openai",
    COGNIGRAPH_EMBEDDING_MODEL: "text-embedding-3-small",
  };
  const outcome = await withServer(
    join(args.bin as string, "cognigraph-server"),
    args.envDir as string,
    config,
    async ({ base, logLines }) => {
      const lanes = logLines().filter((line) => line.includes("provider configured"));
      if (
        !lanes.some(
          (line) =>
            line.includes("Side-view generation provider configured") &&
            line.includes(args.model as string),
        )
      ) {
        throw new Error(`side-view lane is not ${args.model}: ${JSON.stringify(lanes)}`);
      }
      const api = await login(base);
      for (const doc of docs) {
        await api.call("POST", "/api/documents", {
          collection: "labels",
          _key: doc.set_id,
          title: doc.title,
          text: doc.text,
        });
      }
      const submitted = await api.call(
        "POST",
        "/api/sideviews/generate",
        { collection: "labels", count: args.count },
        [202],
        { "Idempotency-Key": "recall-sideviews" },
      );
      const jobId = submitted.job.id;
      let resumes = 0;
      let job: Json;
      for (;;) {
        job = await api.call("GET", `/api/jobs/${jobId}`);
        if (job.status === "failed" && job.error?.retryable && resumes < 6) {
          resumes++;
          console.log(`  resuming after: ${pySlice(job.error?.message ?? "", 0, 160)}`);
          await Bun.sleep(60_000);
          await api.call(
            "POST",
            `/api/jobs/${jobId}/retry`,
            { mode: "resume", reason: "transient provider error" },
            [200],
            { "Idempotency-Key": `recall-sideviews-resume-${resumes}` },
          );
          continue;
        }
        if (["succeeded", "failed", "canceled"].includes(job.status)) break;
        console.log(`  side views: ${job.progress?.completed ?? null}/${docs.length}`);
        await Bun.sleep(15_000);
      }
      if (job.status !== "succeeded")
        throw new Error(`side-view job ${job.status}: ${JSON.stringify(job.error ?? null)}`);
      const rows = (
        await api.call("POST", "/api/search/query", {
          query:
            "FOR s IN side_views RETURN {id: s._key, document_id: s.document_id, question: s.question, answer: s.answer}",
        })
      ).results;
      return { rows, lanes, job, resumes, retries: api.retries };
    },
  );
  const rows = outcome.rows as Json[];
  rows.sort(
    (a, b) =>
      byCodePoint(a.document_id, b.document_id) ||
      byCodePoint(a.question, b.question) ||
      byCodePoint(a.id, b.id),
  );
  mkdirSync(FIXTURE, { recursive: true });
  writeFileSync(join(FIXTURE, "sideviews.jsonl"), rows.map((row) => `${dumps(row)}\n`).join(""));
  const provenance = {
    model: args.model,
    count_requested: args.count,
    labels: docs.length,
    side_views: rows.length,
    job_progress: outcome.job.progress ?? null,
    provider_lines: outcome.lanes,
    job_resumes: outcome.resumes,
    http_retries: outcome.retries,
    generated_at: isoUtc(),
  };
  writeFileSync(
    join(FIXTURE, "sideviews-provenance.json"),
    `${dumps(provenance, { indent: 2, ensureAscii: true })}\n`,
  );
  console.log(`froze ${rows.length} side views`);
}

// ---------------------------------------------------------------- run

async function runEmbedder(
  api: Api,
  docs: Json[],
  sideviews: Json[],
  queries: Json[],
  expectedModel: string,
  workers: number,
  providerBatch = 32,
) {
  await putLabels(api, docs);
  const chunks = docs.flatMap((doc) => chunkLabel(doc));
  const chunkModels = await embed(api, "label_chunks", chunks, expectedModel, 100, providerBatch);
  const svItems = sideviews.map((row) => ({
    _key: row.id,
    document_id: row.document_id,
    text: row.question,
    answer: row.answer,
  }));
  const svModels = await embed(api, "sv", svItems, expectedModel, 100, providerBatch);
  const jobs = queries.flatMap((query) =>
    Object.keys(CONFIGS).map((name) => [query, name] as const),
  );
  const rows = await mapPool(jobs, workers, async ([query, name]) => {
    const response = await api.call("POST", "/api/search/hybrid", searchBody(query.text, name));
    const results = response.results as Json[];
    const skipped: Record<string, Json> = {};
    for (const key of ["bm25", "side_views"]) if (key in response) skipped[key] = response[key];
    return {
      id: query.id,
      lang: query.lang,
      target: query.target,
      config: name,
      rank: rankOf(query.target, results),
      top: results.map((r) => [
        afterFirstSlash(r.document_id as string),
        r.score instanceof PyFloat ? new PyFloat(pyRound(r.score.value, 6)) : r.score,
      ]),
      skipped,
    };
  });
  const degraded = rows.filter((row) => Object.keys(row.skipped).length);
  if (degraded.length) {
    throw new Error(
      `${degraded.length} searches lost a leg, first: ${JSON.stringify(degraded[0]?.skipped)}`,
    );
  }
  return {
    chunks: chunks.length,
    side_views: svItems.length,
    models: sortedStrings(new Set([...chunkModels, ...svModels])),
    searches: rows,
  };
}

async function cmdRun(args: Args): Promise<void> {
  const [, docs] = corpus(args.data as string);
  const sideviews = splitlines(readFileSync(join(FIXTURE, "sideviews.jsonl"), "utf8"))
    .filter(Boolean)
    .map(parseTyped);
  const queries = loadQueries();
  const [provider, model] = EMBEDDERS[args.embedder as string] as [string, string];
  const config: Record<string, string> = {
    COGNIGRAPH_EMBEDDING_PROVIDER: provider,
    COGNIGRAPH_EMBEDDING_MODEL: model,
  };
  if (provider === "ollama") config.OLLAMA_BASE_URL = args.ollamaUrl as string;
  const endpoint = embeddingEndpoint(
    args.embedder as string,
    process.env,
    args.sidecarUrl as string,
  );
  Object.assign(config, endpoint);
  const sidecar = SIDECAR_EMBEDDERS.has(args.embedder as string);
  // The server logs the separate endpoint for a sidecar and a hosted endpoint alike.
  const separate = "COGNIGRAPH_EMBEDDING_BASE_URL" in endpoint;
  const settings = EMBEDDER_SETTINGS[args.embedder as string] ?? {};
  Object.assign(config, settings);
  const started = isoUtc();
  const providerBatch = providerBatchFor(args.embedder as string);
  const [result, lines] = await withServer(
    join(args.bin as string, "cognigraph-server"),
    args.envDir as string,
    config,
    async ({ base, logLines }) => {
      const found = logLines().filter((line) => line.toLowerCase().includes("provider"));
      if (!found.some((line) => line.includes(PROVIDER_LOG[provider] as string))) {
        throw new Error(`embedding provider is not ${provider}: ${JSON.stringify(found)}`);
      }
      if (found.some((line) => line.includes(SIDECAR_LOG)) !== separate) {
        throw new Error(
          `the embedding endpoint is not ${separate ? "the separate endpoint" : "the provider's"}: ${JSON.stringify(found)}`,
        );
      }
      const hinted = logLines().some((line) => line.includes(HINTS_LOG));
      if (hinted !== (settings.COGNIGRAPH_EMBEDDING_INPUT_HINTS === "true")) {
        throw new Error(
          `input hints are ${hinted ? "on" : "off"}, not as ${args.embedder} sets them`,
        );
      }
      const expectedSize = requestedDimensions(settings);
      if (!dimensionsLogged(logLines(), expectedSize)) {
        throw new Error(
          `the start log does not confirm ${expectedSize ?? "the model's own"} dimensions`,
        );
      }
      const api = await login(base);
      const outcome = await runEmbedder(
        api,
        docs,
        sideviews,
        queries,
        model,
        args.workers as number,
        providerBatch,
      );
      const sizes: Record<string, (number | null)[]> = {};
      for (const collection of ["label_chunks", "sv"]) {
        sizes[collection] = (
          await api.call("POST", "/api/search/query", {
            query: `FOR d IN ${collection} RETURN d._vector.dimension`,
          })
        ).results;
      }
      return [
        { ...outcome, vector_dimensions: storedDimensions(sizes, expectedSize) },
        found,
      ] as const;
    },
  );
  mkdirSync(args.out as string, { recursive: true });
  const record = {
    ...result,
    embedder: args.embedder,
    provider,
    model,
    started_at: started,
    finished_at: isoUtc(),
    provider_lines: lines,
    ...(Object.keys(settings).length ? { settings } : {}),
    ...(sidecar ? { sidecar_url: args.sidecarUrl } : {}),
    ...(separate && !sidecar
      ? { endpoint_host: new URL(endpoint.COGNIGRAPH_EMBEDDING_BASE_URL as string).host }
      : {}),
    labels: docs.length,
    queries: queries.length,
    provider_batch: providerBatch,
  };
  writeFileSync(join(args.out as string, `results-${args.embedder}.json`), `${dumps(record)}\n`);
  const summary = summarize(result.searches);
  const english = Object.fromEntries(
    Object.entries(summary)
      .filter(([key]) => key.startsWith("en/"))
      .map(([key, value]) => [key, value["mrr@10"]]),
  );
  console.log(dumps({ [args.embedder as string]: english }, { ensureAscii: true }));
}

// ---------------------------------------------------------------- preflight

function startFakeEmbedder() {
  return Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    async fetch(request) {
      const body = parseTyped(await request.text());
      const inputs: string[] = Array.isArray(body.input) ? body.input : [body.input];
      const data = inputs.map((text, index) => ({
        embedding: fakeEmbedding(text).map((v) => new PyFloat(v)),
        index,
      }));
      const payload = dumps(
        { data, model: body.model ?? null, usage: { prompt_tokens: 1, total_tokens: 1 } },
        { ensureAscii: true },
      );
      return new Response(payload, { headers: { "Content-Type": "application/json" } });
    },
  });
}

async function cmdPreflight(args: Args): Promise<void> {
  const [, all] = corpus(args.data as string);
  const docs = all.slice(0, args.labels as number);
  const keys = new Set(docs.map((doc) => doc.set_id));
  const fake = startFakeEmbedder();
  const queries = docs.slice(0, args.queries as number).map((doc, i) => ({
    id: `p${i}`,
    lang: "en",
    target: doc.set_id,
    text: pySlice(indications(doc), 0, 160),
  }));
  const sideviews = docs.map((doc) => ({
    id: `sv-${doc.set_id}`,
    document_id: `labels/${doc.set_id}`,
    question: `What is it used for? ${pySlice(indications(doc), 0, 80)}`,
    answer: "n/a",
  }));
  const config = {
    COGNIGRAPH_EMBEDDING_PROVIDER: "openai",
    COGNIGRAPH_EMBEDDING_MODEL: "fake-hash-64",
    OPENAI_API_KEY: "preflight-not-a-key",
    OPENAI_BASE_URL: `http://127.0.0.1:${fake.port}`,
    GEMINI_API_KEY: "",
  };
  const cwd = mkdtempSync(join(tmpdir(), "cg-recall-cwd-"));
  let result: Awaited<ReturnType<typeof runEmbedder>>;
  try {
    result = await withServer(
      join(args.bin as string, "cognigraph-server"),
      cwd,
      config,
      async ({ base }) =>
        runEmbedder(
          await login(base),
          docs,
          sideviews,
          queries,
          "fake-hash-64",
          args.workers as number,
        ),
    );
  } finally {
    fake.stop(true);
    rmSync(cwd, { recursive: true, force: true });
  }
  const summary = summarize(result.searches);
  for (const key of ["en/bm25", "en/vector", "en/vector+sv", "en/hybrid+sv"])
    console.log(key, pyRepr(summary[key]));
  const value = (key: string, name: string) => num(summary[key][name]);
  const check = (ok: boolean, message: string) => {
    if (!ok) throw new Exit(`AssertionError: ${message}`);
  };
  check(
    result.searches.every((row) => keys.has(row.target)),
    "",
  );
  check(
    value("en/bm25", "recall@10") > 0.5,
    "BM25 over indications excerpts must find most targets",
  );
  check(value("en/vector", "recall@10") > 0.0, "the vector leg returned nothing");
  check(value("en/vector+sv", "mrr@10") >= value("en/vector", "mrr@10") - 0.2, "");
  console.log(
    `PASS: preflight (${docs.length} labels, ${result.chunks} chunks, ${queries.length} queries)`,
  );
}

// ---------------------------------------------------------------- arguments

type Args = {
  command: string;
  data?: string;
  bin?: string;
  envDir?: string;
  workers?: number;
  out?: string;
  model?: string;
  count?: number;
  embedder?: string;
  ollamaUrl?: string;
  sidecarUrl?: string;
  labels?: number;
  queries?: number;
  results?: string;
  reference?: string;
};

const COMMANDS = ["select", "brief", "sideviews", "run", "report", "preflight"];

function usage(message: string): never {
  console.error(
    `usage: bun embedding-recall-benchmark.ts [--inputs DIR] {${COMMANDS.join(",")}} ...`,
  );
  console.error(`error: ${message}`);
  process.exit(2);
}

export function parseArgs(argv: string[]): Args & { inputs: string } {
  let inputs = FIXTURE;
  let i = 0;
  const take = (flag: string) => {
    const value = argv[i + 1];
    if (value === undefined) usage(`argument ${flag}: expected one argument`);
    i += 2;
    return value;
  };
  while (argv[i]?.startsWith("--")) {
    const [flag, inline] = (argv[i] as string).split(/=(.*)/s, 2) as [string, string | undefined];
    if (flag !== "--inputs") usage(`unrecognized arguments: ${argv[i]}`);
    if (inline !== undefined) {
      inputs = inline;
      i++;
    } else inputs = take(flag);
  }
  const command = argv[i];
  if (!command || !COMMANDS.includes(command))
    usage(`argument command: invalid choice: ${command ?? "(none)"}`);
  i++;
  const integer = (flag: string, text: string) => {
    if (!/^[+-]?\d+$/.test(pyStrip(text))) usage(`argument ${flag}: invalid int value: '${text}'`);
    return Number(text);
  };
  const spec: Record<string, [keyof Args, "path" | "int" | "text"]> = {};
  if (command !== "report") spec["--data"] = ["data", "path"];
  if (["sideviews", "run", "preflight"].includes(command)) {
    spec["--bin"] = ["bin", "path"];
    spec["--workers"] = ["workers", "int"];
  }
  if (["sideviews", "run"].includes(command)) spec["--env-dir"] = ["envDir", "path"];
  if (["brief", "run"].includes(command)) spec["--out"] = ["out", "path"];
  if (command === "sideviews") {
    spec["--model"] = ["model", "text"];
    spec["--count"] = ["count", "int"];
  }
  if (command === "run") {
    spec["--embedder"] = ["embedder", "text"];
    spec["--ollama-url"] = ["ollamaUrl", "text"];
    spec["--sidecar-url"] = ["sidecarUrl", "text"];
  }
  if (command === "preflight") {
    spec["--labels"] = ["labels", "int"];
    spec["--queries"] = ["queries", "int"];
  }
  if (command === "report") {
    spec["--results"] = ["results", "path"];
    spec["--reference"] = ["reference", "text"];
  }
  const args: Args = {
    command,
    ...(command !== "report" ? { data: join(REPO, "data/dailymed-pilot") } : {}),
    ...(["sideviews", "run", "preflight"].includes(command) ? { workers: 4 } : {}),
    ...(command === "sideviews" ? { model: "gpt-5.6-luna", count: 10 } : {}),
    ...(command === "run"
      ? { ollamaUrl: "http://127.0.0.1:11434", sidecarUrl: "http://127.0.0.1:8081/v1" }
      : {}),
    ...(command === "preflight" ? { labels: 20, queries: 20 } : {}),
    ...(command === "report" ? { reference: "gemini-2" } : {}),
  };
  const given = new Set<string>();
  while (i < argv.length) {
    const [flag, inline] = (argv[i] as string).split(/=(.*)/s, 2) as [string, string | undefined];
    const entry = spec[flag];
    if (!entry) usage(`unrecognized arguments: ${argv[i]}`);
    let text: string;
    if (inline !== undefined) {
      text = inline;
      i++;
    } else text = take(flag);
    const [name, kind] = entry;
    (args as Record<string, Json>)[name] =
      kind === "int" ? integer(flag, text) : kind === "path" ? resolve(text) : text;
    given.add(flag);
  }
  const required = [
    ...(["sideviews", "run", "preflight"].includes(command) ? ["--bin"] : []),
    ...(["sideviews", "run"].includes(command) ? ["--env-dir"] : []),
    ...(["brief", "run"].includes(command) ? ["--out"] : []),
    ...(command === "run" ? ["--embedder"] : []),
    ...(command === "report" ? ["--results"] : []),
  ].filter((flag) => !given.has(flag));
  if (required.length) usage(`the following arguments are required: ${required.join(", ")}`);
  if (command === "run" && !((args.embedder as string) in EMBEDDERS)) {
    usage(
      `argument --embedder: invalid choice: '${args.embedder}' (choose from ${Object.keys(EMBEDDERS)
        .sort()
        .map((e) => `'${e}'`)
        .join(", ")})`,
    );
  }
  if (args.data) args.data = resolve(args.data);
  return { ...args, inputs: resolve(inputs) };
}

if (import.meta.main) {
  const args = parseArgs(process.argv.slice(2));
  FIXTURE = args.inputs;
  try {
    if (args.command === "select") cmdSelect(args);
    else if (args.command === "brief") cmdBrief(args);
    else if (args.command === "sideviews") await cmdSideviews(args);
    else if (args.command === "run") await cmdRun(args);
    else if (args.command === "report")
      console.log(writeReport(args.results as string, args.reference as string));
    else await cmdPreflight(args);
  } catch (error) {
    if (error instanceof Exit) {
      console.error(error.message);
      process.exit(1);
    }
    throw error;
  }
}
