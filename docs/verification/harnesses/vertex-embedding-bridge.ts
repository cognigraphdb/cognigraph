// Vertex AI embedding bridge for the recall benchmark.
//
// Written for the December 2026 rerun on 2.9.17, when the server's `gemini`
// embedding provider called the Gemini Developer API with an API key only.
// Since 2.9.25 the provider runs on Vertex AI itself
// (COGNIGRAPH_GEMINI_VERTEX_PROJECT); the bridge stays to replay that run. It
// listens on 127.0.0.1, accepts the OpenAI-format `POST /v1/embeddings`
// the server's `openai` provider sends to COGNIGRAPH_EMBEDDING_BASE_URL, and
// calls Vertex AI `embedContent` once per input with a token from
// `gcloud auth application-default print-access-token`. No task type, title or
// output size is sent, matching the provider defaults of the benchmark.
//
//   bun docs/verification/harnesses/vertex-embedding-bridge.ts \
//     [--port 8084] [--location global] [--concurrency 8] [--project ID]
//
// The project defaults to `gcloud config get-value project` and is never
// written anywhere. Requests that carry an Authorization header are refused:
// the server must reach the bridge without a key.

export class RequestRefused extends Error {}

export type EmbedOne = (text: string, model: string) => Promise<number[]>;

const MODEL = /^[a-z0-9][a-z0-9.-]*$/;

export function vertexUrl(project: string, location: string, model: string): string {
  const host =
    location === "global" ? "aiplatform.googleapis.com" : `${location}-aiplatform.googleapis.com`;
  return `https://${host}/v1/projects/${project}/locations/${location}/publishers/google/models/${model}:embedContent`;
}

export function vertexBody(text: string) {
  return { content: { role: "user", parts: [{ text }] } };
}

/** The model and inputs of an OpenAI embeddings request; anything else is refused. */
export function parseRequest(body: unknown): { model: string; inputs: string[] } {
  if (body === null || typeof body !== "object" || Array.isArray(body)) {
    throw new RequestRefused("the request body must be a JSON object");
  }
  const { model, input, ...rest } = body as Record<string, unknown>;
  if (typeof model !== "string" || !MODEL.test(model)) {
    throw new RequestRefused("model must be a lower-case model name");
  }
  const inputs = typeof input === "string" ? [input] : input;
  if (
    !Array.isArray(inputs) ||
    inputs.length === 0 ||
    !inputs.every((item) => typeof item === "string")
  ) {
    throw new RequestRefused("input must be a string or a non-empty array of strings");
  }
  for (const [key, value] of Object.entries(rest)) {
    if (key === "encoding_format" && value === "float") continue;
    if (key === "user") continue;
    throw new RequestRefused(`${key} is not supported by the bridge`);
  }
  return { model, inputs: inputs as string[] };
}

type Attempt<T> = { status: number; value: T | undefined; message: string };

const RETRIED = (status: number) => status === 429 || status >= 500;

/** Retries throttling and server errors with exponential backoff; other statuses fail at once. */
export async function withRetry<T>(
  attempt: () => Promise<Attempt<T>>,
  sleep: (ms: number) => Promise<void> = Bun.sleep,
  attempts = 8,
): Promise<T> {
  let last: Attempt<T> | undefined;
  for (let n = 0; n < attempts; n++) {
    last = await attempt();
    if (last.status >= 200 && last.status < 300 && last.value !== undefined) return last.value;
    if (!RETRIED(last.status)) break;
    if (n < attempts - 1) await sleep(Math.min(60_000, 1000 * 2 ** n));
  }
  throw new Error(`Vertex ${last?.status}: ${last?.message}`);
}

/** Embeds every input, at most `concurrency` at a time, in input order. */
export async function embedAll(
  inputs: string[],
  one: (text: string) => Promise<number[]>,
  concurrency: number,
): Promise<number[][]> {
  const vectors: number[][] = new Array(inputs.length);
  let next = 0;
  const lane = async () => {
    while (next < inputs.length) {
      const index = next++;
      vectors[index] = await one(inputs[index] as string);
    }
  };
  await Promise.all(
    Array.from({ length: Math.max(1, Math.min(concurrency, inputs.length)) }, lane),
  );
  return vectors;
}

const json = (status: number, body: unknown) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

export function startBridge(options: { embedOne: EmbedOne; concurrency: number; port?: number }) {
  let requests = 0;
  let inputs = 0;
  let refused = 0;
  const refuse = (status: number, message: string) => {
    refused++;
    return json(status, { error: { message } });
  };
  const server = Bun.serve({
    port: options.port ?? 0,
    hostname: "127.0.0.1",
    idleTimeout: 0,
    async fetch(request) {
      const path = new URL(request.url).pathname;
      if (path !== "/v1/embeddings" && path !== "/embeddings")
        return refuse(404, "only /v1/embeddings");
      if (request.method !== "POST") return refuse(405, "POST only");
      if (request.headers.has("authorization"))
        return refuse(401, "the bridge takes no credentials");
      let parsed: { model: string; inputs: string[] };
      try {
        parsed = parseRequest(await request.json());
      } catch (error) {
        return refuse(
          400,
          error instanceof RequestRefused ? error.message : "the body is not JSON",
        );
      }
      requests++;
      inputs += parsed.inputs.length;
      try {
        const vectors = await embedAll(
          parsed.inputs,
          (text) => options.embedOne(text, parsed.model),
          options.concurrency,
        );
        return json(200, {
          object: "list",
          model: parsed.model,
          data: vectors.map((embedding, index) => ({ object: "embedding", index, embedding })),
        });
      } catch (error) {
        return json(502, { error: { message: String((error as Error).message ?? error) } });
      }
    },
  });
  return {
    url: `http://127.0.0.1:${server.port}/v1`,
    seen: () => ({ requests, inputs, refused }),
    stop: () => server.stop(true),
  };
}

/** A Vertex caller that refreshes its access token every 30 minutes. */
export function vertexEmbedder(project: string, location: string): EmbedOne {
  let token = "";
  let fetchedAt = 0;
  const accessToken = async () => {
    if (!token || Date.now() - fetchedAt > 30 * 60_000) {
      token = (
        await Bun.$`gcloud auth application-default print-access-token`.quiet().text()
      ).trim();
      fetchedAt = Date.now();
    }
    return token;
  };
  return (text, model) =>
    withRetry(async () => {
      const response = await fetch(vertexUrl(project, location, model), {
        method: "POST",
        headers: {
          authorization: `Bearer ${await accessToken()}`,
          "x-goog-user-project": project,
          "content-type": "application/json",
        },
        body: JSON.stringify(vertexBody(text)),
        signal: AbortSignal.timeout(120_000),
      });
      const body = (await response.json().catch(() => ({}))) as {
        embedding?: { values?: number[] };
        error?: { message?: string };
      };
      const values = body.embedding?.values;
      return {
        status: response.ok && !values ? 502 : response.status,
        value: values,
        message: body.error?.message ?? (values ? "" : "no embedding in the answer"),
      };
    });
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  const flag = (name: string, fallback: string) => {
    const at = args.indexOf(name);
    return at >= 0 && args[at + 1] ? (args[at + 1] as string) : fallback;
  };
  const project =
    flag("--project", "") || (await Bun.$`gcloud config get-value project`.quiet().text()).trim();
  if (!project) throw new Error("no project: pass --project or set one with gcloud config");
  const location = flag("--location", "global");
  const bridge = startBridge({
    embedOne: vertexEmbedder(project, location),
    concurrency: Number(flag("--concurrency", "8")),
    port: Number(flag("--port", "8084")),
  });
  console.log(`Vertex embedding bridge on ${bridge.url} (location ${location})`);
  const report = () => console.log(`${new Date().toISOString()} ${JSON.stringify(bridge.seen())}`);
  setInterval(report, 60_000);
  process.on("SIGTERM", () => {
    report();
    bridge.stop();
    process.exit(0);
  });
}
