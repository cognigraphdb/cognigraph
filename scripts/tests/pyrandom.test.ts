// Python's random.Random(int) and sum() of floats, as the embedding recall
// benchmark's bootstrap intervals need them to reproduce published reports
// and the runtime comparison needs them to send the same work.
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

  test("random() and choices() follow CPython for integer seeds", () => {
    const words = Array.from({ length: 400 }, (_, n) => `w${String(n).padStart(3, "0")}`);
    const expected: [number, string[], string[], [number, string, string[]]][] = [
      [
        0,
        ["0.8444218515250481", "0.7579544029403025", "0.420571580830845"],
        ["w103", "w204", "w161", "w313", "w121", "w190"],
        [2389, "0.8916606598206824", ["a", "a", "a", "a"]],
      ],
      [
        1,
        ["0.13436424411240122", "0.8474337369372327", "0.763774618976614"],
        ["w102", "w198", "w179", "w260", "w315", "w037"],
        [116, "0.8933170425576351", ["b", "b", "c", "c"]],
      ],
      [
        999,
        ["0.7813468849570298", "0.0800656147037001", "0.8724924964292878"],
        ["w229", "w196", "w052", "w319", "w127", "w317"],
        [3461, "0.819230460356274", ["b", "c", "a", "c"]],
      ],
      [
        2 ** 40 + 3,
        ["0.21978710637116716", "0.5494687768352203", "0.09461190973523603"],
        ["w392", "w361", "w309", "w093", "w222", "w296"],
        [1061, "0.671480846327139", ["a", "a", "b", "c"]],
      ],
    ];
    for (const [seed, floats, chosen, mixed] of expected) {
      const rng = new PyRandom(seed);
      const got = [
        Array.from({ length: 3 }, () => floatRepr(rng.random())),
        rng.choices(words, 6),
        [rng.randrange(4000), floatRepr(rng.random()), rng.choices(["a", "b", "c"], 4)],
      ];
      expect([seed, ...got]).toEqual([seed, floats, chosen, mixed]);
    }
  });

  test("choices from an empty population is refused, as Python's IndexError", () => {
    expect(new PyRandom(0).choices([], 0)).toEqual([]);
    expect(() => new PyRandom(0).choices([], 1)).toThrow();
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
