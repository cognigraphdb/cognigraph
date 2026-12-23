// The dump import contract's reference reader, fixture validator and fixture
// generator: every input shape outside the contract is rejected, tampering is
// detected, and the generator's definitions reproduce the committed fixtures.
import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import {
  cpSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  symlinkSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { gunzipSync, gzipSync } from "node:zlib";
import { DATASETS, expected } from "../arangodump_dataset";
import { DERIVED, DUMPS, files as listFiles, observations, VERSIONS } from "../arangodump_fixtures";
import {
  checkName,
  read,
  reservedNames,
  UNRESOLVED_EDGE_REPORT_LIMIT,
  valueKey,
} from "../arangodump_reader";
import { check } from "../check-arangodump-fixtures";
import { dumps, parseTyped } from "../lib/pyjson";

const ROOT = join(import.meta.dir, "../..");
const FIXTURES = join(ROOT, "fixtures/arangodump");
const manifest = JSON.parse(readFileSync(join(FIXTURES, "manifest.json"), "utf8"));
const temporary: string[] = [];
afterEach(() => {
  for (const path of temporary.splice(0)) rmSync(path, { recursive: true, force: true });
});
function folder() {
  const path = mkdtempSync(join(tmpdir(), "cg-arangodump-test-"));
  temporary.push(path);
  return path;
}
function copy(source: string) {
  const dump = join(folder(), "dump");
  cpSync(join(FIXTURES, source), dump, { recursive: true });
  const file = (collection: string, kind = "data") => {
    const match = readdirSync(dump)
      .sort()
      .find((name) => name.startsWith(`${collection}_`) && name.includes(`.${kind}.json`));
    if (!match) throw new Error(`no ${kind} file for ${collection}`);
    return join(dump, match);
  };
  const lines = (collection: string) =>
    readFileSync(file(collection), "utf8")
      .split("\n")
      .filter((line, i, all) => i < all.length - 1 || line);
  const write = (collection: string, rows: string[]) =>
    writeFileSync(file(collection), `${rows.join("\n")}\n`);
  const codes = async (limits?: Record<string, number>) => {
    const report = await read(dump, limits);
    return [report.status, report.errors.map((e: { code: string }) => e.code)];
  };
  return { dump, file, lines, write, codes };
}

describe("names", () => {
  test("reserved names come from the server sources", () => {
    const [generated, owned] = reservedNames();
    expect(generated).toEqual(["$sq", "$edge_", "$path_"]);
    for (const name of ["facts", "entities", "neurons", "side_views", "construction_refusals"]) {
      expect(owned.has(name)).toBe(true);
    }
  });

  test("only names nothing can use and names the server owns are refused", () => {
    const reserved = reservedNames();
    for (const [name, code] of [
      ["", "incompatible_collection_name"],
      ["a/b", "incompatible_collection_name"],
      ["a\0", "incompatible_collection_name"],
      ["$sq", "incompatible_collection_name"],
      ["$sq0", "incompatible_collection_name"],
      ["$edge_", "incompatible_collection_name"],
      ["$path_x", "incompatible_collection_name"],
      ["facts", "reserved_collection_name"],
      ["chunks", "reserved_collection_name"],
    ]) {
      expect([name, checkName(name as string, reserved)?.code]).toEqual([name, code]);
    }
    const accepted = ["Customers", "orders_2026", "a", "Facts", "order-lines", "9lives", "naïve"];
    accepted.push(
      "COUNT",
      "Return",
      "filter",
      "a\n",
      " ",
      "`",
      "$",
      "$edge",
      "$path",
      "$SQ0",
      "x$sq0",
    );
    for (const name of accepted) expect([name, checkName(name, reserved)]).toEqual([name, null]);
  });

  test("a collection only a quoted name can spell is read with its edges", async () => {
    for (const name of ["order-lines", "filter", "naïve ☕", "back`tick", "$", "a$sq0"]) {
      const dump = copy("3.12/shop-plain");
      const structure = dump.file("customers", "structure");
      const parsed = JSON.parse(readFileSync(structure, "utf8"));
      parsed.parameters.name = name;
      writeFileSync(structure, JSON.stringify(parsed));
      for (const collection of ["customers", "referrals", "orders"]) {
        const lines = dump
          .lines(collection)
          .map((line) =>
            line.replaceAll('"customers/', () => JSON.stringify(`${name}/`).slice(0, -1)),
          );
        dump.write(collection, lines);
      }
      const report = await read(dump.dump);
      expect([name, report.status, report.errors]).toEqual([name, "accepted", []]);
      expect(Object.keys(report.collections[name]?.documents ?? {}).length).toBeGreaterThan(0);
      expect(report.constraints.some((c) => c.collection === name)).toBe(true);
    }
  });
});

describe("unique values", () => {
  test("sparse absent and null are exempt, non-sparse treats them as null", () => {
    expect(valueKey({ a: 1 }, ["b"], true)).toBeNull();
    expect(valueKey({ a: 1, b: null }, ["a", "b"], true)).toBeNull();
    expect(valueKey({ a: 1 }, ["b"], false)).toBe("[null]");
    // A dotted path through a non-object is absent, never an error.
    expect(valueKey({ a: "x" }, ["a.b"], false)).toBe("[null]");
    expect(valueKey({ a: ["x"] }, ["a.0"], false)).toBe("[null]");
    expect(valueKey({ a: { y: 1, x: 2 } }, ["a"], false)).toBe(
      valueKey({ a: { x: 2, y: 1 } }, ["a"], false),
    );
    expect(valueKey({ a: 1 }, ["a"], false)).not.toBe(valueKey({ a: 1.5 }, ["a"], false));
  });

  test("an integer and an integral float are distinct values, exact past 2^53", () => {
    const one = parseTyped('{"a":1}');
    const oneFloat = parseTyped('{"a":1.0}');
    expect(valueKey(one, ["a"], false)).toBe("[1]");
    expect(valueKey(oneFloat, ["a"], false)).toBe("[1.0]");
    expect(valueKey(parseTyped('{"a":9007199254740993}'), ["a"], false)).not.toBe(
      valueKey(parseTyped('{"a":9007199254740992}'), ["a"], false),
    );
    expect(valueKey({ a: true }, ["a"], false)).not.toBe(valueKey({ a: 1 }, ["a"], false));
  });
});

describe("layout", () => {
  test("hidden regular files are ignored before format checks", async () => {
    const { dump } = copy("3.12/shop-plain");
    const names = [
      ".catalog.view.json",
      ".x_00000000000000000000000000000000.data.json",
      ".x_00000000000000000000000000000000.data.vpack",
      ".x_00000000000000000000000000000000.structure.json",
    ];
    for (const name of names) writeFileSync(join(dump, name), "invalid");
    const result = await read(dump);
    expect(result.status).toBe("accepted");
    expect(result.ignored).toEqual(names);
    expect(result.files.some((f) => f.path.startsWith("."))).toBe(false);
  });
  test("symlinks and unknown directories are refused before reading", async () => {
    const dump = copy("3.12/shop-plain");
    symlinkSync(dump.file("customers"), join(dump.dump, "link.data.json"));
    expect(await dump.codes()).toEqual(["rejected", ["unsafe_path"]]);
    unlinkSync(join(dump.dump, "link.data.json"));
    mkdirSync(join(dump.dump, "extra"));
    expect(await dump.codes()).toEqual(["rejected", ["unknown_layout"]]);
    writeFileSync(join(dump.dump, "extra", "dump.json"), "{}");
    expect(await dump.codes()).toEqual(["rejected", ["multiple_databases"]]);
  });

  test("data without structure and a corrupt structure are refused", async () => {
    const dump = copy("3.12/shop-plain");
    const stray = join(dump.dump, `ghost_${"0".repeat(32)}.data.json`);
    writeFileSync(stray, "");
    expect(await dump.codes()).toEqual(["rejected", ["unknown_layout"]]);
    unlinkSync(stray);
    for (const text of [
      '{"parameters": ',
      "[]",
      '{"parameters": []}',
      '{"parameters": {"name": "x"}}',
      '{"parameters": {"name": "x", "type": 4}}',
      '{"parameters": {"name": 5, "type": 2}}',
    ]) {
      writeFileSync(dump.file("customers", "structure"), text);
      const [status, codes] = await dump.codes();
      expect([status, (codes as string[])[0]]).toEqual(["rejected", "corrupt_structure_file"]);
    }
  });

  test("collections are read in code-point order of their file names", async () => {
    const dump = copy("3.12/shop-plain");
    // U+1F600 sorts before U+FF5E in UTF-16 units but after it by code point, as Python orders str.
    for (const name of ["\u{1F600}", "\uFF5E"]) {
      const stem = `${name}_${"0".repeat(32)}`;
      writeFileSync(
        join(dump.dump, `${stem}.structure.json`),
        JSON.stringify({ parameters: { name, type: 2 } }),
      );
      writeFileSync(join(dump.dump, `${stem}.data.json`), "");
    }
    const report = await read(dump.dump);
    expect(report.errors).toEqual([]);
    expect(Object.keys(report.collections).slice(-2)).toEqual(["\uFF5E", "\u{1F600}"]);
    for (const name of ["\u{1F600}", "\uFF5E"]) {
      writeFileSync(join(dump.dump, `.${name}`), "");
      writeFileSync(join(dump.dump, `${name}.view.json`), "{}");
    }
    const listed = await read(dump.dump);
    expect(listed.ignored).toEqual([".\uFF5E", ".\u{1F600}"]);
    const views = listed.not_carried.filter((n) => (n as { kind: string }).kind === "view");
    expect(views.map((n) => (n as { detail: string }).detail)).toEqual([
      "customer_search",
      "\uFF5E",
      "\u{1F600}",
    ]);
    expect(report.files.map((f) => f.path).slice(-4)).toEqual([
      `\uFF5E_${"0".repeat(32)}.data.json`,
      `\uFF5E_${"0".repeat(32)}.structure.json`,
      `\u{1F600}_${"0".repeat(32)}.data.json`,
      `\u{1F600}_${"0".repeat(32)}.structure.json`,
    ]);
  });

  test("an envelope marker written as a float still marks a document", async () => {
    const dump = copy("3.11/shop-envelope");
    const lines = dump.lines("customers");
    dump.write("customers", [...lines, '{"type": 2300.0, "data": {"_key": "c-float"}}']);
    expect(await dump.codes()).toEqual(["accepted", []]);
    dump.write("customers", [...lines, '{"type": true, "data": {"_key": "c-bool"}}']);
    expect((await dump.codes())[1]).toEqual(["unsupported_marker"]);
  });

  test("corrupt metadata and a non-none encryption marker", async () => {
    const dump = copy("3.12/shop-plain");
    for (const text of ["{", "[1]", '"text"', "\xff"]) {
      writeFileSync(join(dump.dump, "dump.json"), text);
      expect(await dump.codes()).toEqual(["rejected", ["corrupt_dump_metadata"]]);
    }
    writeFileSync(join(dump.dump, "ENCRYPTION"), "aes-256-ctr");
    expect(await dump.codes()).toEqual(["rejected", ["encrypted_unsupported"]]);
    writeFileSync(join(dump.dump, "ENCRYPTION"), " none\n");
    unlinkSync(join(dump.dump, "dump.json"));
    expect(await dump.codes()).toEqual(["rejected", ["missing_dump_metadata"]]);
  });

  test("the plain dump marker uses the same whitespace as Native", async () => {
    const dump = copy("3.12/shop-plain");
    writeFileSync(join(dump.dump, "ENCRYPTION"), "\ufeffnone");
    expect(await dump.codes()).toEqual(["rejected", ["encrypted_unsupported"]]);
    writeFileSync(join(dump.dump, "ENCRYPTION"), "\u0085none\n");
    expect(await dump.codes()).toEqual(["accepted", []]);
  });

  test("VPack is detected by file name even when the metadata omits the flag", async () => {
    const dump = copy("3.12/shop-plain");
    const file = dump.file("customers");
    renameSync(file, join(dump.dump, basename(file).replace(".json", ".vpack")));
    expect(await dump.codes()).toEqual(["rejected", ["vpack_unsupported"]]);
  });

  test("a truthy useVPack follows Python's truthiness", async () => {
    const dump = copy("3.12/shop-plain");
    const path = join(dump.dump, "dump.json");
    const metadata = JSON.parse(readFileSync(path, "utf8"));
    for (const [flag, refused] of [
      ["false", true],
      [[], false],
      [{}, false],
      [0, false],
      [1, true],
    ] as const) {
      writeFileSync(path, JSON.stringify({ ...metadata, useVPack: flag }));
      expect((await dump.codes())[0]).toBe(refused ? "rejected" : "accepted");
    }
  });

  test("every collection missing its data is refused outside split mode", async () => {
    const dump = copy("3.12/shop-plain");
    for (const name of readdirSync(dump.dump)) {
      if (name.endsWith(".data.json")) unlinkSync(join(dump.dump, name));
    }
    const [status, codes] = await dump.codes();
    expect(status).toBe("rejected");
    expect(new Set(codes as string[])).toEqual(new Set(["missing_data_file"]));
  });

  test("dotfiles are ignored and listed; files are hashed in name order", async () => {
    const dump = copy("3.12/shop-plain");
    writeFileSync(join(dump.dump, ".hidden"), "\0x");
    const report = await read(dump.dump);
    expect(report.status).toBe("accepted");
    expect(report.ignored).toEqual([".hidden"]);
    const names = report.files.map((f: { path: string }) => f.path);
    expect(names).toEqual([...names].sort());
    expect(names).not.toContain(".hidden");
    const first = report.files[0] as { path: string; bytes: number; sha256: string };
    const bytes = readFileSync(join(dump.dump, first.path));
    expect(first.bytes).toBe(bytes.length);
    expect(first.sha256).toBe(createHash("sha256").update(bytes).digest("hex"));
  });
});

describe("split dumps", () => {
  test("empty collections are omitted and still imported", async () => {
    const report = await read(join(FIXTURES, "3.12/shop-split"));
    expect(report.status).toBe("accepted");
    expect(report.collections.empty_docs).toEqual({ type: "document", documents: {} });
    expect(report.collections.empty_edges?.type).toBe("edge");
  });

  test("parts of one collection are read together and share duplicate detection", async () => {
    const dump = copy("3.12/shop-split");
    const first = dump.file("customers");
    cpSync(first, first.replace(".0.data", ".1.data"));
    const report = await read(dump.dump);
    expect(report.errors.map((e: { code: string }) => e.code)).toEqual(["duplicate_key"]);
  });

  test("parts are read in part order, so the first problem in part 0 wins", async () => {
    const dump = copy("3.12/shop-split");
    const first = dump.file("customers");
    const rows = gunzipSync(readFileSync(first)).toString("utf8").split("\n").filter(Boolean);
    writeFileSync(first, gzipSync(`${[...rows, rows[0]].join("\n")}\n`));
    writeFileSync(first.replace(".0.data", ".10.data"), gzipSync("{not json\n"));
    writeFileSync(first.replace(".0.data", ".9.data"), gzipSync(""));
    expect((await read(dump.dump)).errors.map((e) => e.code)).toEqual(["duplicate_key"]);
  });
});

describe("records", () => {
  test("record and expansion limits", async () => {
    const dump = copy("3.12/shop-plain");
    expect((await dump.codes({ max_record_bytes: 64 }))[1]?.slice(0, 1)).toEqual([
      "record_too_large",
    ]);
    const [status, codes] = await dump.codes({ max_expanded_bytes: 100 });
    expect([status, (codes as string[])[0]]).toEqual(["rejected", "dump_too_large"]);
    expect(await dump.codes({ max_files: 3 })).toEqual(["rejected", ["dump_too_large"]]);
  });

  test("a record limit is judged on the line with its newline", async () => {
    const dump = copy("3.12/shop-plain");
    const line = '{"_key":"c-9","email":"z@example.test"}';
    dump.write("customers", [line]);
    const name = basename(dump.file("customers"));
    const size = Buffer.byteLength(`${line}\n`);
    // Other collections' longer lines fail too; only the customers file is judged here.
    const onCustomers = async (limit: number) =>
      (await read(dump.dump, { max_record_bytes: limit })).errors.filter((e) => e.file === name);
    expect(await onCustomers(size)).toEqual([]);
    expect(await onCustomers(size - 1)).toEqual([
      { code: "record_too_large", file: name, line: 1 },
    ]);
  });

  test("only ASCII whitespace makes a line blank, as bytes.strip does", async () => {
    const dump = copy("3.12/shop-plain");
    const lines = dump.lines("customers");
    writeFileSync(
      dump.file("customers"),
      Buffer.concat([Buffer.from(`${lines.join("\n")}\n \v\f\n`), Buffer.from([0xa0, 0x0a])]),
    );
    expect(await dump.codes()).toEqual(["rejected", ["corrupt_data_file"]]);
  });

  test("the JSON parser limit includes overwritten members but ignores quoted delimiters", async () => {
    const dump = copy("3.12/shop-plain");
    const file = basename(dump.file("empty_docs"));
    const text = JSON.stringify('abc\\"[]{}'.repeat(150));
    for (const levels of [126, 127]) {
      const field = "[".repeat(levels) + "0" + "]".repeat(levels);
      dump.write("empty_docs", [`{"_key":"x","v":${field},"v":${text}}`]);
      expect((await read(dump.dump)).errors).toEqual(
        levels === 126 ? [] : [{ code: "corrupt_data_file", file, line: 1 }],
      );
    }
  });

  test("documents need string keys and edges need both ends", async () => {
    const dump = copy("3.12/shop-plain");
    const lines = dump.lines("customers");
    for (const bad of [{ _key: "" }, { _key: 7 }, {}, [1], "x"]) {
      dump.write("customers", [...lines, JSON.stringify(bad)]);
      expect((await dump.codes())[1]).toContain("invalid_document");
    }
    dump.write("customers", lines);
    const edges = dump.lines("orders");
    const first = JSON.parse(edges[0] as string);
    for (const change of [
      (e: Record<string, unknown>) => delete e._to,
      (e: Record<string, unknown>) => (e._from = "customers"),
      (e: Record<string, unknown>) => (e._to = 5),
    ]) {
      const edge = { ...first };
      change(edge);
      dump.write("orders", [JSON.stringify(edge), ...edges.slice(1)]);
      expect((await dump.codes())[1]).toContain("invalid_edge");
    }
  });

  test("a last line without a newline is still a record", async () => {
    const dump = copy("3.12/shop-plain");
    const lines = dump.lines("customers");
    writeFileSync(dump.file("customers"), `${lines.join("\n")}\n${lines[0]}`);
    expect(await read(dump.dump)).toMatchObject({
      errors: [{ code: "duplicate_key", collection: "customers" }],
    });
  });

  test("blank lines are ignored, _rev is dropped but counted", async () => {
    const dump = copy("3.12/shop-plain");
    dump.write("customers", ["", ...dump.lines("customers"), "   ", "\t\r"]);
    const report = await read(dump.dump);
    expect(report.status).toBe("accepted");
    expect(report.dropped._rev).toBe(14); // 5 + 4 + 3 + 2 documents
    for (const collection of Object.values(report.collections) as {
      documents: Record<string, object>;
    }[]) {
      for (const document of Object.values(collection.documents)) {
        expect("_rev" in document || "_id" in document).toBe(false);
      }
    }
  });

  test("_rev is counted as records are read, before a later record fails", async () => {
    const dump = copy("3.12/shop-plain");
    const lines = dump.lines("customers");
    dump.write("customers", [...lines, lines[0] as string]);
    const report = await read(dump.dump);
    expect(report.errors.map((e) => e.code)).toEqual(["duplicate_key"]);
    expect(report.dropped._rev).toBe(14); // 5 customers read before the repeat, plus 4 + 3 + 2
  });

  test("an _id naming another collection, or a null one, is a mismatch", async () => {
    const dump = copy("3.12/shop-plain");
    const lines = dump.lines("customers");
    for (const id of ["products/c-1", null]) {
      const first = JSON.parse(lines[0] as string);
      first._id = id;
      dump.write("customers", [JSON.stringify(first), ...lines.slice(1)]);
      expect((await dump.codes())[1]).toEqual(["identity_mismatch"]);
    }
  });

  test("within a collection the first problem in file order wins", async () => {
    const dump = copy("3.12/shop-plain");
    const lines = dump.lines("customers");
    const clash = JSON.parse(lines[1] as string);
    clash._key = "c-late";
    clash._id = "customers/c-late";
    clash.email = JSON.parse(lines[0] as string).email;
    // A unique violation before a corrupt line is reported, not the corruption...
    dump.write("customers", [...lines, JSON.stringify(clash), "{not json"]);
    expect((await dump.codes())[1]).toEqual(["unique_violation"]);
    // ...and a corrupt line before the violation is reported instead.
    dump.write("customers", [...lines, "{not json", JSON.stringify(clash)]);
    expect((await dump.codes())[1]).toEqual(["corrupt_data_file"]);
  });

  test("a corrupt line names its file and line number", async () => {
    const dump = copy("3.12/shop-plain");
    dump.write("customers", ["", ...dump.lines("customers").slice(0, 1), "{"]);
    const report = await read(dump.dump);
    expect(report.errors).toEqual([
      { code: "corrupt_data_file", file: basename(dump.file("customers")), line: 3 },
    ]);
  });

  test("a truncated gzip file yields its complete lines first", async () => {
    const dump = copy("3.12/shop-plain");
    const lines = dump.lines("customers");
    const clash = JSON.parse(lines[1] as string);
    clash._key = "c-late";
    clash._id = "customers/c-late";
    clash.email = JSON.parse(lines[0] as string).email;
    const text = `${[...lines, JSON.stringify(clash), ...Array(200).fill(lines[2])].join("\n")}\n`;
    const plainPath = dump.file("customers");
    const gz = gzipSync(text);
    unlinkSync(plainPath);
    const gzPath = `${plainPath}.gz`;
    writeFileSync(gzPath, gz.subarray(0, Math.floor(gz.length * 0.9)));
    expect((await dump.codes())[1]).toEqual(["unique_violation"]);
    writeFileSync(gzPath, gzipSync(`${lines.join("\n")}\n`).subarray(0, 20));
    const report = await read(dump.dump);
    // Details name the failure as the earlier Python reader did.
    const detail = async () => (await read(dump.dump)).errors;
    expect(report.errors).toEqual([
      { code: "corrupt_data_file", file: basename(gzPath), detail: "EOFError" },
    ]);
    writeFileSync(gzPath, "not gzip at all");
    expect(await detail()).toEqual([
      { code: "corrupt_data_file", file: basename(gzPath), detail: "BadGzipFile" },
    ]);
    const damaged = gzipSync(`${lines.join("\n")}\n`.repeat(50));
    const middle = Math.floor(damaged.length / 2);
    damaged[middle] = (damaged[middle] as number) ^ 0xff;
    writeFileSync(gzPath, damaged);
    expect(await detail()).toEqual([
      { code: "corrupt_data_file", file: basename(gzPath), detail: "error" },
    ]);
  });

  test("invalid UTF-8 in a line is a corrupt data file", async () => {
    const dump = copy("3.12/shop-plain");
    const lines = dump.lines("customers");
    writeFileSync(
      dump.file("customers"),
      Buffer.concat([
        Buffer.from(`${lines.join("\n")}\n`),
        Buffer.from('{"_key":"c-bad","email":"'),
        Buffer.from([0xff]),
        Buffer.from('"}\n'),
      ]),
    );
    expect((await dump.codes())[1]).toEqual(["corrupt_data_file"]);
  });

  test("an edge to an absent collection is unresolved", async () => {
    const dump = copy("3.12/shop-plain");
    const edges = dump.lines("referrals");
    const first = JSON.parse(edges[0] as string);
    first._to = "vendors/v1";
    dump.write("referrals", [JSON.stringify(first), ...edges.slice(1)]);
    const report = await read(dump.dump);
    expect(report.errors).toEqual([
      { code: "unresolved_edge", collection: "referrals", key: "r1" },
    ]);
  });

  test("unresolved edges are listed in key order up to the limit, then counted", async () => {
    const dump = copy("3.12/shop-plain");
    const { _id, _rev, ...template } = JSON.parse(dump.lines("referrals")[0] as string);
    const key = (i: number) => `r${String(i).padStart(3, "0")}`;
    // File order is the reverse of key order.
    const rows = Array.from({ length: 150 }, (_, i) =>
      JSON.stringify({ ...template, _key: key(149 - i), _to: `vendors/v${i}` }),
    );
    dump.write("referrals", rows);
    const report = await read(dump.dump);
    const listed = report.errors
      .filter((e: { code: string }) => e.code === "unresolved_edge")
      .map((e) => e.key);
    expect(listed).toEqual(Array.from({ length: UNRESOLVED_EDGE_REPORT_LIMIT }, (_, i) => key(i)));
    expect(report.errors.at(-1)).toEqual({
      code: "unresolved_edges_truncated",
      collection: "referrals",
      count: 150,
    });
    expect(report.errors).toHaveLength(UNRESOLVED_EDGE_REPORT_LIMIT + 1);
  });

  test("exactly the limit of unresolved edges adds no total", async () => {
    const dump = copy("3.12/shop-plain");
    const { _id, _rev, ...template } = JSON.parse(dump.lines("referrals")[0] as string);
    const rows = Array.from({ length: UNRESOLVED_EDGE_REPORT_LIMIT }, (_, i) =>
      JSON.stringify({ ...template, _key: `r${i}`, _to: `vendors/v${i}` }),
    );
    dump.write("referrals", rows);
    const [, codes] = await dump.codes();
    expect(codes).toEqual(Array(UNRESOLVED_EDGE_REPORT_LIMIT).fill("unresolved_edge"));
  });

  test("edges into a collection whose name is refused are not reported again", async () => {
    const dump = copy("3.12/shop-plain");
    const structure = dump.file("customers", "structure");
    const parsed = JSON.parse(readFileSync(structure, "utf8"));
    parsed.parameters.name = "$edge_customers";
    writeFileSync(structure, JSON.stringify(parsed));
    for (const collection of ["referrals", "orders"]) {
      dump.write(
        collection,
        dump
          .lines(collection)
          .map((line) => line.replaceAll('"customers/', () => '"$edge_customers/')),
      );
    }
    expect(await dump.codes()).toEqual(["rejected", ["incompatible_collection_name"]]);
  });

  test("numeric edge keys are reported in code-point order, not numeric order", async () => {
    const dump = copy("3.12/shop-plain");
    const edges = dump.lines("referrals");
    const rows = ["20", "3", "100"].map((key) => {
      const edge = JSON.parse(edges[0] as string);
      edge._key = key;
      edge._id = `referrals/${key}`;
      edge._to = "vendors/v1";
      return JSON.stringify(edge);
    });
    dump.write("referrals", rows);
    const report = await read(dump.dump);
    expect(report.errors.map((e) => e.key)).toEqual(["100", "20", "3"]);
  });

  test("exact integers and floats survive into the report", async () => {
    const report = await read(join(FIXTURES, "3.12/shop-plain"));
    const numbers = report.collections.customers?.documents["c@3"].numbers;
    expect(numbers.big).toBe(9007199254740993n);
    expect(numbers.huge).toBe(1e300);
    expect(numbers.tenth).toBe(0.1);
  });
});

describe("envelope", () => {
  test("dump depth counts the stored document only", async () => {
    const dump = copy("3.11/shop-envelope");
    const file = basename(dump.file("empty_docs"));
    const nested = (n: number) => JSON.parse("[".repeat(n) + "1.5" + "]".repeat(n));
    for (const [depth, code] of [
      [100, null],
      [101, "document_too_deep"],
      [126, "document_too_deep"],
      [127, "corrupt_data_file"],
    ] as const) {
      const row = { _key: "row", note: "a\0b", values: nested(depth - 1) };
      dump.write("empty_docs", [
        "",
        JSON.stringify({ type: 2300, data: { ...row, _rev: nested(100) } }),
      ]);
      const report = await read(dump.dump);
      expect(report.errors).toEqual(code ? [{ code, file, line: 2 }] : []);
      if (!code) expect(report.collections.empty_docs?.documents.row).toEqual(row);
    }
  });

  test("only document markers are accepted", async () => {
    const dump = copy("3.11/shop-envelope");
    const lines = dump.lines("customers");
    for (const bad of [{ type: 2302, data: { _key: "x" } }, { data: { _key: "x" } }, [2300], "x"]) {
      dump.write("customers", [...lines, JSON.stringify(bad)]);
      expect((await dump.codes())[1]).toEqual(["unsupported_marker"]);
    }
    dump.write("customers", [...lines, JSON.stringify({ type: 2300 })]);
    expect((await dump.codes())[1]).toEqual(["invalid_document"]);
  });
});

describe("indexes", () => {
  test("array expansion, skiplist and non-unique dispositions", async () => {
    const dump = copy("3.12/shop-plain");
    const path = dump.file("customers", "structure");
    const structure = JSON.parse(readFileSync(path, "utf8"));
    structure.indexes = [
      { type: "primary", fields: ["_key"], unique: true },
      { type: "persistent", fields: ["tags[*]"], unique: true, name: "tags" },
      { type: "skiplist", fields: ["email"], unique: true, name: "legacy" },
      { type: "fulltext", fields: ["name"], name: "ft" },
      { type: "zkd", fields: ["score"], name: "mdi" },
      { type: "persistent", fields: [{ name: "x" }], unique: true, name: "objects" },
      { type: "hash", fields: ["name"], unique: false, name: "plain" },
      { type: "persistent", fields: ["email"], unique: "yes", sparse: "", name: "truthy" },
    ];
    writeFileSync(path, JSON.stringify(structure));
    const report = await read(dump.dump);
    const customers = report.constraints.filter(
      (c: { collection: string }) => c.collection === "customers",
    );
    expect(customers).toEqual([
      { collection: "customers", unique: true, fields: ["email"], sparse: false },
      { collection: "customers", unique: true, fields: ["email"], sparse: false },
    ]);
    const reasons = Object.fromEntries(
      report.not_carried
        .filter((n: { collection: string }) => n.collection === "customers")
        .map((n: { detail: string; reason: string }) => [n.detail, n.reason]),
    );
    expect(reasons).toEqual({
      tags: "unsupported_index_type",
      ft: "unsupported_index_type",
      mdi: "unsupported_index_type",
      objects: "unsupported_index_type",
      plain: "non_unique_index",
    });
  });

  test("structure metadata that is not carried is reported", async () => {
    const dump = copy("3.12/shop-plain");
    const path = dump.file("customers", "structure");
    const structure = JSON.parse(readFileSync(path, "utf8"));
    structure.parameters.computedValues = [{ name: "x" }];
    structure.parameters.keyOptions = { type: "autoincrement" };
    writeFileSync(path, JSON.stringify(structure));
    const report = await read(dump.dump);
    const customers = report.not_carried.filter(
      (n: { collection: string }) => n.collection === "customers",
    );
    expect(customers).toContainEqual({
      collection: "customers",
      kind: "computed_values",
      detail: "computedValues",
      reason: "unsupported_metadata",
    });
    expect(customers).toContainEqual({
      collection: "customers",
      kind: "key_generator",
      detail: "autoincrement",
      reason: "unsupported_metadata",
    });
  });
});

describe("validator", () => {
  let root: string;
  beforeEach(() => {
    root = join(folder(), "fixtures");
    cpSync(FIXTURES, root, { recursive: true });
  });

  test("a pristine copy passes", async () => {
    const summary = await check(root);
    expect(summary.errors).toEqual([]);
    expect(summary.fixtures).toBe(Object.keys(manifest.fixtures).length);
    expect(summary.accepted + summary.rejected).toBe(summary.fixtures);
  });

  test("tampered, extra and missing files are detected", async () => {
    const plainDir = join(root, "3.11/shop-plain");
    const target = join(
      plainDir,
      readdirSync(plainDir).find((n) => /^customers_.*\.data\.json$/.test(n)) as string,
    );
    writeFileSync(target, readFileSync(target, "utf8").replace("Lisboa", "Porto"));
    writeFileSync(join(root, "3.12/shop-gzip/extra.txt"), "x");
    const split = join(root, "3.12/shop-split");
    unlinkSync(
      join(split, readdirSync(split).find((n) => /^orders_.*\.structure\.json$/.test(n)) as string),
    );
    writeFileSync(join(root, "stray.txt"), "x");
    const errors = (await check(root)).errors.join("\n");
    expect(errors).toContain("3.11/shop-plain/customers_");
    expect(errors).toContain("3.11/shop-plain: collections or documents differ");
    expect(errors).toContain("extra.txt");
    expect(errors).toContain("3.12/shop-split: files differ");
    expect(errors).toContain(
      '3.12/shop-gzip: files differ from manifest (extra ["extra.txt"], missing [])',
    );
    expect(errors).toContain("stray.txt: not listed in the manifest");
    mkdirSync(join(root, "loose"));
    writeFileSync(join(root, "loose/file.txt"), "x");
    expect((await check(root)).errors.join("\n")).toContain(
      "loose/file.txt: not listed in the manifest",
    );
  });

  test("a same-size change and a recorded size change are both detected", async () => {
    const plainDir = join(root, "3.11/shop-plain");
    const name = readdirSync(plainDir).find((n) => /^customers_.*\.data\.json$/.test(n)) as string;
    const target = join(plainDir, name);
    writeFileSync(target, readFileSync(target, "utf8").replace("Lisboa", "Lisbon"));
    const message = `3.11/shop-plain/${name}: bytes or SHA-256 differ from manifest`;
    expect((await check(root)).errors).toContain(message);
    cpSync(join(FIXTURES, "3.11/shop-plain", name), target);
    const path = join(root, "manifest.json");
    const data = JSON.parse(readFileSync(path, "utf8"));
    const record = data.fixtures["3.11/shop-plain"].files.find(
      (f: { path: string }) => f.path === name,
    );
    record.bytes += 1;
    writeFileSync(path, JSON.stringify(data));
    expect((await check(root)).errors).toEqual([message]);
  });

  test("changed index definitions and an extra system collection are reported", async () => {
    const plainDir = join(root, "3.12/shop-plain");
    const path = join(
      plainDir,
      readdirSync(plainDir).find((n) => /^products_.*\.structure\.json$/.test(n)) as string,
    );
    const structure = JSON.parse(readFileSync(path, "utf8"));
    structure.indexes = structure.indexes.filter(
      (index: { name: string }) => index.name !== "sku_region" && index.name !== "by_category",
    );
    writeFileSync(path, JSON.stringify(structure));
    const stem = `_extra_${"0".repeat(32)}`;
    writeFileSync(
      join(plainDir, `${stem}.structure.json`),
      JSON.stringify({ parameters: { name: "_extra", type: 2, isSystem: true } }),
    );
    writeFileSync(join(plainDir, `${stem}.data.json`), "");
    const errors = (await check(root)).errors.join("\n");
    expect(errors).toContain("3.12/shop-plain: carried constraints");
    expect(errors).toContain("3.12/shop-plain: not-carried dispositions");
    expect(errors).toContain("3.12/shop-plain: excluded");
  });

  test("expected files must equal the dataset oracle", async () => {
    const path = join(root, "expected/shop.json");
    const data = JSON.parse(readFileSync(path, "utf8"));
    data.constraints.pop();
    writeFileSync(path, JSON.stringify(data));
    expect((await check(root)).errors.join("\n")).toContain("expected/shop.json");
    unlinkSync(path);
    expect((await check(root)).errors.join("\n")).toContain("expected/shop.json");
  });

  test("an exact integer in the expected file is not rounded away", async () => {
    const path = join(root, "expected/shop.json");
    writeFileSync(path, readFileSync(path, "utf8").replace("9007199254740993", "9007199254740992"));
    expect((await check(root)).errors.join("\n")).toContain("expected/shop.json");
  });

  test("a fixture file that git would ignore is reported", async () => {
    const repository = join(root, "..");
    Bun.spawnSync(["git", "init", "-q", repository]);
    writeFileSync(join(repository, ".gitignore"), ".hidden\n");
    expect((await check(root)).errors.join("\n")).toContain(
      "derived/dotfile/.hidden: ignored by .gitignore",
    );
    writeFileSync(join(repository, ".gitignore"), "");
    expect((await check(root)).errors).toEqual([]);
  });

  test("a changed expectation is reported as an outcome mismatch", async () => {
    const path = join(root, "manifest.json");
    const data = JSON.parse(readFileSync(path, "utf8"));
    data.fixtures["3.12/vpack"].expected = { outcome: "accepted" };
    writeFileSync(path, JSON.stringify(data));
    expect((await check(root)).errors.join("\n")).toContain("3.12/vpack: expected accepted");
  });

  test("a changed rejection code, an extra error or a changed warning is reported", async () => {
    const path = join(root, "manifest.json");
    const data = JSON.parse(readFileSync(path, "utf8"));
    data.fixtures["derived/duplicate-key"].expected.errors = [{ code: "unique_violation" }];
    data.fixtures["3.12/broken-plain"].expected.errors =
      data.fixtures["3.12/broken-plain"].expected.errors.slice(1);
    data.fixtures["3.11/structure-only"].expected.warnings = [];
    data.fixtures["derived/dotfile"].expected.ignored = [];
    // Each code listed once while the reader reports two unresolved edges.
    data.fixtures["3.11/broken-plain"].expected.errors = [
      { code: "unresolved_edge" },
      { code: "reserved_collection_name" },
    ];
    writeFileSync(path, JSON.stringify(data));
    const errors = (await check(root)).errors.join("\n");
    expect(errors).toContain("derived/duplicate-key: errors");
    expect(errors).toContain("3.12/broken-plain: errors");
    expect(errors).toContain("3.11/structure-only: ignored");
    expect(errors).toContain("derived/dotfile: ignored");
    expect(errors).toContain("3.11/broken-plain: errors");
  });
});

describe("generator definitions", () => {
  test("every committed fixture comes from a recorded dump or derivation", () => {
    const recorded: Record<string, unknown> = {};
    for (const [version, dumpsOf] of Object.entries(DUMPS)) {
      for (const [variant, dataset, options, expectation] of dumpsOf) {
        recorded[`${version}/${variant}`] = {
          source: version,
          dataset,
          arangodump_options: options,
          expected: expectation,
        };
      }
    }
    for (const [variant, source, , description, expectation] of DERIVED) {
      const origin = recorded[source] as { source: string; dataset: string };
      recorded[`derived/${variant}`] = {
        source: origin.source,
        dataset: origin.dataset,
        derived_from: source,
        mutation: description,
        expected: expectation,
      };
    }
    expect(Object.keys(recorded)).toEqual(Object.keys(manifest.fixtures));
    for (const [key, entry] of Object.entries(manifest.fixtures) as [
      string,
      Record<string, unknown>,
    ][]) {
      const { observed: _o, files: _f, ...rest } = entry;
      expect(rest).toEqual(recorded[key] as Record<string, unknown>);
    }
    expect(Object.keys(VERSIONS)).toEqual(Object.keys(manifest.sources));
    for (const [version, image] of Object.entries(VERSIONS))
      expect(manifest.sources[version].image).toBe(image);
  });

  test("the expected files are the dataset oracle, byte for byte", () => {
    for (const [name, dataset] of Object.entries(DATASETS)) {
      expect(`${dumps(expected(dataset), { indent: 2 })}\n`).toBe(
        readFileSync(join(FIXTURES, "expected", `${name}.json`), "utf8"),
      );
    }
  });

  test("each derivation applied to its source reproduces the committed files", () => {
    for (const [variant, source, mutate] of DERIVED) {
      const target = join(folder(), variant);
      cpSync(join(FIXTURES, source), target, { recursive: true });
      mutate(target);
      const recorded = manifest.fixtures[`derived/${variant}`];
      const files = listFiles(target);
      expect(files).toEqual(recorded.files);
      expect(observations(target)).toEqual(recorded.observed);
    }
  });

  test("file records follow the manifest for every fixture, nested folders included", () => {
    for (const [key, entry] of Object.entries(manifest.fixtures) as [
      string,
      { files: ReturnType<typeof listFiles> },
    ][]) {
      expect(listFiles(join(FIXTURES, key))).toEqual(entry.files);
    }
  });

  test("file records sort by path component, as Python sorts paths", () => {
    const dir = folder();
    mkdirSync(join(dir, "a"));
    mkdirSync(join(dir, "a-c"));
    for (const path of ["a.b", "a/b", "a-c/d", "a/c"]) writeFileSync(join(dir, path), path);
    expect(listFiles(dir).map((f) => f.path)).toEqual(["a/b", "a/c", "a-c/d", "a.b"]);
  });

  test("observations read the dump metadata or mark it unreadable", () => {
    const dir = folder();
    expect(observations(dir)).toEqual({});
    writeFileSync(join(dir, "dump.json"), Buffer.from([0xff, 0xfe, 0x00]));
    expect(observations(dir)).toEqual({ dump_json: "unreadable" });
    writeFileSync(join(dir, "dump.json"), '{"database":"shop","useEnvelope":false}');
    expect(observations(dir)).toEqual({ database: "shop", useEnvelope: false, useVPack: null });
  });
});

test("structure collection types are numbers, including for edge collections", async () => {
  for (const [name, type] of [
    ["customers", 2],
    ["empty_edges", 3],
  ] as const) {
    const dump = copy("3.12/shop-plain");
    const path = dump.file(name, "structure");
    const structure = JSON.parse(readFileSync(path, "utf8"));
    for (const value of [String(type), [type], type]) {
      structure.parameters.type = value;
      writeFileSync(path, JSON.stringify(structure));
      const report = await read(dump.dump);
      if (value === type) expect(report.status).toBe("accepted");
      else expect(report.errors[0]?.code).toBe("corrupt_structure_file");
    }
  }
});
test("a unique index needs fields even on an empty collection", async () => {
  for (const name of ["customers", "empty_docs"]) {
    const dump = copy("3.12/shop-plain");
    const path = dump.file(name, "structure");
    const structure = JSON.parse(readFileSync(path, "utf8"));
    for (const fields of [[], null, "", [" "], ["email", ""], ["\u0085"]]) {
      structure.indexes = [{ type: "persistent", unique: true, fields }];
      writeFileSync(path, JSON.stringify(structure));
      const report = await read(dump.dump);
      expect(report.errors[0]?.code).toBe("corrupt_structure_file");
    }
  }
});

const metadataCases = JSON.parse(
  readFileSync(join(ROOT, "crates/cognigraph-cli/tests/dump_metadata.json"), "utf8"),
) as Array<{
  collection: string;
  row?: Record<string, unknown>;
  field?: string;
  second?: string[];
  name?: string | null;
  sparse?: boolean;
  omitId?: boolean;
  error?: string;
}>;
for (const sample of metadataCases) {
  test(`dump metadata ${JSON.stringify(sample)}`, async () => {
    const dump = copy("3.12/shop-plain");
    const { collection, field, name, sparse, omitId, row } = sample;
    if (field) {
      const file = dump.file(collection, "structure");
      const structure = JSON.parse(readFileSync(file, "utf8"));
      structure.indexes = [
        { type: "persistent", unique: true, fields: [field], name, sparse: sparse ?? false },
      ];
      if (sample.second)
        structure.indexes.push({ type: "persistent", unique: true, fields: sample.second });
      writeFileSync(file, JSON.stringify(structure));
    }
    if (row || omitId)
      dump.write(
        collection,
        dump.lines(collection).map((line) => {
          const doc = { ...JSON.parse(line), ...row };
          if (omitId) delete doc._id;
          return JSON.stringify(doc);
        }),
      );
    const report = await read(dump.dump);
    expect(report.errors[0]?.code).toBe(sample.error);
    expect(report.status).toBe(sample.error ? "rejected" : "accepted");
  });
}

// Shared with the CLI. Arrays hold one data file's lines, objects the structures.
const collections = JSON.parse(
  readFileSync(join(ROOT, "crates/cognigraph-cli/tests/dump_collections.json"), "utf8"),
) as Array<{
  case: string;
  files: Record<string, object | { _key: string }[]>;
  dropped?: number;
  errors?: { code: string; collection?: string; file?: string; key?: string; line?: number }[];
}>;
for (const sample of collections) {
  test(`dump collections ${sample.case}`, async () => {
    const dir = folder();
    writeFileSync(join(dir, "dump.json"), "{}");
    const rows = new Map<string, object>();
    for (const [file, input] of Object.entries(sample.files)) {
      if (Array.isArray(input)) {
        for (const row of input) rows.set(row._key, row);
        writeFileSync(join(dir, file), input.map((row) => JSON.stringify(row)).join("\n"));
      } else writeFileSync(join(dir, file), JSON.stringify(input));
    }
    const report = await read(dir);
    expect(report.errors).toEqual(sample.errors ?? []);
    if (sample.dropped !== undefined) expect(report.dropped._rev).toBe(sample.dropped);
    expect(report.status).toBe(sample.errors ? "rejected" : "accepted");
    if (!sample.errors)
      expect(report.collections.items?.documents).toEqual(Object.fromEntries(rows));
  });
}
