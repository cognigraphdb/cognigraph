// Vectors shared with the CLI: both readers must name the same doubles.
import { expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import {
  dumperSpelling,
  FIRST_INDEX,
  grisu2,
  namesDouble,
  POWERS,
} from "../lib/arangodump-doubles";

const shared: {
  spellings: [number, string | null][];
  sample: { count: number; plain: number; sha256: string };
  accepted: string[];
  refused: string[];
} = JSON.parse(
  readFileSync(
    join(import.meta.dir, "../../crates/cognigraph-cli/tests/dump_doubles.json"),
    "utf8",
  ),
);

test("dumper spellings match the exporter", () => {
  for (const [value, spelling] of shared.spellings)
    expect([value, dumperSpelling(value) ?? null]).toEqual([value, spelling]);
});

test("sampled dumper spellings read back and match the CLI", () => {
  const M64 = (1n << 64n) - 1n;
  const view = new DataView(new ArrayBuffer(8));
  const bits = (value: number) => {
    view.setFloat64(0, value);
    return view.getBigUint64(0);
  };
  const low = bits(2 ** 64);
  const span = bits(1e25) - low;
  let state = 0x9e3779b97f4a7c15n;
  let plain = 0;
  const hash = createHash("sha256");
  for (let i = 0; i < shared.sample.count; i++) {
    state = (state * 6364136223846793005n + 1442695040888963407n) & M64;
    view.setBigUint64(0, low + (state % span));
    const value = view.getFloat64(0);
    expect(grisu2(value)).toBeDefined();
    const spelling = dumperSpelling(value);
    if (spelling) {
      plain++;
      expect(Number(spelling)).toBe(value);
      expect(spelling.replace(/0+$/, "").length).toBeLessThanOrEqual(17);
      expect(namesDouble(spelling) && namesDouble(`-${spelling}`)).toBe(true);
    }
    hash.update(`${spelling ?? "-"}\n`);
  }
  expect([plain, hash.digest("hex")]).toEqual([shared.sample.plain, shared.sample.sha256]);
});

test("cached powers round ten to sixty-four bits", () => {
  POWERS.forEach((power, index) => {
    const k = -348 + (FIRST_INDEX + index) * 8;
    const divisor = 10n ** BigInt(-k);
    const numerator = 1n << BigInt(-power.exp);
    const rounded = numerator / divisor + ((numerator % divisor) * 2n >= divisor ? 1n : 0n);
    expect(rounded).toBe(power.frac);
    expect(power.frac >> 63n).toBe(1n);
  });
});

test("integer tokens name a double only without changing it", () => {
  for (const token of shared.accepted) expect([token, namesDouble(token)]).toEqual([token, true]);
  for (const token of shared.refused) expect([token, namesDouble(token)]).toEqual([token, false]);
});
