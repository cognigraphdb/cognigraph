// Reading the server executable from Cargo's JSON messages.
import { describe, expect, test } from "bun:test";
import { serverBuild, serverExecutable } from "../lib/cargo";

const artifact = (name: string, executable: string | null) =>
  JSON.stringify({ reason: "compiler-artifact", target: { name }, executable });

describe("lib/cargo", () => {
  test("the one server executable is found among other messages", () => {
    const messages = [
      JSON.stringify({ reason: "build-script-executed" }),
      artifact("cognigraph-core", null),
      artifact("cognigraph-cli", "/t/cognigraph"),
      artifact("cognigraph-server", "/t/cognigraph-server"),
      JSON.stringify({ reason: "build-finished", success: true }),
      "",
    ].join("\n");
    expect(serverExecutable(messages)).toBe("/t/cognigraph-server");
  });

  test("none or two server executables are refused", () => {
    expect(() => serverExecutable(artifact("cognigraph-cli", "/t/cognigraph"))).toThrow(
      "exactly one server executable",
    );
    const twice = [
      artifact("cognigraph-server", "/a/cognigraph-server"),
      artifact("cognigraph-server", "/b/cognigraph-server"),
    ].join("\n");
    expect(() => serverExecutable(twice)).toThrow("exactly one server executable");
  });

  test("the build arguments select the edition and profile", () => {
    expect(serverBuild("community", false)).not.toContain("--features");
    expect(serverBuild("community", false)).not.toContain("--release");
    expect(serverBuild("enterprise", true)).toEqual(
      expect.arrayContaining(["--release", "--features", "enterprise", "--locked"]),
    );
  });
});
