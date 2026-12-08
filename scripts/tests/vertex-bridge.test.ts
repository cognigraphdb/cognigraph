// The Vertex embedding bridge answers the server's OpenAI-format embedding
// requests by calling Vertex AI embedContent once per input with a Google
// access token. It keeps input order, retries only throttling and server
// errors, refuses requests it cannot translate and never accepts credentials
// from its caller.
import { afterEach, describe, expect, test } from "bun:test";
import {
  type EmbedOne,
  embedAll,
  parseRequest,
  RequestRefused,
  startBridge,
  vertexBody,
  vertexUrl,
  withRetry,
} from "../../docs/verification/harnesses/vertex-embedding-bridge";
import { rejects } from "./rejects";

describe("vertexUrl", () => {
  test("the global location uses the host without a region", () => {
    expect(vertexUrl("p1", "global", "gemini-embedding-2")).toBe(
      "https://aiplatform.googleapis.com/v1/projects/p1/locations/global/publishers/google/models/gemini-embedding-2:embedContent",
    );
  });
  test("a regional location uses the regional host", () => {
    expect(vertexUrl("p1", "us-central1", "m")).toBe(
      "https://us-central1-aiplatform.googleapis.com/v1/projects/p1/locations/us-central1/publishers/google/models/m:embedContent",
    );
  });
});

test("vertexBody sends the text as one user part, with no task type", () => {
  expect(vertexBody("héllo\n")).toEqual({
    content: { role: "user", parts: [{ text: "héllo\n" }] },
  });
});

describe("parseRequest", () => {
  test("accepts a string or an array of strings", () => {
    expect(parseRequest({ model: "gemini-embedding-2", input: "a" })).toEqual({
      model: "gemini-embedding-2",
      inputs: ["a"],
    });
    expect(parseRequest({ model: "gemini-embedding-2", input: ["a", ""] }).inputs).toEqual([
      "a",
      "",
    ]);
  });
  test.each([
    [{ input: ["a"] }, "model"],
    [{ model: "../x", input: ["a"] }, "model"],
    [{ model: "Gemini Embedding", input: ["a"] }, "model"],
    [{ model: "m" }, "input"],
    [{ model: "m", input: [] }, "input"],
    [{ model: "m", input: [1] }, "input"],
    [{ model: "m", input: [["a"]] }, "input"],
    [{ model: "m", input: ["a"], dimensions: 256 }, "dimensions"],
    [{ model: "m", input: ["a"], encoding_format: "base64" }, "encoding_format"],
    [null, "object"],
    [["a"], "object"],
  ])("refuses %j (%s)", (body, word) => {
    expect(() => parseRequest(body)).toThrow(RequestRefused);
    expect(() => parseRequest(body)).toThrow(word);
  });
  test("accepts encoding_format float", () => {
    expect(parseRequest({ model: "m", input: ["a"], encoding_format: "float" }).inputs).toEqual([
      "a",
    ]);
  });
});

describe("withRetry", () => {
  const noSleep = async () => {};
  test("retries 429 and 5xx, then returns the success", async () => {
    const statuses = [429, 500, 503, 200];
    let calls = 0;
    const result = await withRetry(async () => {
      const status = statuses[calls++] as number;
      return { status, value: status === 200 ? "ok" : undefined, message: `s${status}` };
    }, noSleep);
    expect(result).toBe("ok");
    expect(calls).toBe(4);
  });
  test("does not retry a 400 or 403", async () => {
    for (const status of [400, 403, 404]) {
      let calls = 0;
      (
        await rejects(
          withRetry(async () => {
            calls++;
            return { status, value: undefined, message: "bad" };
          }, noSleep),
        )
      ).toThrow(`${status}`);
      expect(calls).toBe(1);
    }
  });
  test("gives up after the attempt limit", async () => {
    let calls = 0;
    (
      await rejects(
        withRetry(
          async () => {
            calls++;
            return { status: 429, value: undefined, message: "slow down" };
          },
          noSleep,
          3,
        ),
      )
    ).toThrow("429");
    expect(calls).toBe(3);
  });
});

describe("embedAll", () => {
  test("keeps input order with several in flight", async () => {
    const delays = [30, 0, 10, 0, 20];
    let inFlight = 0;
    let most = 0;
    const one = async (text: string): Promise<number[]> => {
      inFlight++;
      most = Math.max(most, inFlight);
      await Bun.sleep(delays[Number(text)] as number);
      inFlight--;
      return [Number(text)];
    };
    expect(await embedAll(["0", "1", "2", "3", "4"], one, 2)).toEqual([[0], [1], [2], [3], [4]]);
    expect(most).toBe(2);
  });
  test("one failure fails the whole request", async () => {
    const one = async (text: string): Promise<number[]> => {
      if (text === "b") throw new Error("upstream 400");
      return [1];
    };
    (await rejects(embedAll(["a", "b", "c"], one, 3))).toThrow("upstream 400");
  });
});

describe("the bridge", () => {
  let stop: (() => void) | undefined;
  afterEach(() => stop?.());
  const start = (one: EmbedOne) => {
    const bridge = startBridge({ embedOne: one, concurrency: 4 });
    stop = bridge.stop;
    return bridge;
  };
  const post = (url: string, body: unknown, headers: Record<string, string> = {}) =>
    fetch(`${url}/embeddings`, {
      method: "POST",
      headers: { "content-type": "application/json", ...headers },
      body: JSON.stringify(body),
    });

  test("answers in OpenAI format with indexes and the requested model", async () => {
    const seen: string[][] = [];
    const bridge = start(async (text, model) => {
      seen.push([text, model]);
      return [text.length, 0.5];
    });
    const response = await post(bridge.url, { model: "gemini-embedding-2", input: ["ab", "c"] });
    expect(response.status).toBe(200);
    expect(await response.json()).toEqual({
      object: "list",
      model: "gemini-embedding-2",
      data: [
        { object: "embedding", index: 0, embedding: [2, 0.5] },
        { object: "embedding", index: 1, embedding: [1, 0.5] },
      ],
    });
    expect(seen.sort()).toEqual([
      ["ab", "gemini-embedding-2"],
      ["c", "gemini-embedding-2"],
    ]);
    expect(bridge.seen()).toEqual({ requests: 1, inputs: 2, refused: 0 });
  });

  test("refuses credentials, other methods and untranslatable bodies without calling Vertex", async () => {
    let calls = 0;
    const bridge = start(async () => {
      calls++;
      return [1];
    });
    expect(
      (await post(bridge.url, { model: "m", input: ["a"] }, { authorization: "Bearer x" })).status,
    ).toBe(401);
    expect((await fetch(`${bridge.url}/embeddings`)).status).toBe(405);
    expect((await post(bridge.url, { model: "m", input: [] })).status).toBe(400);
    const notJson = await fetch(`${bridge.url}/embeddings`, { method: "POST", body: "{" });
    expect(notJson.status).toBe(400);
    expect((await post(`${bridge.url}/other`, { model: "m", input: ["a"] })).status).toBe(404);
    expect(calls).toBe(0);
    expect(bridge.seen().refused).toBe(5);
  });

  test("an upstream failure answers 502 with the upstream message", async () => {
    const bridge = start(async () => {
      throw new Error("Vertex 403: permission denied");
    });
    const response = await post(bridge.url, { model: "m", input: ["a"] });
    expect(response.status).toBe(502);
    expect(((await response.json()) as { error: { message: string } }).error.message).toContain(
      "403",
    );
  });

  test("listens on the loopback address only", () => {
    const bridge = start(async () => [1]);
    expect(bridge.url.startsWith("http://127.0.0.1:")).toBe(true);
  });
});
