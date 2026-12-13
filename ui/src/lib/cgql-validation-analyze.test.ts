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
});
