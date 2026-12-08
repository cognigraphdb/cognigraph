import { expect, test } from "bun:test";
import { copyFailure, copyText } from "./clipboard.ts";

test("a clipboard that accepts the text reports a copy", async () => {
  const written: string[] = [];
  const outcome = await copyText("k-1", {
    writeText: async (text) => {
      written.push(text);
    },
  });
  expect(outcome).toBe("copied");
  expect(written).toEqual(["k-1"]);
});

test("no clipboard interface, as on a plain HTTP origin, is not a copy", async () => {
  expect(await copyText("k-1", undefined)).toBe("unavailable");
});

test("a clipboard object without writeText is not a copy", async () => {
  expect(await copyText("k-1", {} as never)).toBe("unavailable");
});

test("a rejected write, as on a denied permission, is a failed copy", async () => {
  const denied = await copyText("k-1", {
    writeText: () => Promise.reject(new DOMException("denied", "NotAllowedError")),
  });
  expect(denied).toBe("failed");
});

test("a write that throws before returning a promise is a failed copy", async () => {
  const thrown = await copyText("k-1", {
    writeText: () => {
      throw new TypeError("not allowed");
    },
  });
  expect(thrown).toBe("failed");
});

test("each failure tells the user the value is selected for a manual copy", () => {
  for (const outcome of ["unavailable", "failed"] as const) {
    const text = copyFailure(outcome, "token");
    expect(text).toContain("token is selected");
    expect(text).toContain("Ctrl+C");
    expect(text).not.toContain("Copied");
  }
  expect(copyFailure("unavailable", "key")).toContain("HTTPS");
  expect(copyFailure("failed", "key")).toContain("refused");
});
