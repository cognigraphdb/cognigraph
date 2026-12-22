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

  test("a confirmation that reads nothing leaves its key unconfirmed", async () => {
    // The result missed alpha after a read had seen it. A fresh read that
    // fails records nothing: neither version is known to be the newer one.
    const writes = new OverlappingWrites();
    let reads = 0;
    const failing = async () => {
      reads += 1;
    };
    writes.record("alpha", doc("alpha", "alpha 1"), failing);
    writes.record("beta", doc("beta", "beta 1"), failing);
    expect(writes.unconfirmed("alpha")).toBe(false);
    await writes.reconcile([doc("beta", "beta 1")], ["alpha"]);
    expect(reads).toBe(1);
    expect(writes.unconfirmed("alpha")).toBe(true);
    // A key that needed no comparison is not in doubt.
    expect(writes.unconfirmed("beta")).toBe(false);
    // A later read or write of the key settles it.
    writes.record("alpha", doc("alpha", "alpha 2"));
    expect(writes.unconfirmed("alpha")).toBe(false);
  });

  test("a confirmation that lands settles its key", async () => {
    const writes = new OverlappingWrites();
    const stored = new Map([["alpha", doc("alpha", "alpha 2")]]);
    const { gates, confirm } = confirmations(writes, stored);
    writes.record("alpha", doc("alpha", "alpha 1"), confirm);
    const reconciled = writes.reconcile([], ["alpha"]);
    await Bun.sleep(0);
    expect(writes.unconfirmed("alpha")).toBe(true);
    gates.get("alpha")?.open();
    await reconciled;
    expect(writes.unconfirmed("alpha")).toBe(false);
    expect(writes.rows.get("alpha")?.title).toBe("alpha 2");
    writes.clear();
    expect(writes.unconfirmed("alpha")).toBe(false);
  });

  test("a disputed key whose confirmation fails stays unconfirmed", async () => {
    const writes = new OverlappingWrites();
    await writes.reconcile([doc("alpha", "alpha 1")], [], "alpha", async () => {});
    expect(writes.unconfirmed("alpha")).toBe(true);
  });

  test("a disputed key is confirmed once, whatever the result says of it", async () => {
    // A conflict said the document is stored in a version not read yet.
    for (const [rows, missing] of [
      [[], ["alpha"]],
      [[doc("alpha", "alpha 1")], []],
      [[], []],
    ] as const) {
      const writes = new OverlappingWrites();
      const stored = new Map([["alpha", doc("alpha", "alpha 2")]]);
      const { calls, gates, confirm } = confirmations(writes, stored);
      writes.dispute("alpha", confirm);
      expect(writes.needsConfirmation("alpha")).toBe(true);
      const reconciled = writes.reconcile([...rows], [...missing], "alpha", confirm);
      await Bun.sleep(0);
      gates.get("alpha")?.open();
      await reconciled;
      expect(calls).toEqual(["alpha"]);
      expect(writes.rows.get("alpha")?.title).toBe("alpha 2");
      expect(writes.unconfirmed("alpha")).toBe(false);
    }
  });

  test("a dispute landing during a confirmation is confirmed in the next round", async () => {
    const writes = new OverlappingWrites();
    const stored = new Map([
      ["alpha", doc("alpha", "alpha 2")],
      ["beta", doc("beta", "beta 2")],
    ]);
    const { calls, gates, confirm } = confirmations(writes, stored);
    writes.record("alpha", doc("alpha", "alpha 1"), confirm);
    const reconciled = writes.reconcile([doc("alpha", "alpha 2"), doc("beta", "beta 1")]);
    await Bun.sleep(0);
    writes.dispute("beta", confirm);
    gates.get("alpha")?.open();
    await Bun.sleep(0);
    expect(calls).toEqual(["alpha", "beta"]);
    gates.get("beta")?.open();
    await reconciled;
    expect(writes.rows.get("beta")?.title).toBe("beta 2");
  });

  test("a dispute whose confirmation fails leaves the key unconfirmed", async () => {
    const writes = new OverlappingWrites();
    writes.dispute("alpha", async () => {});
    await writes.reconcile([], ["alpha"]);
    expect(writes.unconfirmed("alpha")).toBe(true);
    expect(writes.rows.has("alpha")).toBe(false);
  });
});

describe("the keys a slow confirmation holds back", () => {
  test("a key stays unsettled while its confirmation is out, even when another read of it lands", async () => {
    const writes = new OverlappingWrites();
    const gate = held();
    const confirm = async () => {
      await gate.done;
    };
    writes.record("k", doc("k", "first read"), confirm);
    const early: ReadonlySet<string>[] = [];
    const settled = writes.reconcile(
      [doc("k", "result")],
      undefined,
      undefined,
      undefined,
      (keys) => early.push(keys),
    );
    // A read that started earlier lands now, carrying a confirmation too.
    writes.record("k", doc("k", "older read"), confirm);
    expect(writes.unsettled().has("k")).toBe(true);
    await Bun.sleep(1100);
    expect(early.map((keys) => [...keys])).toEqual([["k"]]);
    gate.open();
    await settled;
  });

  test("a confirmation answered within the wait shows nothing early", async () => {
    const writes = new OverlappingWrites();
    writes.record("k", doc("k", "read"), async () => {});
    const early: ReadonlySet<string>[] = [];
    await writes.reconcile([doc("k", "result")], undefined, undefined, undefined, (keys) =>
      early.push(keys),
    );
    await Bun.sleep(1100);
    expect(early).toEqual([]);
    expect(writes.unsettled().size).toBe(1);
  });
});
