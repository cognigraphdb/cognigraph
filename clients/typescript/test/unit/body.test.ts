import { describe, expect, test } from "bun:test";
import { CogniGraph, CogniGraphError, NetworkError, TimeoutError } from "../../src/index.js";
import { rejects } from "../rejects.js";
import { fakeFetch } from "./fake.js";

const BASE = "http://db.test:3000/";
const fast = { attempts: 3, baseMs: 1, maxMs: 5 };
const ok = { status: 200, json: { results: [1] } };

// The headers arrive and the body then fails: these replies come from the
// fake as a 200 whose body stream stalls until the request is aborted, or
// breaks with a socket error.

describe("a body that fails after the headers", () => {
  test("a stall past the timeout is a TimeoutError", async () => {
    const fake = fakeFetch("body-hang");
    const db = new CogniGraph({ baseUrl: BASE, fetch: fake.fetch, timeoutMs: 20 });
    const error = await db.query("RETURN 1").catch((e: unknown) => e);
    expect(error).toBeInstanceOf(TimeoutError);
    expect((error as TimeoutError).status).toBe(0);
    expect((error as TimeoutError).retryable).toBe(true);
  });

  test("a reset is a NetworkError", async () => {
    const fake = fakeFetch("body-reset");
    const db = new CogniGraph({ baseUrl: BASE, fetch: fake.fetch });
    const error = await db.query("RETURN 1").catch((e: unknown) => e);
    expect(error).toBeInstanceOf(NetworkError);
    expect((error as NetworkError).status).toBe(0);
    expect((error as NetworkError).message).toContain("socket reset");
  });

  test("the caller's abort rejects with the caller's reason and is not retried", async () => {
    const fake = fakeFetch("body-hang");
    const db = new CogniGraph({ baseUrl: BASE, fetch: fake.fetch, retry: fast });
    const controller = new AbortController();
    const pending = db.query("RETURN 1", {}, { signal: controller.signal });
    await Bun.sleep(5);
    controller.abort(new Error("user navigated away"));
    const error = await pending.catch((e: unknown) => e);
    expect(error).not.toBeInstanceOf(CogniGraphError);
    expect((error as Error).message).toBe("user navigated away");
    expect(fake.calls).toHaveLength(1);
  });

  test("a read is retried after a reset or a stall under the policy", async () => {
    const reset = fakeFetch("body-reset", ok);
    const db = new CogniGraph({ baseUrl: BASE, fetch: reset.fetch, retry: fast });
    expect(await db.query("RETURN 1")).toEqual([1]);
    expect(reset.calls).toHaveLength(2);

    const stall = fakeFetch("body-hang", ok);
    const slow = new CogniGraph({
      baseUrl: BASE,
      fetch: stall.fetch,
      retry: fast,
      timeoutMs: 20,
    });
    expect(await slow.query("RETURN 1")).toEqual([1]);
    expect(stall.calls).toHaveLength(2);
  });

  test("a write is not retried after a reset", async () => {
    const fake = fakeFetch("body-reset", { status: 201, json: { _key: "k" } });
    const db = new CogniGraph({ baseUrl: BASE, fetch: fake.fetch, retry: fast });
    (await rejects(db.documents.create("notes", { title: "x" }))).toBeInstanceOf(NetworkError);
    expect(fake.calls).toHaveLength(1);
  });
});
