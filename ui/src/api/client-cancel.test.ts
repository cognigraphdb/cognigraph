import { afterEach, expect, test } from "bun:test";
import { CogniGraphApi, RequestTimeoutError } from "./client.ts";

const realFetch = globalThis.fetch;
afterEach(() => {
  globalThis.fetch = realFetch;
});

type Call = { url: string; init: RequestInit; settle: (response: Response) => void };

/** A server that answers only when the test settles a call, and whose
 * pending calls fail as a browser's do when their signal aborts. */
function slowServer() {
  const calls: Call[] = [];
  globalThis.fetch = ((url: RequestInfo | URL, init: RequestInit = {}) =>
    new Promise<Response>((resolve, reject) => {
      calls.push({ url: String(url), init, settle: resolve });
      init.signal?.addEventListener("abort", () => reject(init.signal?.reason), { once: true });
    })) as typeof fetch;
  return calls;
}

/** The error a request ends with, or undefined. A plain await, unlike
 * `expect(...).rejects`, lets the per-test timeout fail a request that never
 * settles instead of hanging the runner. */
const failure = (request: Promise<unknown>) =>
  request.then(
    () => undefined,
    (error: unknown) => error,
  );

const ok = () => new Response(JSON.stringify({ ok: true }), { status: 200 });
const api = (timeoutMs = 10_000) =>
  new CogniGraphApi({ baseUrl: "http://127.0.0.1:38471", token: "" }, timeoutMs);

test("a read without an answer ends with a timeout error and is aborted", async () => {
  const calls = slowServer();
  const read = api(30).get("/collections");
  expect(await failure(read)).toBeInstanceOf(RequestTimeoutError);
  expect(calls[0]?.init.signal?.aborted).toBe(true);
});

test("a timeout error says how long the console waited", async () => {
  slowServer();
  const error = await failure(api(1_500).get("/collections"));
  expect((error as Error).message).toContain("within 2 s");
});

test("the caller's signal aborts a read, and the error is the caller's abort", async () => {
  const calls = slowServer();
  const owner = new AbortController();
  const read = api().post(
    "/search/query",
    { query: "FOR d IN docs RETURN d" },
    { signal: owner.signal },
  );
  owner.abort();
  const error = await failure(read);
  expect(error).not.toBeInstanceOf(RequestTimeoutError);
  expect((error as Error).name).toBe("AbortError");
  expect(calls[0]?.init.signal?.aborted).toBe(true);
});

test("a read answered in time is not affected", async () => {
  const calls = slowServer();
  const owner = new AbortController();
  const read = api(1_000).postExact(
    "/search/query",
    { query: "RETURN 1" },
    { signal: owner.signal },
  );
  calls[0]?.settle(ok());
  expect(await read).toEqual({ ok: true });
  expect(calls[0]?.init.signal?.aborted).toBe(false);
});

test("a write is never aborted: past the timeout the caller gets an error and the request goes on", async () => {
  const calls = slowServer();
  for (const write of [
    (client: CogniGraphApi) => client.post("/documents/notes", { title: "draft" }),
    (client: CogniGraphApi) => client.patch("/documents/notes/a", { title: "draft" }),
    (client: CogniGraphApi) => client.patchExact("/documents/notes/a", { title: "draft" }),
    (client: CogniGraphApi) => client.delete("/documents/notes/a"),
  ]) {
    expect(await failure(write(api(20)))).toBeInstanceOf(RequestTimeoutError);
  }
  expect(calls).toHaveLength(4);
  for (const call of calls) expect(call.init.signal).toBeUndefined();
  // The server still answers each of them; nothing was cut.
  for (const call of calls) call.settle(ok());
});

test("the snapshot download and the metrics read are bounded too", async () => {
  const calls = slowServer();
  const client = api(20);
  expect(await failure(client.download("/snapshot"))).toBeInstanceOf(RequestTimeoutError);
  expect(await failure(client.metricsText())).toBeInstanceOf(RequestTimeoutError);
  expect(calls.map((call) => call.init.signal?.aborted)).toEqual([true, true]);
});

test("a timed-out health poll reports the server offline with the timeout", async () => {
  slowServer();
  const health = await api(20).health();
  expect(health.status).toBe("offline");
  expect(health.error).toContain("No answer from the server");
});
