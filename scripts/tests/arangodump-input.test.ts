// Raw inputs shared with the CLI so neither harness normalizes number syntax.
import { afterEach, expect, test } from "bun:test";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { read } from "../arangodump_reader";
import { parseWithTypedNumbers, plain } from "../lib/pyjson";

const cases: {
  case: string;
  metadata?: string;
  metadataDepth?: number;
  structure?: string;
  structureDepth?: number;
  rows?: string[];
  field?: string;
  error?: string;
  line?: number;
  stored?: Record<string, unknown>;
}[] = plain(
  parseWithTypedNumbers(
    readFileSync(
      join(import.meta.dir, "../../crates/cognigraph-cli/tests/dump_input.json"),
      "utf8",
    ),
    "float",
  ),
);
let dir: string;
afterEach(() => rmSync(dir, { recursive: true, force: true }));
function dump() {
  dir = mkdtempSync(join(tmpdir(), "cg-input-"));
  writeFileSync(join(dir, "dump.json"), "{}");
}
function collection(name: string, structure: string, data: string) {
  const stem = `${name}_${"1".repeat(32)}`;
  writeFileSync(join(dir, `${stem}.structure.json`), structure);
  writeFileSync(join(dir, `${stem}.data.json`), data);
  return `${stem}.data.json`;
}
function nested(depth: number) {
  return `${"[".repeat(depth - 1)}1${"]".repeat(depth - 1)}`;
}

for (const sample of cases) {
  test(sample.case, async () => {
    dump();
    const metadata = sample.metadataDepth
      ? `{"unused":${nested(sample.metadataDepth)}}`
      : (sample.metadata ?? "{}");
    writeFileSync(join(dir, "dump.json"), metadata);
    const { structureDepth, field, error } = sample;
    const structure =
      sample.structure ??
      JSON.stringify({
        parameters: { name: "items", type: 2 },
        indexes: field ? [{ type: "persistent", unique: true, fields: [field] }] : undefined,
        unused: structureDepth ? JSON.parse(nested(structureDepth)) : undefined,
      });
    const rows = sample.rows ?? ['{"_key":"a"}'];
    const file = collection("items", structure, rows.join("\n"));
    const report = await read(dir);
    expect(report.status).toBe(error ? "rejected" : "accepted");
    expect(report.errors[0]?.code).toBe(error);
    if (error === "corrupt_data_file")
      expect(report.errors).toEqual([{ code: error, file, line: sample.line ?? 1 }]);
    if (!error)
      for (const row of rows.filter((r) => r.trim())) {
        const expected = plain(parseWithTypedNumbers(row, "float"));
        if (sample.stored && Object.hasOwn(sample.stored, expected._key))
          expected.n = sample.stored[expected._key];
        expect(report.collections.items?.documents[expected._key]).toEqual(expected);
      }
  });
}

test("refusal stops charging at the offending row", async () => {
  dump();
  const row = (i: number, n: number) => `{"_key":"d${i}","n":${n},"_rev":"rev${i}"}\n`;
  for (const prior of [1, 999, 1000, 1001]) {
    const data = Array.from({ length: prior }, (_, i) => row(i, i)).join("") + row(prior, 0);
    const next = row(0, 3);
    collection(
      "items",
      '{"parameters":{"name":"items","type":2},"indexes":[{"type":"persistent","unique":true,"fields":["n"]}]}',
      data + row(prior + 1, prior + 1),
    );
    collection("next", '{"parameters":{"name":"next","type":2}}', next);
    for (const enough of [true, false]) {
      const report = await read(dir, {
        max_expanded_bytes: data.length + next.length - Number(!enough),
      });
      expect(report.errors.map((e) => e.code)).toEqual(
        enough ? ["unique_violation"] : ["unique_violation", "dump_too_large"],
      );
      expect(report.errors[0]?.key).toBe(`d${prior}`);
      expect(!!report.collections.next).toBe(enough);
      expect(report.dropped._rev).toBe(prior + Number(enough));
    }
  }
});

test("an oversized line stops after the first byte over the record limit", async () => {
  dump();
  const next = '{"_key":"ok","_rev":1}\n';
  collection(
    "items",
    '{"parameters":{"name":"items","type":2}}',
    JSON.stringify({ _key: "z".repeat(100) }),
  );
  collection("next", '{"parameters":{"name":"next","type":2}}', next);
  for (const enough of [true, false]) {
    const report = await read(dir, {
      max_record_bytes: 32,
      max_expanded_bytes: 33 + next.length - Number(!enough),
    });
    expect(report.errors.map((e) => e.code)).toEqual(
      enough ? ["record_too_large"] : ["record_too_large", "dump_too_large"],
    );
    expect(report.dropped._rev).toBe(Number(enough));
  }
});
