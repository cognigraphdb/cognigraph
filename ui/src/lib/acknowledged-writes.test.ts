import { describe, expect, test } from "bun:test";
import type { GraphDocument } from "../types.ts";
import { OverlappingWrites, withWrites } from "./acknowledged-writes.ts";
import { normalizeDocument } from "./api-documents.ts";

// A result read while exact reads were in flight may be newer or older than
// each of them. Every read recorded before the result is shown is compared
// with it, including reads that land while a comparison is being confirmed.

const doc = (key: string, title: string) => normalizeDocument({ _key: key, title }, "qa");

function held() {
  let open: () => void = () => {};
  const done = new Promise<void>((resolve) => {
    open = resolve;
  });
  return { done, open };
}

/** A confirmation that records what a fresh read found, when released. */
function confirmations(writes: OverlappingWrites, stored: Map<string, GraphDocument | null>) {
  const calls: string[] = [];
  const gates = new Map<string, ReturnType<typeof held>>();
  const confirm = async (key: string) => {
    calls.push(key);
    const gate = held();
    gates.set(key, gate);
    await gate.done;
    writes.record(key, stored.get(key) ?? null, confirm);
  };
  return { calls, gates, confirm };
}

const titles = (rows: GraphDocument[], writes: OverlappingWrites) =>
  withWrites(rows, writes.rows).map((row) => `${row._key}:${row.title}`);

describe("OverlappingWrites.reconcile", () => {
  test("an older read landing during a confirmation is compared before the result is shown", async () => {
    const writes = new OverlappingWrites();
    const rows = [doc("alpha", "alpha 2"), doc("beta", "beta 2")];
    const stored = new Map([
      ["alpha", doc("alpha", "alpha 2")],
      ["beta", doc("beta", "beta 2")],
    ]);
    const { calls, gates, confirm } = confirmations(writes, stored);
    writes.record("alpha", doc("alpha", "alpha 1"), confirm);
    let settled = false;
    const reconciled = writes.reconcile(rows).then(() => {
      settled = true;
    });
    await Bun.sleep(0);
    expect(calls).toEqual(["alpha"]);
    writes.record("beta", doc("beta", "beta 1"), confirm);
    gates.get("alpha")?.open();
    await Bun.sleep(0);
    expect(calls).toEqual(["alpha", "beta"]);
    expect(settled).toBe(false);
    gates.get("beta")?.open();
    await reconciled;
    expect(titles(rows, writes)).toEqual(["alpha:alpha 2", "beta:beta 2"]);
  });

  test("a deletion read landing during a confirmation is confirmed too", async () => {
    const writes = new OverlappingWrites();
    const rows = [doc("alpha", "alpha 2"), doc("beta", "beta 2")];
    const stored = new Map([
      ["alpha", doc("alpha", "alpha 2")],
      ["beta", doc("beta", "beta 2")],
    ]);
    const { calls, gates, confirm } = confirmations(writes, stored);
    writes.record("alpha", doc("alpha", "alpha 1"), confirm);
    const reconciled = writes.reconcile(rows);
    await Bun.sleep(0);
    writes.record("beta", null, confirm);
    gates.get("alpha")?.open();
    await Bun.sleep(0);
    gates.get("beta")?.open();
    await reconciled;
    expect(calls).toEqual(["alpha", "beta"]);
    expect(titles(rows, writes)).toEqual(["alpha:alpha 2", "beta:beta 2"]);
  });

  test("reads landing during the second confirmation are compared as well", async () => {
    const writes = new OverlappingWrites();
    const rows = [doc("alpha", "alpha 2"), doc("beta", "beta 2"), doc("gamma", "gamma 2")];
    const stored = new Map(rows.map((row) => [row._key, row]));
    const { calls, gates, confirm } = confirmations(writes, stored);
    writes.record("alpha", doc("alpha", "alpha 1"), confirm);
    const reconciled = writes.reconcile(rows);
    await Bun.sleep(0);
    writes.record("beta", doc("beta", "beta 1"), confirm);
    gates.get("alpha")?.open();
    await Bun.sleep(0);
    writes.record("gamma", doc("gamma", "gamma 1"), confirm);
    gates.get("beta")?.open();
    await Bun.sleep(0);
    gates.get("gamma")?.open();
    await reconciled;
    expect(calls).toEqual(["alpha", "beta", "gamma"]);
    expect(titles(rows, writes)).toEqual(["alpha:alpha 2", "beta:beta 2", "gamma:gamma 2"]);
  });

  test("an agreeing read, a write receipt or an unrelated key during a confirmation reads nothing more", async () => {
    const writes = new OverlappingWrites();
    const rows = [doc("alpha", "alpha 2"), doc("beta", "beta 2"), doc("gamma", "gamma 2")];
    const stored = new Map(rows.map((row) => [row._key, row]));
    const { calls, gates, confirm } = confirmations(writes, stored);
    writes.record("alpha", doc("alpha", "alpha 1"), confirm);
    const reconciled = writes.reconcile(rows);
    await Bun.sleep(0);
    writes.record("beta", doc("beta", "beta 2"), confirm);
    // A save receipt is what the store holds; it needs no comparison.
    writes.record("gamma", doc("gamma", "gamma saved"));
    // A key the result does not hold changes no row.
    writes.record("delta", doc("delta", "delta 1"), confirm);
    gates.get("alpha")?.open();
    await reconciled;
    expect(calls).toEqual(["alpha"]);
    expect(titles(rows, writes)).toEqual(["alpha:alpha 2", "beta:beta 2", "gamma:gamma saved"]);
  });

  test("a key's own confirmation is not confirmed again", async () => {
    const writes = new OverlappingWrites();
    const rows = [doc("alpha", "alpha 2")];
    // The fresh read finds a third version: it is newer than both.
    const stored = new Map([["alpha", doc("alpha", "alpha 3")]]);
    const { calls, gates, confirm } = confirmations(writes, stored);
    writes.record("alpha", doc("alpha", "alpha 1"), confirm);
    const reconciled = writes.reconcile(rows);
    await Bun.sleep(0);
    gates.get("alpha")?.open();
    await reconciled;
    expect(calls).toEqual(["alpha"]);
    expect(titles(rows, writes)).toEqual(["alpha:alpha 3"]);
  });

  test("a read that lands after its key was confirmed in an earlier round is compared again", async () => {
    const writes = new OverlappingWrites();
    const rows = [doc("alpha", "alpha 2"), doc("beta", "beta 2")];
    const stored = new Map(rows.map((row) => [row._key, row]));
    const { calls, gates, confirm } = confirmations(writes, stored);
    writes.record("alpha", doc("alpha", "alpha 1"), confirm);
    const reconciled = writes.reconcile(rows);
    await Bun.sleep(0);
    writes.record("beta", doc("beta", "beta 1"), confirm);
    gates.get("alpha")?.open();
    await Bun.sleep(0);
    expect(calls).toEqual(["alpha", "beta"]);
    writes.record("alpha", doc("alpha", "alpha 1"), confirm);
    gates.get("beta")?.open();
    await Bun.sleep(0);
    expect(calls).toEqual(["alpha", "beta", "alpha"]);
    gates.get("alpha")?.open();
    await reconciled;
    expect(titles(rows, writes)).toEqual(["alpha:alpha 2", "beta:beta 2"]);
  });

  test("with nothing to compare, it settles at once", async () => {
    const writes = new OverlappingWrites();
    const rows = [doc("alpha", "alpha 2")];
    const confirm = async () => {
      throw new Error("no read expected");
    };
    writes.record("alpha", doc("alpha", "alpha 2"), confirm);
    await writes.reconcile(rows);
    expect(titles(rows, writes)).toEqual(["alpha:alpha 2"]);
  });
});
