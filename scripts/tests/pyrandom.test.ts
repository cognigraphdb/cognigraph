// Python's random.Random(int) and sum() of floats, as the embedding recall
// benchmark's bootstrap intervals need them to reproduce published reports.
// Expected values were produced by CPython 3.13.
import { describe, expect, test } from "bun:test";
import { floatRepr, pySum } from "../lib/pyjson";
import { PyRandom } from "../lib/pyrandom";

describe("PyRandom", () => {
  test("randrange and getrandbits follow CPython's Mersenne Twister for integer seeds", () => {
    const expected: [number, number[], number, number, number, number][] = [
      [0, [6, 6, 0, 4, 7, 6, 4, 7], 45, 0, 598176026, 1210484339],
      [7, [5, 2, 6, 0, 1, 1, 5, 0], 64, 0, 161042648, 369140570],
      [11, [7, 7, 7, 3, 2, 7, 2, 1], 57, 0, 609005468, 389426981],
      // A seed past 32 bits is split into 32-bit key words, low word first.
      [2 ** 40 + 3, [3, 0, 1, 4, 6, 3, 7, 5], 33, 0, 1101048582, 3406319066],
    ];
    for (const [seed, eights, hundred, one, wide, bits] of expected) {
      const rng = new PyRandom(seed);
      const got = [
        Array.from({ length: 8 }, () => rng.randrange(8)),
        rng.randrange(100),
        rng.randrange(1),
        rng.randrange(2 ** 31 + 5),
        rng.getrandbits(32),
      ];
      expect([seed, ...got]).toEqual([seed, eights, hundred, one, wide, bits]);
    }
  });

  test("rejection sampling redraws values at or past the bound", () => {
    // 237 needs 8 bits: draws of 237..255 are rejected and redrawn.
    const rng = new PyRandom(13);
    expect(Array.from({ length: 5 }, () => rng.randrange(237))).toEqual([66, 74, 175, 232, 175]);
  });

  test("bounds and seeds outside the supported range are refused", () => {
    expect(() => new PyRandom(0).randrange(0)).toThrow();
    expect(() => new PyRandom(-1)).toThrow();
    expect(() => new PyRandom(1.5)).toThrow();
    expect(() => new PyRandom(0).getrandbits(33)).toThrow();
  });
});

describe("pySum", () => {
  test("compensated as CPython 3.12+ sums floats", () => {
    const cases: [number[], string][] = [
      [Array(10).fill(0.1), "1.0"],
      [[1e100, 1.0, -1e100], "1.0"],
      // Neumaier keeps the 1.0 that Kahan loses when a larger value follows it.
      [[1.0, 1e100, 1.0, -1e100], "2.0"],
      [[0.1, 0.2, 0.3], "0.6"],
      [[1.0, 2], "3.0"],
      [[3, 0.5, 0.25], "3.75"],
      [[-0.0], "0.0"],
      [[-0.0, -0.0], "0.0"],
    ];
    for (const [values, repr] of cases)
      expect([values, floatRepr(pySum(values))]).toEqual([values, repr]);
    expect(pySum([])).toBe(0);
  });

  test("an infinite sum is not turned into NaN by the compensation", () => {
    expect(pySum([1e308, 1e308, -1.0])).toBe(Number.POSITIVE_INFINITY);
  });
});
