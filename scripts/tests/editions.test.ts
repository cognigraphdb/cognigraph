// The Community/Enterprise crate boundary as cargo tree reports it.
import { describe, expect, test } from "bun:test";
import { checkTree, ENTERPRISE, treeNames } from "../check-editions";

const base = ["cognigraph-server", "cognigraph-core", "serde"];

describe("check-editions", () => {
  test("cargo tree lines are read as package names", () => {
    expect(treeNames("cognigraph-core v2.7.119 (/x)\nserde v1.0.0\n\n")).toEqual(
      new Set(["cognigraph-core", "serde"]),
    );
  });

  test("Community builds carry no Enterprise crate", () => {
    checkTree("cognigraph-server", false, new Set(base));
    for (const crate of ENTERPRISE) {
      expect(() => checkTree("cognigraph-server", false, new Set([...base, crate]))).toThrow(
        "Enterprise crates",
      );
    }
  });

  test("Enterprise server carries all three, the CLI all but construction", () => {
    checkTree("cognigraph-server", true, new Set([...base, ...ENTERPRISE]));
    expect(() =>
      checkTree("cognigraph-server", true, new Set([...base, ENTERPRISE[0] as string])),
    ).toThrow();
    const cli = ENTERPRISE.filter((crate) => crate !== "cognigraph-construct");
    checkTree("cognigraph-cli", true, new Set([...base, ...cli]));
    expect(() => checkTree("cognigraph-cli", true, new Set([...base, ...ENTERPRISE]))).toThrow();
  });

  test("an Arango dependency is refused in every build", () => {
    for (const enterprise of [false, true]) {
      expect(() =>
        checkTree("cognigraph-server", enterprise, new Set([...base, "arangors-lite"])),
      ).toThrow("Arango");
    }
  });
});
