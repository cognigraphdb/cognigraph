// What the push gate shares with its exceptional modes, and the Python
// behaviour it keeps: version order, int(), base64, JSON and TOML as Python
// read them, the Cargo.lock check, subprocess errors and OSError texts.
import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  b64decode,
  bytesEqual,
  compareVersions,
  loadsBytes,
  loadsToml,
  lockMatches,
  pyIntText,
  VERSION,
} from "../lib/push-gate";
import { PyFloat } from "../lib/pyjson";
import { onPath, purePath } from "../lib/pystd";
import { CalledProcessError, output, returncode, run } from "../lib/subprocess";

let folder: string;
beforeEach(() => {
  folder = realpathSync(mkdtempSync(join(tmpdir(), "push-lib-")));
});
afterEach(() => rmSync(folder, { recursive: true, force: true }));

describe("versions", () => {
  test("tuples compare element by element, then by length", () => {
    expect(compareVersions([1, 0, 10], [1, 0, 9])).toBe(1);
    expect(compareVersions([1, 0, 9], [1, 0, 10])).toBe(-1);
    expect(compareVersions([2, 0, 0], [2, 0, 0])).toBe(0);
    expect(compareVersions([2, 0, 0, 1], [2, 0, 0])).toBeGreaterThan(0);
    expect(compareVersions([2, 0], [2, 0, 0])).toBeLessThan(0);
  });

  test("only stable versions without leading zeros match", () => {
    for (const ok of ["0.0.0", "1.2.3", "10.20.30"]) expect(VERSION.test(ok)).toBe(true);
    for (const bad of ["01.0.0", "1.0", "1.0.0-rc.1", "v1.0.0", "1.0.0\n", " 1.0.0", "1.0.0.0"]) {
      expect(VERSION.test(bad)).toBe(false);
    }
  });

  test("int() of a text takes whitespace, a sign, Unicode digits and single underscores", () => {
    expect(pyIntText(" 2_0 ")).toBe(20);
    expect(pyIntText("+7")).toBe(7);
    expect(pyIntText("-3")).toBe(-3);
    expect(pyIntText("٣")).toBe(3);
    expect(pyIntText(" 12　")).toBe(12);
    for (const bad of ["", "1__0", "_1", "1_", "1.0", "0x1", "- 1", "１e"]) {
      expect(() => pyIntText(bad)).toThrow(
        `invalid literal for int() with base 10: '${bad.replaceAll("\\", "\\\\")}'`,
      );
    }
  });
});

describe("base64", () => {
  const hex = (text: string) => Buffer.from(b64decode(text)).toString("hex");

  test("GitHub's line-broken content decodes; other junk is skipped", () => {
    expect(hex("QUJD\nREVG\n")).toBe(Buffer.from("ABCDEF").toString("hex"));
    expect(hex("Q*U J-D")).toBe(Buffer.from("ABC").toString("hex"));
    expect(hex("")).toBe("");
    expect(hex("====")).toBe("");
  });

  test("a pad does not end the data; the end needs enough pads", () => {
    expect(hex("QUI=")).toBe(Buffer.from("AB").toString("hex"));
    expect(hex("QUI=A")).toBe("414200");
    expect(hex("AA==AA==")).toBe("000000");
    expect(hex("AA=*=")).toBe("00");
    expect(() => b64decode("AA=")).toThrow("Incorrect padding");
    expect(() => b64decode("QUI=QUJD")).toThrow("Incorrect padding");
    expect(() => b64decode("AA==A")).toThrow("Incorrect padding");
  });

  test("one character over a group is its own error, counting the data", () => {
    expect(() => b64decode("A")).toThrow(
      "Invalid base64-encoded string: number of data characters (1) cannot be 1 more than a multiple of 4",
    );
    expect(() => b64decode("AAAA=A")).toThrow("number of data characters (5)");
    expect(() => b64decode("AAAAAAAAA")).toThrow("number of data characters (9)");
  });

  test("text outside ASCII is refused", () => {
    expect(() => b64decode("QUJDé")).toThrow(
      "string argument should contain only ASCII characters",
    );
  });

  test("every bit lands where it should", () => {
    const bytes = Uint8Array.from({ length: 256 }, (_, i) => i);
    expect(bytesEqual(b64decode(Buffer.from(bytes).toString("base64")), bytes)).toBe(true);
  });
});

describe("JSON and TOML", () => {
  test("json.loads(bytes) accepts one byte order mark and keeps floats apart", () => {
    const bom = Buffer.from([0xef, 0xbb, 0xbf]);
    expect(loadsBytes(Buffer.concat([bom, Buffer.from('{"a": 1}')]))).toEqual({ a: 1 });
    expect(loadsBytes(Buffer.from("1.0"))).toBeInstanceOf(PyFloat);
    expect(() => loadsBytes(Buffer.concat([bom, bom, Buffer.from("1")]))).toThrow();
    expect(() => loadsBytes(Buffer.from([0xff]))).toThrow();
  });

  test("tomllib refuses a leading byte order mark, which Bun's parser would take", () => {
    expect(() => loadsToml(`${String.fromCharCode(0xfeff)}a = 1`)).toThrow(
      "Invalid statement (at line 1, column 1)",
    );
    expect(loadsToml(`a = "${String.fromCharCode(0xfeff)}"`)).toEqual({
      a: String.fromCharCode(0xfeff),
    });
  });

  test("bytesEqual compares length and every byte", () => {
    expect(bytesEqual(Uint8Array.of(1, 2), Uint8Array.of(1, 2))).toBe(true);
    expect(bytesEqual(Uint8Array.of(1, 2), Uint8Array.of(1, 3))).toBe(false);
    expect(bytesEqual(Uint8Array.of(1), Uint8Array.of(1, 0))).toBe(false);
  });
});

describe("lockMatches", () => {
  const lock = (text: string) => writeFileSync(join(folder, "Cargo.lock"), text);
  const pkg = (name: string, version: string, source = "") =>
    `[[package]]\nname = "${name}"\nversion = "${version}"\n${source ? `source = "${source}"\n` : ""}\n`;

  test("every workspace package must carry the version", () => {
    lock(pkg("cognigraph-core", "1.0.1") + pkg("cognigraph-server", "1.0.1"));
    expect(lockMatches(folder, "1.0.1")).toBe(true);
    lock(pkg("cognigraph-core", "1.0.1") + pkg("cognigraph-server", "1.0.0"));
    expect(lockMatches(folder, "1.0.1")).toBe(false);
  });

  test("third-party and registry packages are not the workspace's", () => {
    lock(
      pkg("cognigraph-core", "1.0.1") +
        pkg("serde", "1.0.0") +
        pkg("cognigraph-client", "0.1.0", "registry+x"),
    );
    expect(lockMatches(folder, "1.0.1")).toBe(true);
  });

  test("a lock without workspace packages does not match", () => {
    lock(pkg("serde", "1.0.1"));
    expect(lockMatches(folder, "1.0.1")).toBe(false);
  });

  test("a package without a name is a KeyError; a missing lock is an OSError text", () => {
    lock('[[package]]\nversion = "1"\n');
    expect(() => lockMatches(folder, "1")).toThrow("'name'");
    rmSync(join(folder, "Cargo.lock"));
    expect(() => lockMatches(folder, "1")).toThrow(
      `[Errno 2] No such file or directory: '${folder}/Cargo.lock'`,
    );
  });
});

describe("paths and OS errors", () => {
  test("PurePosixPath drops repeated and trailing slashes and dot parts", () => {
    expect(purePath("")).toBe(".");
    expect(purePath("a//b/./c/")).toBe("a/b/c");
    expect(purePath("./x")).toBe("x");
    expect(purePath("//x")).toBe("//x");
    expect(purePath("///x")).toBe("/x");
    expect(purePath("a/../b")).toBe("a/../b");
  });

  test("a failing file system call reads as Python's OSError", () => {
    expect(() => onPath("p", () => require("node:fs").readFileSync(join(folder, "none")))).toThrow(
      "[Errno 2] No such file or directory: 'p'",
    );
    expect(() => onPath(folder, () => require("node:fs").readFileSync(folder))).toThrow(
      `[Errno 21] Is a directory: '${folder}'`,
    );
    expect(() =>
      onPath("q'x", () => require("node:fs").readFileSync(join(folder, "none"))),
    ).toThrow(`[Errno 2] No such file or directory: "q'x"`);
  });

  test("an error that is not a file system error passes through", () => {
    const error = new TypeError("other");
    expect(() =>
      onPath("p", () => {
        throw error;
      }),
    ).toThrow(error);
  });
});

describe("subprocess", () => {
  test("output decodes strictly, turns CRLF and CR into LF and strips", () => {
    expect(output(folder, ["printf", " a\\r\\nb\\rc\\r\\n "])).toBe("a\nb\nc");
    expect(() => output(folder, ["printf", "\\377"])).toThrow();
  });

  test("a failing command is CalledProcessError with Python's text", () => {
    expect(() => output(folder, ["sh", "-c", "exit 3"])).toThrow(
      "Command '['sh', '-c', 'exit 3']' returned non-zero exit status 3.",
    );
    expect(() => run(folder, ["false"])).toThrow(CalledProcessError);
  });

  test("a killed command died with its signal", () => {
    expect(() => run(folder, ["sh", "-c", "kill -TERM $$"])).toThrow(
      "Command '['sh', '-c', 'kill -TERM $$']' died with <Signals.SIGTERM: 15>.",
    );
    expect(returncode(folder, ["sh", "-c", "kill -TERM $$"])).toBe(-15);
  });

  test("returncode gives the status without raising", () => {
    expect(returncode(folder, ["sh", "-c", "exit 1"])).toBe(1);
    expect(returncode(folder, ["true"])).toBe(0);
  });

  test("children get the environment as it is now, not as it started", () => {
    const saved = process.env.PATH;
    process.env.PUSH_GATE_PROBE = "set";
    writeFileSync(join(folder, "probe"), "#!/bin/sh\necho found\n", { mode: 0o755 });
    process.env.PATH = `${folder}:${saved}`;
    try {
      expect(output(folder, ["sh", "-c", "echo $PUSH_GATE_PROBE"])).toBe("set");
      expect(output(folder, ["probe"])).toBe("found");
      delete process.env.PUSH_GATE_PROBE;
      expect(output(folder, ["sh", "-c", "echo x$PUSH_GATE_PROBE"])).toBe("x");
    } finally {
      process.env.PATH = saved;
      delete process.env.PUSH_GATE_PROBE;
    }
  });

  test("a variable removed after start does not reach the children", () => {
    const lib = join(import.meta.dir, "../lib/subprocess.ts");
    const child = Bun.spawnSync(
      [
        process.execPath,
        "-e",
        `import { output } from ${JSON.stringify(lib)};
delete process.env.COGNIGRAPH_HISTORY_REMOVAL_MANIFEST;
console.log(output(".", ["sh", "-c", "echo x$COGNIGRAPH_HISTORY_REMOVAL_MANIFEST"]));`,
      ],
      { cwd: folder, env: { ...process.env, COGNIGRAPH_HISTORY_REMOVAL_MANIFEST: "/m.json" } },
    );
    expect(child.stdout.toString()).toBe("x\n");
  });

  test("a missing program is Python's FileNotFoundError text", () => {
    expect(() => output(folder, ["no-such-program-x9"])).toThrow(
      "[Errno 2] No such file or directory: 'no-such-program-x9'",
    );
  });
});
