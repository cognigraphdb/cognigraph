import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { checkPins, type Pin, parsePins } from "../check-base-images";

const root = resolve(import.meta.dir, "../..");
const dockerfile = readFileSync(resolve(root, "Dockerfile"), "utf8");
const DIGEST = `sha256:${"a".repeat(64)}`;
const OTHER = `sha256:${"b".repeat(64)}`;

describe("Dockerfile base images", () => {
  test("every FROM names its tag and a pinned digest", () => {
    const lines = dockerfile.split("\n").filter((line) => /^FROM\s/i.test(line));
    // A stage may also continue an earlier one.
    const stages = lines.map((line) => line.split(/\s+/).at(-1));
    const from = lines.filter((line) => !stages.includes(line.split(/\s+/)[1]));
    expect(from.length).toBeGreaterThan(2);
    const pins = parsePins(dockerfile);
    expect(pins).toHaveLength(from.length);
    for (const pin of pins) {
      expect(pin.tag.length).toBeGreaterThan(0);
      expect(pin.digest).toMatch(/^sha256:[0-9a-f]{64}$/);
    }
  });

  test("the builder compiles both editions before the edition is chosen", () => {
    const lines = dockerfile.split("\n");
    const builderStart = lines.findIndex((line) => /^FROM .* AS builder$/.test(line));
    const builderEnd = lines.findIndex((line, i) => i > builderStart && /^FROM\s/.test(line));
    const builder = lines.slice(builderStart, builderEnd);
    const edition = builder.findIndex((line) => line.startsWith("ARG COGNIGRAPH_EDITION"));
    const builds = builder
      .map((line, i) => [line, i] as const)
      .filter(([line]) => line.includes("cargo build"));
    expect(edition).toBeGreaterThan(0);
    expect(builds.map(([line]) => line.includes("--features enterprise")).sort()).toEqual([
      false,
      true,
    ]);
    for (const [, i] of builds) expect(i).toBeLessThan(edition);
  });
});

describe("parsePins", () => {
  test("reads image, tag, digest and stage name; an unpinned or untagged FROM is refused", () => {
    expect(
      parsePins(
        `FROM rust:1-alpine@${DIGEST} AS builder\nRUN x\nfrom gcr.io/distroless/static-debian13:nonroot@${OTHER}\n`,
      ),
    ).toEqual([
      { image: "rust", tag: "1-alpine", digest: DIGEST, line: 1 },
      { image: "gcr.io/distroless/static-debian13", tag: "nonroot", digest: OTHER, line: 3 },
    ]);
    expect(() => parsePins("FROM rust:1-alpine AS builder\n")).toThrow(/line 1.*digest/);
    expect(() => parsePins(`FROM rust@${DIGEST}\n`)).toThrow(/line 1.*tag/);
    expect(() => parsePins(`FROM localhost:5000/img@${DIGEST}\n`)).toThrow(/line 1.*tag/);
  });

  test("a later stage built FROM an earlier one needs no pin", () => {
    expect(parsePins(`FROM bun:1@${DIGEST} AS console\nFROM console AS more\n`)).toEqual([
      { image: "bun", tag: "1", digest: DIGEST, line: 1 },
    ]);
  });
});

describe("checkPins", () => {
  const pins: Pin[] = [
    { image: "rust", tag: "1-alpine", digest: DIGEST, line: 1 },
    { image: "oven/bun", tag: "latest", digest: DIGEST, line: 2 },
  ];

  test("reports each pin whose tag now resolves to another digest", async () => {
    const result = await checkPins(pins, async (ref) =>
      ref === "oven/bun:latest" ? OTHER : DIGEST,
    );
    expect(result.behind).toEqual([{ ...(pins[1] as Pin), current: OTHER }]);
    expect(result.errors).toEqual([]);
  });

  test("current pins pass", async () => {
    const result = await checkPins(pins, async () => DIGEST);
    expect(result).toEqual({ behind: [], errors: [] });
  });

  test("a registry failure is an error, never a pass", async () => {
    const result = await checkPins(pins, async (ref) => {
      if (ref === "rust:1-alpine") throw new Error("registry unreachable");
      return DIGEST;
    });
    expect(result.behind).toEqual([]);
    expect(result.errors).toEqual(["rust:1-alpine: registry unreachable"]);
  });
});
