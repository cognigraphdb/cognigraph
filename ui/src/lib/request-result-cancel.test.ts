import { afterEach, expect, test } from "bun:test";
import { CogniGraphApi } from "../api/client.ts";
import { createRequestResult } from "./request-result.ts";

const realFetch = globalThis.fetch;
afterEach(() => {
  globalThis.fetch = realFetch;
});

/** The signal a run hands its work, and a promise that fails when it aborts. */
function abortableWork() {
  let seen: AbortSignal | undefined;
  const work = (signal: AbortSignal) => {
    seen = signal;
    return new Promise<string>((_, reject) =>
      signal.addEventListener("abort", () => reject(signal.reason), { once: true }),
    );
  };
  return { work, signal: () => seen as AbortSignal };
}

test("a newer run aborts the read in flight", async () => {
  const store = createRequestResult<string>();
  const first = abortableWork();
  const older = store.run(first.work);
  const newer = store.run(async () => "newer");
  await Promise.all([older, newer]);
  expect(first.signal().aborted).toBe(true);
  expect(store.getSnapshot()).toMatchObject({ status: "success", data: "newer" });
});

test("invalidating the result (leaving the screen or changing the input) aborts the read", async () => {
  const store = createRequestResult<string>();
  const read = abortableWork();
  const pending = store.run(read.work);
  store.invalidate();
  await pending;
  expect(read.signal().aborted).toBe(true);
  expect(store.getSnapshot()).toEqual({ status: "idle" });
});

test("cancel aborts the read and says so; a later run starts clean", async () => {
  const store = createRequestResult<string>();
  const read = abortableWork();
  const notices: string[] = [];
  const pending = store.run(read.work, (data) => notices.push(data));
  store.cancel();
  await pending;
  expect(read.signal().aborted).toBe(true);
  expect(store.getSnapshot()).toMatchObject({ status: "error", error: "Cancelled" });
  expect(notices).toEqual([]);
  await store.run(async (signal) => (signal.aborted ? "stale signal" : "fresh"));
  expect(store.getSnapshot()).toMatchObject({ status: "success", data: "fresh" });
});

test("cancel with nothing in flight changes nothing", async () => {
  const store = createRequestResult<string>();
  await store.run(async () => "done");
  store.cancel();
  expect(store.getSnapshot()).toMatchObject({ status: "success", data: "done" });
});

test("a write in flight when the screen is left still reaches the server and completes", async () => {
  const sent: RequestInit[] = [];
  let answer!: (response: Response) => void;
  globalThis.fetch = ((_url: RequestInfo | URL, init: RequestInit = {}) => {
    sent.push(init);
    return new Promise<Response>((resolve) => {
      answer = resolve;
    });
  }) as typeof fetch;
  const api = new CogniGraphApi({ baseUrl: "http://127.0.0.1:38471", token: "" });
  const store = createRequestResult<unknown>();
  let written: unknown;
  // A write ignores the run's signal, as the Lua console's run does.
  const pending = store.run(async () => {
    written = await api.post("/lua/execute", { script: "return 1" });
    return written;
  });
  store.invalidate();
  expect(sent[0]?.signal).toBeUndefined();
  answer(new Response(JSON.stringify({ result: 1 }), { status: 200 }));
  await pending;
  expect(written).toEqual({ result: 1 });
  expect(store.getSnapshot()).toEqual({ status: "idle" });
});
