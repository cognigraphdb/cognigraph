import { describe, expect, test } from "bun:test";
import { Text } from "@codemirror/state";
import { ApiError } from "../api/client.ts";
import { failureDiagnostics, scriptFailure } from "./script-failure.ts";

const text = Text.of(["local t = nil", "", "return t.x"]);

describe("the failing line of a script", () => {
  test("the server's line is marked, an empty one too", () => {
    const at = (line: number) => failureDiagnostics(text, { message: "it failed", line });
    expect(at(3)).toEqual([{ from: 15, to: 25, severity: "error", message: "it failed" }]);
    expect(at(2)).toEqual([{ from: 14, to: 14, severity: "error", message: "it failed" }]);
  });

  test("nothing is marked without a line of this script", () => {
    expect(failureDiagnostics(text)).toEqual([]);
    for (const line of [undefined, 0, -1, 4]) {
      expect(failureDiagnostics(text, { message: "it failed", line })).toEqual([]);
    }
  });

  test("only a failure the server reported has a place", () => {
    const cause = new ApiError("it failed", 422, "lua_script_error", {
      line: 3,
      traceback: "script:3: in main chunk",
    });
    expect(scriptFailure({ status: "error", error: "it failed", elapsed: 1, cause })).toEqual({
      message: "it failed",
      line: 3,
      traceback: "script:3: in main chunk",
    });
    const offline = new TypeError("fetch failed");
    expect(
      scriptFailure({ status: "error", error: "x", elapsed: 1, cause: offline }),
    ).toBeUndefined();
    expect(scriptFailure({ status: "pending" })).toBeUndefined();
  });
});
