import { describe, expect, test } from "bun:test";
import { parseBindVariables } from "./cgql-validation.ts";

// Bind values are sent with the number text the user typed: an integer past
// 2^53 is not rounded to a neighbor, and a float keeps its spelling. Where
// the runtime cannot keep a number's text, the bind editor refuses it.

const sent = (source: string) => {
  const parsed = parseBindVariables(source);
  if ("error" in parsed) throw new Error(parsed.error);
  return JSON.stringify({ bind_vars: parsed.value });
};

describe("bind variable numbers", () => {
  test("integers around 2^53 are sent as typed", () => {
    for (const id of [
      "9007199254740991",
      "9007199254740992",
      "9007199254740993",
      "9007199254740994",
      "-9007199254740993",
    ]) {
      expect(sent(`{"id": ${id}}`)).toBe(`{"bind_vars":{"id":${id}}}`);
    }
  });

  test("64-bit limits and nested values keep their text", () => {
    const source =
      '{"limits":{"u64":18446744073709551615,"i64":-9223372036854775808,"over":18446744073709551616},' +
      '"list":[9007199254740993,[1.0,1e3,0.5,42]],"text":"9007199254740993"}';
    expect(sent(source)).toBe(`{"bind_vars":${source}}`);
  });

  test("a runtime without exact numbers refuses a number it would change", () => {
    expect(parseBindVariables('{"id": 9007199254740993}', false)).toEqual({
      error: "Bind variable 9007199254740993 cannot be sent exactly in this browser",
    });
    expect(parseBindVariables('{"a": {"b": [1, 1.0]}}', false)).toEqual({
      error: "Bind variable 1.0 cannot be sent exactly in this browser",
    });
  });

  test("a runtime without exact numbers still sends numbers it holds exactly", () => {
    const parsed = parseBindVariables(
      '{"id": 9007199254740991, "ratio": 0.5, "text": "9007199254740993", "neg": -3}',
      false,
    );
    expect(parsed).toEqual({
      value: { id: 9007199254740991, ratio: 0.5, text: "9007199254740993", neg: -3 },
    });
  });

  test("errors for invalid input are unchanged", () => {
    expect(parseBindVariables("[1]")).toEqual({ error: "Bind variables must be a JSON object" });
    expect(parseBindVariables("{")).toEqual({ error: "Bind variables must be valid JSON" });
    expect(parseBindVariables("{", false)).toEqual({ error: "Bind variables must be valid JSON" });
  });
});
