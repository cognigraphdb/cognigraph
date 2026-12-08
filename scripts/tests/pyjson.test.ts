// Python-compatible JSON: exact integers, float identity, Python's text form and truthiness.
// Expected strings were produced by CPython's json and repr.
import { describe, expect, test } from "bun:test";
import {
  byCodePoint,
  dumps,
  floatRepr,
  PyFloat,
  parseTyped,
  plain,
  splitlines,
  truthy,
} from "../lib/pyjson";

describe("float repr", () => {
  test("matches CPython repr", () => {
    const cases: [number, string][] = [
      [0.0, "0.0"],
      [-0.0, "-0.0"],
      [0.1, "0.1"],
      [4.5, "4.5"],
      [38.7223, "38.7223"],
      [-9.1393, "-9.1393"],
      [1e300, "1e+300"],
      [1e16, "1e+16"],
      [1e15, "1000000000000000.0"],
      [Number("123456789012345678"), "1.2345678901234568e+17"],
      [1e-5, "1e-05"],
      [1.5e-7, "1.5e-07"],
      [0.0001, "0.0001"],
      [100.0, "100.0"],
      [2.5e-4, "0.00025"],
      [1e21, "1e+21"],
      [1e22, "1e+22"],
      [-1.25e-10, "-1.25e-10"],
      [Number("9007199254740993"), "9007199254740992.0"],
      [5e-324, "5e-324"],
      [1.7976931348623157e308, "1.7976931348623157e+308"],
    ];
    for (const [value, text] of cases) expect(floatRepr(value)).toBe(text);
  });

  test("non-finite values use JSON's extension names", () => {
    expect(floatRepr(Number.NaN)).toBe("NaN");
    expect(floatRepr(Number.POSITIVE_INFINITY)).toBe("Infinity");
    expect(floatRepr(Number.NEGATIVE_INFINITY)).toBe("-Infinity");
  });
});

describe("typed parsing", () => {
  test("integers stay integers, exact past 2^53; float syntax stays float", () => {
    const value = parseTyped(
      '{"i":1,"f":1.0,"e":1e300,"E":2E3,"big":9007199254740993,"n":-42,"z":-0}',
    );
    expect(value.i).toBe(1);
    expect(value.f).toBeInstanceOf(PyFloat);
    expect(value.f.value).toBe(1);
    expect(value.e).toBeInstanceOf(PyFloat);
    expect(value.E).toBeInstanceOf(PyFloat);
    expect(value.big).toBe(9007199254740993n);
    expect(value.n).toBe(-42);
    expect(value.z).toBe(0);
  });

  test("plain drops float identity and keeps exact integers", () => {
    expect(plain(parseTyped('[1.5,{"a":2.0},9007199254740993,null,"s",true]'))).toEqual([
      1.5,
      { a: 2 },
      9007199254740993n,
      null,
      "s",
      true,
    ]);
  });

  test("Python's NaN and Infinity literals are refused, as in JSON", () => {
    for (const text of ["NaN", "[Infinity]", "-Infinity"]) expect(() => parseTyped(text)).toThrow();
  });
});

describe("dumps", () => {
  test("default separators and raw non-ASCII", () => {
    expect(dumps({ a: [1, { b: 'x\n"\\\u0001é🚀' }], e: [], o: {} })).toBe(
      '{"a": [1, {"b": "x\\n\\"\\\\\\u0001é🚀"}], "e": [], "o": {}}',
    );
  });

  test("indentation as json.dumps(indent=2)", () => {
    expect(
      dumps({ a: [1, { b: new PyFloat(2) }], e: [], o: {}, n: null, t: true }, { indent: 2 }),
    ).toBe(
      '{\n  "a": [\n    1,\n    {\n      "b": 2.0\n    }\n  ],\n  "e": [],\n  "o": {},\n  "n": null,\n  "t": true\n}',
    );
  });

  test("compact, sorted keys, float identity and exact integers", () => {
    expect(
      dumps([{ b: 1, a: null }, new PyFloat(1), 9007199254740993n], {
        sortKeys: true,
        compact: true,
      }),
    ).toBe('[{"a":null,"b":1},1.0,9007199254740993]');
  });

  test("a plain number prints as an integer when it is a safe integer, else as a float", () => {
    expect(dumps([4, 4.5, 1e300, -0])).toBe("[4, 4.5, 1e+300, 0]");
  });

  test("line separators and DEL stay raw, other controls are escaped", () => {
    expect(dumps("a\u2028b\x7f\x1f")).toBe('"a\u2028b\x7f\\u001f"');
  });

  test("sorted keys follow code points, not UTF-16 units", () => {
    expect(dumps({ "\u{1F600}": 1, "～": 2 }, { sortKeys: true, compact: true })).toBe(
      '{"～":2,"\u{1F600}":1}',
    );
    expect(["\u{1F600}", "～", "a"].sort(byCodePoint)).toEqual(["a", "～", "\u{1F600}"]);
  });

  test("ensureAscii escapes everything outside space..~, as json.dumps does by default", () => {
    expect(dumps("é🚀\x7f\x01", { ensureAscii: true })).toBe(
      '"\\u00e9\\ud83d\\ude80\\u007f\\u0001"',
    );
    expect(dumps({ ü: "plain" }, { ensureAscii: true })).toBe('{"\\u00fc": "plain"}');
  });

  test("a Map keeps insertion order, numeric-looking keys included, as a Python dict does", () => {
    const counts = new Map<string, number>([
      ["b", 1],
      ["2", 2],
      ["a", 3],
    ]);
    expect(dumps({ m: counts, e: new Map() }, { indent: 2 })).toBe(
      '{\n  "m": {\n    "b": 1,\n    "2": 2,\n    "a": 3\n  },\n  "e": {}\n}',
    );
    expect(dumps(counts, { sortKeys: true, compact: true })).toBe('{"2":2,"a":3,"b":1}');
  });

  test("undefined is not JSON", () => {
    expect(() => dumps({ a: undefined })).toThrow();
  });
});

describe("splitlines", () => {
  test("every separator str.splitlines knows, no trailing empty line", () => {
    expect(splitlines("x\x0by\x0cz\x1cw\x85v\u2028u\r\nt\rs")).toEqual([
      "x",
      "y",
      "z",
      "w",
      "v",
      "u",
      "t",
      "s",
    ]);
    expect(splitlines("a\n\nb\n")).toEqual(["a", "", "b"]);
    expect(splitlines("")).toEqual([]);
    expect(splitlines("a\x1d\x1e\u2029b")).toEqual(["a", "", "", "b"]);
  });

  test("keepends keeps each line's own break, as str.splitlines(True)", () => {
    expect(splitlines("a\x85b\r\nc\u2029", true)).toEqual(["a\x85", "b\r\n", "c\u2029"]);
    expect(splitlines("x\n", true)).toEqual(["x\n"]);
    expect(splitlines("x\n\ny", true)).toEqual(["x\n", "\n", "y"]);
    expect(splitlines("\r\r\n", true)).toEqual(["\r", "\r\n"]);
    expect(splitlines("", true)).toEqual([]);
  });
});

describe("truthiness", () => {
  test("as Python's bool() over JSON values", () => {
    for (const value of [null, undefined, false, 0, 0n, "", [], {}, new PyFloat(0)]) {
      expect(truthy(value)).toBe(false);
    }
    for (const value of [true, 1, -1, 1n, "false", "0", [0], { a: null }, new PyFloat(0.5)]) {
      expect(truthy(value)).toBe(true);
    }
  });
});
