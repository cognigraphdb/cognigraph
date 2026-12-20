import { afterEach, beforeEach, expect, test } from "bun:test";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { crc32, gzipSync } from "node:zlib";
import { read } from "../arangodump_reader";
import { gzipMembers } from "../lib/arangodump-gzip";
import type { Json } from "../lib/pyjson";

const stem = `items_${"1".repeat(32)}`;
const name = `${stem}.data.json.gz`;
const definition = {
  parameters: { name: "items", type: 2 },
  indexes: [{ type: "persistent", unique: true, fields: ["n"] }],
};
const row = (key: string, n: number) => `${JSON.stringify({ _key: key, _rev: "1", n })}\n`;
const first = row("one", 1);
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

// Cases shared with the CLI, which runs the same bytes through the binary.
type Items = (string | number)[];
type Header = {
  extra?: string;
  name?: string | number;
  comment?: string | number;
  hcrc?: true | "bad";
};
type Part =
  | { member: Items; header?: Header; trailer?: "crc" | "size"; truncate?: number }
  | { header: Header }
  | { stored: Items }
  | { hex: string };
const shared: {
  structure: Json;
  cases: {
    case: string;
    parts: Part[];
    error?: string;
    line?: number;
    dropped: number;
    keys?: string[];
  }[];
} = JSON.parse(
  readFileSync(join(import.meta.dir, "../../crates/cognigraph-cli/tests/dump_gzip.json"), "utf8"),
);

const bytes = (items: Items) =>
  Buffer.from(items.map((item) => (typeof item === "number" ? " ".repeat(item) : item)).join(""));
const field = (value: string | number) =>
  Buffer.from(`${typeof value === "number" ? "x".repeat(value) : value}\0`);

/** Stored deflate blocks of at most 65,535 bytes; the last one is final if asked. */
function stored(data: Buffer, final: boolean): Buffer {
  const blocks: Buffer[] = [];
  let offset = 0;
  do {
    const piece = data.subarray(offset, offset + 65535);
    offset += piece.length;
    const head = Buffer.alloc(5);
    head[0] = final && offset >= data.length ? 1 : 0;
    head.writeUInt16LE(piece.length, 1);
    head.writeUInt16LE(piece.length ^ 0xffff, 3);
    blocks.push(head, piece);
  } while (offset < data.length);
  return Buffer.concat(blocks);
}

function header(options: Header): Buffer {
  const flags =
    (options.hcrc ? 2 : 0) |
    (options.extra ? 4 : 0) |
    (options.name !== undefined ? 8 : 0) |
    (options.comment !== undefined ? 16 : 0);
  const parts = [Buffer.from([0x1f, 0x8b, 8, flags, 0, 0, 0, 0, 0, 0xff])];
  if (options.extra) {
    const extra = Buffer.from(options.extra, "hex");
    parts.push(Buffer.from([extra.length & 255, extra.length >> 8]), extra);
  }
  if (options.name !== undefined) parts.push(field(options.name));
  if (options.comment !== undefined) parts.push(field(options.comment));
  const head = Buffer.concat(parts);
  if (!options.hcrc) return head;
  const sum = Buffer.alloc(2);
  sum.writeUInt16LE((crc32(head) & 65535) ^ (options.hcrc === "bad" ? 1 : 0));
  return Buffer.concat([head, sum]);
}

function part(item: Part): Buffer {
  if ("hex" in item) return Buffer.from(item.hex, "hex");
  if ("stored" in item) return stored(bytes(item.stored), false);
  if (!("member" in item)) return header(item.header);
  const data = bytes(item.member);
  const trailer = Buffer.alloc(8);
  trailer.writeUInt32LE(crc32(data), 0);
  trailer.writeUInt32LE(data.length >>> 0, 4);
  if (item.trailer)
    trailer.writeUInt8(
      trailer.readUInt8(item.trailer === "crc" ? 0 : 4) ^ 1,
      item.trailer === "crc" ? 0 : 4,
    );
  const member = Buffer.concat([header(item.header ?? {}), stored(data, true), trailer]);
  return member.subarray(0, member.length - (item.truncate ?? 0));
}

for (const sample of shared.cases)
  test(`shared gzip case: ${sample.case}`, async () => {
    writeFileSync(join(dir, `${stem}.structure.json`), JSON.stringify(shared.structure));
    const report = await check(...sample.parts.map(part));
    expect(report.status).toBe(sample.error ? "rejected" : "accepted");
    expect(report.errors.map((e) => [e.code, e.line])).toEqual(
      sample.error ? [[sample.error, sample.line]] : [],
    );
    expect(report.dropped._rev).toBe(sample.dropped);
    if (sample.keys)
      expect(Object.keys(report.collections.items?.documents ?? {})).toEqual(sample.keys);
  });
