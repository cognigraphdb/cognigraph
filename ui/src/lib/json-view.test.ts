import { describe, expect, test } from "bun:test";
import { JSON_LINE_BUDGET, jsonView } from "./json-view.ts";

describe("jsonView", () => {
  test("keeps every line of a value within the budget", () => {
    expect(jsonView('{\n  "a": 1\n}', 3)).toEqual({
      lines: ["{", '  "a": 1', "}"],
      totalLines: 3,
      omittedLines: 0,
    });
  });

  test("cuts a value one line over the budget and counts what it left out", () => {
    expect(jsonView("a\nb\nc\nd", 3)).toEqual({
      lines: ["a", "b", "c"],
      totalLines: 4,
      omittedLines: 1,
    });
  });

  test("counts a trailing newline as an empty last line, as a split would", () => {
    expect(jsonView("a\n", 1)).toEqual({ lines: ["a"], totalLines: 2, omittedLines: 1 });
  });

  test("shows an empty string as one empty line", () => {
    expect(jsonView("", 5)).toEqual({ lines: [""], totalLines: 1, omittedLines: 0 });
  });

  test("a large value yields exactly the budget and the true line count", () => {
    const text = Array.from({ length: 250_000 }, (_, index) => `line ${index}`).join("\n");
    const view = jsonView(text);
    expect(view.lines).toHaveLength(JSON_LINE_BUDGET);
    expect(view.lines.at(-1)).toBe(`line ${JSON_LINE_BUDGET - 1}`);
    expect(view.totalLines).toBe(250_000);
    expect(view.omittedLines).toBe(250_000 - JSON_LINE_BUDGET);
  });

  test("a budget below one line still shows the first line", () => {
    expect(jsonView("a\nb", 0)).toEqual({ lines: ["a"], totalLines: 2, omittedLines: 1 });
  });
});
