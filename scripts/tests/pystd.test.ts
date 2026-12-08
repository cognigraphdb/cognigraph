// Python standard-library behaviour the documentation gates rely on: urlsplit,
// unquote, date.fromisoformat, repr, str.strip, Path.read_text, realpath and
// Path ordering. The fixture was produced by CPython 3.13 (see its keys).
import { afterEach, describe, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  comparePaths,
  glob,
  isoDate,
  isRelativeTo,
  PyError,
  pathName,
  pyInt,
  readText,
  realpath,
  repr,
  rglob,
  split,
  strip,
  suffix,
  unquote,
  urlsplit,
} from "../lib/pystd";

const cases = (await Bun.file(join(import.meta.dir, "fixtures/pystd/cases.json")).json()) as {
  urlsplit: [string, string[] | null][];
  unquote: [string, string][];
  isoDate: [string, boolean][];
  repr: [string, string][];
  strip: [string, string][];
  sortedPaths: string[];
};

describe("urlsplit", () => {
  test.each(cases.urlsplit)("%j", (url, expected) => {
    if (expected === null) {
      expect(() => urlsplit(url)).toThrow(PyError);
      return;
    }
    const result = urlsplit(url);
    expect([result.scheme, result.netloc, result.path, result.query, result.fragment]).toEqual(
      expected,
    );
  });

  test("an invalid netloc is a ValueError", () => {
    try {
      urlsplit("//[x");
      throw new Error("no error");
    } catch (error) {
      expect((error as PyError).type).toBe("ValueError");
    }
  });
});

describe("unquote", () => {
  test.each(cases.unquote)("%j", (text, expected) => {
    expect(unquote(text)).toBe(expected);
  });
});

describe("date.fromisoformat", () => {
  test.each(cases.isoDate)("%j", (text, expected) => {
    expect(isoDate(text)).toBe(expected);
  });

  test("a lone surrogate is refused, as UTF-8 encoding fails in Python", () => {
    expect(isoDate("2026-01-\ud800")).toBe(false);
  });
});

describe("repr", () => {
  test.each(cases.repr)("%j", (text, expected) => {
    expect(repr(text)).toBe(expected);
  });

  test("a lone surrogate is escaped", () => {
    expect(repr("a\udc80")).toBe("'a\\udc80'");
  });
});

describe("str.strip", () => {
  test.each(cases.strip)("%j", (text, expected) => {
    expect(strip(text)).toBe(expected);
  });

  test("only whitespace strips to nothing", () => {
    expect(strip(" \t\n　")).toBe("");
  });
});

describe("Path ordering", () => {
  test("parts compare by code point, so a folder sorts before a sibling with a longer name", () => {
    const shuffled = [...cases.sortedPaths].reverse();
    expect(shuffled.sort(comparePaths)).toEqual(cases.sortedPaths);
  });
});

describe("Path.suffix", () => {
  test.each([
    ["/a/b.md", ".md"],
    ["/a/.md", ""],
    ["/a/b.", ""],
    ["/a/b.tar.gz", ".gz"],
    ["/a.d/b", ""],
    ["/", ""],
    ["b.MD", ".MD"],
  ])("%j", (path, expected) => {
    expect(suffix(path)).toBe(expected);
  });
});

describe("Path.is_relative_to", () => {
  test.each([
    ["/a/docs", "/a/docs", true],
    ["/a/docs/x.md", "/a/docs", true],
    ["/a/docs-x/y.md", "/a/docs", false],
    ["/a/docsx", "/a/docs", false],
    ["/a", "/a/docs", false],
    ["/a/docs/", "/a/docs", true],
    ["/a//docs/./x", "/a/docs", true],
    ["/a/docs/../x", "/a/docs", true],
    ["/anything", "/", true],
  ] as [string, string, boolean][])("%j under %j", (path, base, expected) => {
    expect(isRelativeTo(path, base)).toBe(expected);
  });
});

let temp: string | undefined;
afterEach(() => {
  if (temp) rmSync(temp, { recursive: true, force: true });
  temp = undefined;
});
const scratch = () => {
  temp = realpathSync(mkdtempSync(join(tmpdir(), "pystd-")));
  return temp;
};

describe("realpath", () => {
  test("missing parts are kept and parent steps apply to what is resolved so far", () => {
    const root = scratch();
    mkdirSync(join(root, "real/deep"), { recursive: true });
    symlinkSync(join(root, "real/deep"), join(root, "link"));
    expect(realpath(`${root}/link/../x.md`)).toBe(`${root}/real/x.md`);
    expect(realpath(`${root}/missing/../y.md`)).toBe(`${root}/y.md`);
    expect(realpath(`${root}//real/./deep/`)).toBe(`${root}/real/deep`);
    expect(realpath(`${root}/real/deep/../../../..`)).toBe(
      root.split("/").slice(0, -2).join("/") || "/",
    );
    expect(realpath("/..")).toBe("/");
  });

  test("relative link targets resolve from the link's folder", () => {
    const root = scratch();
    mkdirSync(join(root, "a/b"), { recursive: true });
    symlinkSync("../target.md", join(root, "a/b/rel.md"));
    expect(realpath(`${root}/a/b/rel.md`)).toBe(`${root}/a/target.md`);
  });

  test("a link chain and a loop end without an error", () => {
    const root = scratch();
    symlinkSync(join(root, "two"), join(root, "one"));
    symlinkSync(join(root, "three"), join(root, "two"));
    expect(realpath(`${root}/one/x`)).toBe(`${root}/three/x`);
    symlinkSync(join(root, "loop-b"), join(root, "loop-a"));
    symlinkSync(join(root, "loop-a"), join(root, "loop-b"));
    expect(realpath(`${root}/loop-a/x`)).toBe(`${root}/loop-a/x`);
  });

  test("a path through a file is kept as written", () => {
    const root = scratch();
    writeFileSync(join(root, "file.md"), "x");
    expect(realpath(`${root}/file.md/inner`)).toBe(`${root}/file.md/inner`);
  });

  test("a relative path starts at the working directory", () => {
    expect(realpath("x/../y")).toBe(join(realpathSync(process.cwd()), "y"));
  });
});

describe("Path.read_text", () => {
  test("universal newlines, a kept byte-order mark and strict UTF-8", () => {
    const root = scratch();
    writeFileSync(join(root, "a.md"), "﻿one\r\ntwo\rthree\n");
    expect(readText(join(root, "a.md"))).toBe("﻿one\ntwo\nthree\n");
    writeFileSync(join(root, "bad.md"), Buffer.from([0x61, 0xff]));
    try {
      readText(join(root, "bad.md"));
      throw new Error("no error");
    } catch (error) {
      expect((error as PyError).type).toBe("UnicodeDecodeError");
    }
  });

  test("a missing file raises the system error", () => {
    const root = scratch();
    expect(() => readText(join(root, "none.md"))).toThrow(/ENOENT/);
  });
});

describe("glob", () => {
  const tree = () => {
    const root = scratch();
    for (const name of [
      "a.md",
      ".hidden.md",
      ".md",
      "b.MD",
      "c.txt",
      "decision_.md",
      "decision_x.md",
    ])
      writeFileSync(join(root, name), "");
    mkdirSync(join(root, "dir.md"));
    mkdirSync(join(root, "sub/.git"), { recursive: true });
    writeFileSync(join(root, "sub/d.md"), "");
    writeFileSync(join(root, "sub/.git/e.md"), "");
    mkdirSync(join(root, "elsewhere"));
    writeFileSync(join(root, "elsewhere/f.md"), "");
    symlinkSync(join(root, "elsewhere"), join(root, "linked"));
    symlinkSync(join(root, "elsewhere/f.md"), join(root, "sub/file-link.md"));
    return root;
  };
  const names = (root: string, paths: string[]) =>
    paths.map((p) => p.slice(root.length + 1)).sort();

  test("one folder: files and folders whose name matches, hidden ones included, case-sensitive", () => {
    const root = tree();
    expect(names(root, glob(root, ".md"))).toEqual([
      ".hidden.md",
      ".md",
      "a.md",
      "decision_.md",
      "decision_x.md",
      "dir.md",
    ]);
    expect(names(root, glob(root, ".md", "decision_"))).toEqual(["decision_.md", "decision_x.md"]);
  });

  test("recursive: linked folders are not entered, linked files are listed", () => {
    const root = tree();
    expect(names(root, rglob(root, ".md"))).toEqual([
      ".hidden.md",
      ".md",
      "a.md",
      "decision_.md",
      "decision_x.md",
      "dir.md",
      "elsewhere/f.md",
      "sub/.git/e.md",
      "sub/d.md",
      "sub/file-link.md",
    ]);
  });

  test("a missing folder lists nothing", () => {
    const root = scratch();
    expect(rglob(join(root, "none"), ".md")).toEqual([]);
    expect(glob(join(root, "none"), ".md")).toEqual([]);
  });
});

describe("pathJoin and errorName", () => {
  test("an absolute second path replaces the base, as pathlib joins", async () => {
    const { pathJoin } = await import("../lib/pystd");
    expect(pathJoin("/a/b", "c/d.md")).toBe("/a/b/c/d.md");
    expect(pathJoin("/a/b", "/etc/x.md")).toBe("/etc/x.md");
    expect(pathJoin("/a/b", "")).toBe("/a/b/");
  });

  test("errors map to Python type names", async () => {
    const { errorName } = await import("../lib/pystd");
    const coded = (code: string) => Object.assign(new Error(code), { code });
    expect(errorName(new PyError("KeyError"))).toBe("KeyError");
    expect(errorName(new SyntaxError("x"))).toBe("JSONDecodeError");
    expect(errorName(coded("ENOENT"))).toBe("FileNotFoundError");
    expect(errorName(coded("EACCES"))).toBe("PermissionError");
    expect(errorName(coded("EPERM"))).toBe("PermissionError");
    expect(errorName(coded("EISDIR"))).toBe("IsADirectoryError");
    expect(errorName(coded("ENOTDIR"))).toBe("NotADirectoryError");
    expect(errorName(coded("ELOOP"))).toBe("OSError");
    expect(errorName(coded("ERR_INVALID_ARG_VALUE"))).toBeUndefined();
    expect(errorName(new TypeError("x"))).toBe("TypeError");
    expect(errorName(new Error("other"))).toBeUndefined();
  });
});

describe("int() of a decimal string", () => {
  test("any decimal digit counts, leading zeros included", () => {
    // Expected values from CPython: int() of each string.
    const cases: [string, number][] = [
      ["\u0661\u0662", 12],
      ["007", 7],
      ["\u{1D7D7}\u{1D7D8}", 90],
      ["\u0966\u096F", 9],
      ["\uA9D0\uA9D9", 9],
      ["0", 0],
      ["9007199254740991", 9007199254740991],
    ];
    for (const [text, value] of cases) expect([text, pyInt(text)]).toEqual([text, value]);
  });

  test("past 2^53 the identifier cannot be kept exactly and is refused", () => {
    expect(() => pyInt("9007199254740992")).toThrow(PyError);
  });
});

describe("str.split() without a separator", () => {
  test("splits on runs of Python whitespace and drops empty parts", () => {
    expect(split(" a\u00a0b\x1c c\u2028")).toEqual(["a", "b", "c"]);
    expect(split("refs/heads/a\nrefs/remotes/origin/b\n")).toEqual([
      "refs/heads/a",
      "refs/remotes/origin/b",
    ]);
    expect(split("")).toEqual([]);
    expect(split(" \n ")).toEqual([]);
  });
});

describe("PurePath.name", () => {
  test.each([
    ["issues/CG-1.md", "CG-1.md"],
    ['"issues/d\\303/CG-1.md"', 'CG-1.md"'],
    ["a/.", "a"],
    ["", ""],
    ["/", ""],
    ["..", ".."],
    ["a//b/", "b"],
  ])("%j", (path, name) => {
    expect(pathName(path)).toBe(name);
  });
});
