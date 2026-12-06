import { describe, expect, test } from "bun:test";
import { cloneExact, exactText, isExactNumber, parseExactJson } from "./exact-json.ts";

// Values a JavaScript number cannot hold (beyond 2^53), a float with a zero
// fraction, negative zero and an exponent, as raw JSON text.
const STORED =
  '{"big": 9007199254740993, "negative": -9007199254740993, "ratio": 1.0, ' +
  '"zero": -0, "exp": 1e3, "plain": 0.5, "count": 42, "nested": [1.50, {"deep": 9007199254740993}]}';

describe("exact JSON numbers", () => {
  test("a stored document keeps every number's text through parse and stringify", () => {
    const parsed = parseExactJson(STORED);
    expect(JSON.stringify(parsed)).toBe(STORED.replaceAll(": ", ":").replaceAll(", ", ","));
  });

  test("numbers JavaScript holds exactly stay plain numbers", () => {
    const parsed = parseExactJson(STORED) as Record<string, unknown>;
    expect(parsed.plain).toBe(0.5);
    expect(parsed.count).toBe(42);
    for (const name of ["big", "negative", "ratio", "zero", "exp"])
      expect(isExactNumber(parsed[name])).toBe(true);
  });

  test("exact text shows the stored number and passes everything else through String", () => {
    const parsed = parseExactJson(STORED) as Record<string, unknown>;
    expect(exactText(parsed.big)).toBe("9007199254740993");
    expect(exactText(parsed.ratio)).toBe("1.0");
    expect(exactText(parsed.count)).toBe("42");
    expect(exactText("text")).toBe("text");
    expect(exactText(null)).toBe("null");
  });

  test("a clone keeps exact numbers and does not share objects", () => {
    const parsed = parseExactJson(STORED) as { nested: [unknown, { deep: unknown }] };
    const copy = cloneExact(parsed);
    expect(JSON.stringify(copy)).toBe(JSON.stringify(parsed));
    expect(copy).not.toBe(parsed);
    expect(copy.nested).not.toBe(parsed.nested);
    expect(isExactNumber(copy.nested[1].deep)).toBe(true);
  });

  test("text that is not JSON still throws a SyntaxError", () => {
    expect(() => parseExactJson("{")).toThrow(SyntaxError);
  });
});
