import { expect } from "bun:test";

/**
 * The reason `promise` rejects with, as an `expect` subject whose `toThrow`
 * matches it the way `.rejects.toThrow` does; fails if the promise resolves.
 *
 * Use `(await rejects(promise)).toThrow(…)` rather than Bun's `.rejects`
 * matchers: on a promise that never settles they ignore the per-test timeout
 * and the run never ends, while awaiting the promise here lets the timeout
 * fail the test.
 */
export async function rejects(promise: Promise<unknown>) {
  try {
    await promise;
  } catch (reason) {
    const subject = expect(reason);
    return Object.assign(subject, {
      toThrow: (expected?: unknown) =>
        expect(() => {
          throw reason;
        }).toThrow(expected as string),
    });
  }
  throw new Error("expected the promise to reject, but it resolved");
}
