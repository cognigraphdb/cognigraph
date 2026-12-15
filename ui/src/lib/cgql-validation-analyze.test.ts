import { describe, expect, test } from "bun:test";
import { prepareCgqlValidation } from "./cgql-validation.ts";

// Automatic validation sends a plan request that must never execute: an
// ANALYZE after EXPLAIN is blanked wherever the grammar would still read it
// as the ANALYZE keyword, and an ANALYZE that leads the query is refused
// locally rather than made executable by the added EXPLAIN.

function sent(query: string) {
  const prepared = prepareCgqlValidation(query);
  if (!("query" in prepared)) throw new Error(`refused: ${prepared.diagnostic.message}`);
  return prepared;
}

describe("CGQL validation never executes a plan", () => {
  test("a comment between EXPLAIN and ANALYZE", () => {
    expect(sent("EXPLAIN // note\nANALYZE FOR d IN docs RETURN d")).toEqual({
      query: "EXPLAIN // note\n        FOR d IN docs RETURN d",
      lineOffset: 0,
    });
  });

  test("mixed case over several lines and comments", () => {
    expect(sent("// lead\nexplain\n\n  // a\n  // b\n\tAnAlYzE\nRETURN 1")).toEqual({
      query: "// lead\nexplain\n\n  // a\n  // b\n\t       \nRETURN 1",
      lineOffset: 0,
    });
  });

  test("carriage returns end comments and lines", () => {
    expect(sent("EXPLAIN // c\rANALYZE RETURN 1").query).toBe("EXPLAIN // c\r        RETURN 1");
    expect(sent("EXPLAIN\r\n// a\r\nanalyze RETURN 1").query).toBe(
      "EXPLAIN\r\n// a\r\n        RETURN 1",
    );
  });

  test("ANALYZE directly after a comment that a carriage return ends", () => {
    const prepared = prepareCgqlValidation("// c\rANALYZE FOR d IN docs RETURN d");
    expect(prepared).toEqual({
      diagnostic: expect.objectContaining({
        from: 5,
        to: 12,
        severity: "error",
        message: "ANALYZE must follow EXPLAIN",
      }),
    });
  });

  test("a leading ANALYZE is refused without a request", () => {
    expect(prepareCgqlValidation("  analyze FOR d IN docs RETURN d")).toEqual({
      diagnostic: expect.objectContaining({
        from: 2,
        to: 9,
        message: "ANALYZE must follow EXPLAIN",
      }),
    });
  });

  test("words that only start like the keywords are left alone", () => {
    expect(sent("EXPLAIN analyzed RETURN 1").query).toBe("EXPLAIN analyzed RETURN 1");
    expect(sent("EXPLAIN ANALYZE_x RETURN 1").query).toBe("EXPLAIN ANALYZE_x RETURN 1");
    expect(sent("EXPLAINx RETURN 1")).toEqual({
      query: "EXPLAIN\nEXPLAINx RETURN 1",
      lineOffset: 1,
    });
    expect(sent("analyzer RETURN 1")).toEqual({
      query: "EXPLAIN\nanalyzer RETURN 1",
      lineOffset: 1,
    });
  });

  test("a comment that hides ANALYZE leaves the plan request alone", () => {
    expect(sent("EXPLAIN // ANALYZE\nRETURN 1").query).toBe("EXPLAIN // ANALYZE\nRETURN 1");
    expect(sent("// ANALYZE\nRETURN 1")).toEqual({
      query: "EXPLAIN\n// ANALYZE\nRETURN 1",
      lineOffset: 1,
    });
  });

  // Blanking the first ANALYZE of two would leave an executable
  // EXPLAIN ANALYZE that the typed query is not.
  test.each([
    ["a line comment", "EXPLAIN //note\nANALYZE ANALYZE FOR d IN docs RETURN d", 23],
    ["spaces only", "EXPLAIN ANALYZE ANALYZE RETURN 1", 16],
    ["mixed case over lines", "explain\tanalyze\r\n\t AnAlYzE RETURN 1", 19],
    ["a comment between the two", "EXPLAIN ANALYZE // again\rANALYZE RETURN 1", 25],
    ["comments everywhere", "// a\nEXPLAIN // b\nANALYZE // c\n// d\nANALYZE RETURN 1", 36],
    ["three of them", "EXPLAIN ANALYZE analyze ANALYZE RETURN 1", 16],
  ])("a repeated ANALYZE after %s is refused without a request", (_name, query, from) => {
    expect(query.slice(from, from + 7).toUpperCase()).toBe("ANALYZE");
    expect(prepareCgqlValidation(query)).toEqual({
      diagnostic: expect.objectContaining({
        from,
        to: from + 7,
        severity: "error",
        message: "ANALYZE may be given only once",
      }),
    });
  });

  test("a second word that only starts like ANALYZE is left to the server", () => {
    expect(sent("EXPLAIN ANALYZE ANALYZE_x RETURN 1").query).toBe(
      "EXPLAIN         ANALYZE_x RETURN 1",
    );
    expect(sent("EXPLAIN ANALYZE // ANALYZE\nRETURN 1").query).toBe(
      "EXPLAIN         // ANALYZE\nRETURN 1",
    );
  });

  test("no arrangement of the prefix words leaves EXPLAIN ANALYZE in a request", () => {
    const gaps = [" ", "\t", "\n", "\r\n", "\r", " // x\n", "//ANALYZE\r"];
    const words = ["EXPLAIN", "explain", "ANALYZE", "aNaLyZe"];
    const executes =
      /^(?:\s|\/\/[^\r\n]*(?=[\r\n]))*EXPLAIN(?:\s|\/\/[^\r\n]*(?=[\r\n]))*ANALYZE\b/i;
    expect(executes.test("// x\rexplain//\n\tAnalyze RETURN 1")).toBe(true);
    let prepared = 0;
    const extend = (query: string, depth: number) => {
      const result = prepareCgqlValidation(`${query}RETURN 1`);
      if ("query" in result) expect(executes.test(result.query), query).toBe(false);
      prepared += 1;
      if (depth === 0) return;
      for (const word of words) for (const gap of gaps) extend(`${query}${word}${gap}`, depth - 1);
    };
    extend("", 3);
    expect(prepared).toBe(1 + 28 + 28 ** 2 + 28 ** 3);
  });
});
