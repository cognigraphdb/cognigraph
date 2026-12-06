import { describe, expect, test } from "bun:test";
import { ApiError } from "../api/client.ts";
import { ownPasswordRequest, passwordFailure, resetPasswordRequest } from "./passwords.ts";

describe("changing the signed-in user's password", () => {
  test("sends the current and the new password as entered", () => {
    expect(
      ownPasswordRequest({ current: " old one ", next: " new one ", confirm: " new one " }),
    ).toEqual({ current_password: " old one ", new_password: " new one " });
  });

  test("refuses before sending: no current password, a blank new one, a mismatch, no change", () => {
    const cases: [Parameters<typeof ownPasswordRequest>[0], string][] = [
      [{ current: "", next: "n", confirm: "n" }, "Enter your current password."],
      [{ current: "c", next: "   ", confirm: "   " }, "Enter a new password."],
      [{ current: "c", next: "n1", confirm: "n2" }, "The new passwords do not match."],
      [{ current: "same", next: "same", confirm: "same" }, "The new password is the current one."],
    ];
    for (const [values, message] of cases) {
      expect(() => ownPasswordRequest(values)).toThrow(message);
    }
  });
});

describe("an Admin resetting a user's password", () => {
  test("sends only the new password; the server takes the user from the path", () => {
    expect(resetPasswordRequest({ next: "fresh pass", confirm: "fresh pass" })).toEqual({
      password: "fresh pass",
    });
  });

  test("refuses a blank or mismatched password before sending", () => {
    expect(() => resetPasswordRequest({ next: "", confirm: "" })).toThrow("Enter a new password.");
    expect(() => resetPasswordRequest({ next: "a", confirm: "b" })).toThrow(
      "The new passwords do not match.",
    );
  });
});

describe("what a refused change shows", () => {
  test("the server's own words for a password owned by a variable", () => {
    const owned = new ApiError(
      "Forbidden: this password is set by COGNIGRAPH_ADMIN_PASSWORD; change it there",
      403,
    );
    expect(passwordFailure(owned)).toBe(
      "Forbidden: this password is set by COGNIGRAPH_ADMIN_PASSWORD; change it there",
    );
  });

  test("a wrong current password is named, with the server's words", () => {
    const wrong = new ApiError("Authentication error: the current password is not correct", 401);
    expect(passwordFailure(wrong)).toBe(
      "Authentication error: the current password is not correct",
    );
  });

  test("anything else falls back to a plain message", () => {
    expect(passwordFailure(new ApiError("", 500))).toBe("The password was not changed.");
    expect(passwordFailure("boom")).toBe("The password was not changed.");
    expect(passwordFailure(new Error("No answer from the server within 300 s"))).toBe(
      "No answer from the server within 300 s",
    );
  });
});
