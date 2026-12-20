import { afterEach, beforeEach, expect, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { crc32, gzipSync } from "node:zlib";
import { read } from "../arangodump_reader";
import { gzipMembers } from "../lib/arangodump-gzip";

const stem = `items_${"1".repeat(32)}`;
const name = `${stem}.data.json.gz`;
const definition = {
  parameters: { name: "items", type: 2 },
  indexes: [{ type: "persistent", unique: true, fields: ["n"] }],
};
const row = (key: string, n: number) => `${JSON.stringify({ _key: key, _rev: "1", n })}\n`;
const first = row("one", 1),
  second = row("two", 2);
let dir: string;
beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "cg-gzip-"));
  writeFileSync(join(dir, "dump.json"), "{}");
  writeFileSync(join(dir, `${stem}.structure.json`), JSON.stringify(definition));
});
afterEach(() => rmSync(dir, { recursive: true, force: true }));

async function check(...members: Buffer[]) {
  writeFileSync(join(dir, name), Buffer.concat(members));
  return read(dir);
}

for (const suffix of [false, true])
  test(`padding is refused ${suffix ? "between gzip members" : "after the last gzip member"}`, async () => {
    const report = await check(
      gzipSync(first),
      Buffer.alloc(1),
      ...(suffix ? [gzipSync(second)] : []),
    );
    expect(report.status).toBe("rejected");
    expect(report.errors.map((e) => e.code)).toEqual(["corrupt_data_file"]);
    expect(report.dropped._rev).toBe(1);
  });

test("gzip members can split a line and include empty members", async () => {
  const report = await check(
    gzipSync(first.slice(0, 7)),
    gzipSync(""),
    gzipSync(first.slice(7) + second),
  );
  expect(report.status).toBe("accepted");
  expect(Object.keys(report.collections.items?.documents ?? {})).toEqual(["one", "two"]);
  expect(report.dropped._rev).toBe(2);
});

for (const size of [0, 131072])
  for (const collision of [false, true]) {
    test(`gzip checksum follows earlier rows: ${size} spaces, duplicate ${collision}`, async () => {
      // Level zero puts the later row beyond the input buffer for the large case.
      const z = gzipSync(first + " ".repeat(size) + row("two", collision ? 1 : 2), { level: 0 });
      z[z.length - 8] = (z[z.length - 8] as number) ^ 1;
      const report = await check(z);
      expect(report.errors.map((e) => e.code)).toEqual([
        collision ? "unique_violation" : "corrupt_data_file",
      ]);
      expect(report.dropped._rev).toBe(collision ? 1 : 2);
    });
  }

test("gzip trailer damage does not terminate an unfinished line", async () => {
  const z = gzipSync(first + second.trimEnd());
  z[z.length - 4] = (z[z.length - 4] as number) ^ 1;
  const report = await check(z);
  expect(report.errors.map((e) => e.code)).toEqual(["corrupt_data_file"]);
  expect(report.dropped._rev).toBe(1);
});

test("optional gzip fields and header checksum are verified for every member", async () => {
  const z = gzipSync(second);
  const h = Buffer.concat([
    z.subarray(0, 10),
    Buffer.from([2, 0, 123, 45]),
    Buffer.from(`${"x".repeat(65535)}\0comment\0`),
  ]);
  h[3] = 30;
  const sum = Buffer.alloc(2);
  sum.writeUInt16LE(crc32(h) & 65535);
  const data = () => check(gzipSync(first), h, sum, z.subarray(10));
  expect((await data()).dropped._rev).toBe(2);
  sum[0] = (sum[0] as number) ^ 1;
  const bad = await data();
  expect(bad.errors.map((e) => e.code)).toEqual(["corrupt_data_file"]);
  expect(bad.dropped._rev).toBe(1);
});

for (const label of [42, null, false, [], {}, "autoincrement"]) {
  test(`report fields use optional strings: ${JSON.stringify(label)}`, async () => {
    writeFileSync(join(dir, "dump.json"), JSON.stringify({ database: label }));
    writeFileSync(
      join(dir, `${stem}.structure.json`),
      JSON.stringify({
        parameters: { ...definition.parameters, keyOptions: { type: label } },
        indexes: [{ name: label, type: "ttl", fields: ["email"] }],
      }),
    );
    const report = await check(gzipSync(first));
    const valid = typeof label === "string";
    expect(report.status).toBe("accepted");
    expect(report.database).toBe(valid ? label : null);
    expect(report.not_carried).toEqual([
      ...(valid
        ? [
            {
              collection: "items",
              kind: "key_generator",
              detail: label,
              reason: "unsupported_metadata",
            },
          ]
        : []),
      {
        collection: "items",
        kind: "index",
        detail: valid ? label : null,
        reason: "unsupported_index_type",
      },
    ]);
  });
}

test("gzip raw streams and trailers can end at exact read boundaries", async () => {
  const block = " ".repeat(2043);
  const bytes = gzipSync(block, { level: 0 });
  // A stored deflate block has five bytes of framing in addition to the data.
  expect(bytes.length).toBe(10 + 2048 + 8);
  async function* split() {
    yield bytes.subarray(0, -8);
    yield bytes.subarray(-8);
    for (const byte of gzipSync(first)) yield Buffer.of(byte);
  }
  const chunks = [];
  for await (const chunk of gzipMembers(split())) chunks.push(chunk);
  expect(Buffer.concat(chunks).toString()).toBe(block + first);
});

test("overlong optional gzip fields are refused before reading that member", async () => {
  const z = gzipSync(second);
  z[3] = 16;
  const report = await check(
    gzipSync(first),
    z.subarray(0, 10),
    Buffer.alloc(65536, 65),
    Buffer.of(0),
    z.subarray(10),
  );
  expect(report.errors.map((e) => e.code)).toEqual(["corrupt_data_file"]);
  expect(report.dropped._rev).toBe(1);
});

test("a broken deflate block stops after earlier complete members", async () => {
  const z = gzipSync(second);
  z[10] = 7; // Reserved deflate block type.
  const report = await check(gzipSync(first), z);
  expect(report.errors.map((e) => e.code)).toEqual(["corrupt_data_file"]);
  expect(report.dropped._rev).toBe(1);
});
