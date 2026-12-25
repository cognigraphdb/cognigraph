import { expect, test } from "bun:test";
import { parseJsonInput } from "./exact-json.ts";

const parse = (source: string, exact?: boolean) =>
  parseJsonInput(source, "Parameters", "Parameter", exact);

test("any JSON value is accepted and sent with its number text", () => {
  for (const source of ["{}", "null", "[1,2]", '"text"', '{"id":9007199254740993,"r":1.0}']) {
    const parsed = parse(source);
    if ("error" in parsed) throw new Error(parsed.error);
    expect(JSON.stringify(parsed.value)).toBe(source);
  }
});

test("what cannot be sent is named", () => {
  expect(parse("{")).toEqual({ error: "Parameters must be valid JSON" });
  expect(parse('{"r": 1.0}', false)).toEqual({
    error: "Parameter 1.0 cannot be sent exactly in this browser",
  });
});
