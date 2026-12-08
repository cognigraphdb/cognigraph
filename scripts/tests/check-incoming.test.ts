// The incoming check's command line, read and laid out as Python 3.13's
// argparse read and laid it out. The expected texts were taken from CPython
// 3.13 at the same terminal widths.
import { afterEach, describe, expect, test } from "bun:test";
import { join } from "node:path";
import { gate, HelpRequested, help, parseArgs, UsageError, usage } from "../check-incoming";

const saved = process.env.COLUMNS;
afterEach(() => {
  if (saved === undefined) delete process.env.COLUMNS;
  else process.env.COLUMNS = saved;
});
const at = (columns: string) => {
  process.env.COLUMNS = columns;
};
const P = "check-incoming.ts";

describe("parseArgs", () => {
  test("the defaults are a snapshot at target/ci/incoming.json", () => {
    expect(parseArgs([])).toEqual({
      mode: "snapshot",
      snapshot: join(gate.ROOT, "target/ci/incoming.json"),
    });
  });

  test("both options, separate or joined with =, and the last one wins", () => {
    expect(parseArgs(["--mode", "compare", "--snapshot", "a.json"])).toEqual({
      mode: "compare",
      snapshot: "a.json",
    });
    expect(parseArgs(["--mode=compare", "--snapshot=b.json", "--mode", "snapshot"])).toEqual({
      mode: "snapshot",
      snapshot: "b.json",
    });
  });

  test("an empty snapshot path is the current folder, as Path('') is", () => {
    expect(parseArgs(["--snapshot="]).snapshot).toBe(".");
    expect(parseArgs(["--snapshot", ""]).snapshot).toBe(".");
  });

  test("negative-number-like values are arguments, option-like ones are not", () => {
    expect(parseArgs(["--snapshot", "-1"]).snapshot).toBe("-1");
    expect(parseArgs(["--snapshot", "-x y"]).snapshot).toBe("-x y");
    expect(() => parseArgs(["--snapshot", "-x"])).toThrow(
      "argument --snapshot: expected one argument",
    );
    expect(() => parseArgs(["--snapshot", "--mode"])).toThrow(
      "argument --snapshot: expected one argument",
    );
  });

  test("errors carry argparse's texts", () => {
    const cases: [string[], string][] = [
      [["--bogus"], "unrecognized arguments: --bogus"],
      [["x", "--bogus"], "unrecognized arguments: x --bogus"],
      [["--mode"], "argument --mode: expected one argument"],
      [["--mode", "x"], "argument --mode: invalid choice: 'x' (choose from 'snapshot', 'compare')"],
      [
        ["--mode=it's"],
        `argument --mode: invalid choice: "it's" (choose from 'snapshot', 'compare')`,
      ],
      [["-h=1"], "argument -h/--help: ignored explicit argument '1'"],
      [["--help=1"], "argument -h/--help: ignored explicit argument '1'"],
      [["--help="], "argument -h/--help: ignored explicit argument ''"],
      [["--mode", "compare", "--", "y"], "unrecognized arguments: -- y"],
    ];
    for (const [argv, message] of cases) {
      expect(() => parseArgs(argv)).toThrow(UsageError);
      expect(() => parseArgs(argv)).toThrow(message);
    }
  });

  test("after -- every argument is a stray one, options and help included", () => {
    expect(() => parseArgs(["--", "--mode", "x"])).toThrow("unrecognized arguments: -- --mode x");
    expect(() => parseArgs(["--", "-h"])).toThrow("unrecognized arguments: -- -h");
    expect(() => parseArgs(["--mode", "compare", "--", "--snapshot", "x"])).toThrow(
      "unrecognized arguments: -- --snapshot x",
    );
  });

  test("-h with characters attached is help, unless = or a dash follows", () => {
    for (const argv of [["-hx"], ["-hh"], ["-h x"], ["-hx", "--mode", "z"]]) {
      expect(() => parseArgs(argv)).toThrow(HelpRequested);
    }
    expect(() => parseArgs(["-h-x"])).toThrow("argument -h/--help: ignored explicit argument '-x'");
    expect(() => parseArgs(["-h="])).toThrow("argument -h/--help: ignored explicit argument ''");
    expect(() => parseArgs(["--snapshot", "-h x"])).toThrow(
      "argument --snapshot: expected one argument",
    );
  });

  test("-- before = is ambiguous when it is reached", () => {
    expect(() => parseArgs(["--=x"])).toThrow(
      "ambiguous option: --=x could match --help, --mode, --snapshot",
    );
    expect(() => parseArgs(["-h", "--=x"])).toThrow(HelpRequested);
    expect(() => parseArgs(["--mode", "z", "--=x"])).toThrow("invalid choice: 'z'");
  });

  test("abbreviations are refused, as allow_abbrev would not be relied on", () => {
    expect(() => parseArgs(["--mo", "snapshot"])).toThrow("unrecognized arguments: --mo snapshot");
  });

  test("help wins wherever it appears before an error", () => {
    expect(() => parseArgs(["--mode", "compare", "-h", "--bogus"])).toThrow(HelpRequested);
    expect(() => parseArgs(["--help"])).toThrow(HelpRequested);
  });
});

describe("usage and help", () => {
  test("at 200 columns everything fits on one line", () => {
    at("200");
    expect(usage()).toBe(`usage: ${P} [-h] [--mode {snapshot,compare}] [--snapshot SNAPSHOT]\n`);
    expect(help()).toBe(
      `usage: ${P} [-h] [--mode {snapshot,compare}] [--snapshot SNAPSHOT]\n\n` +
        "Check incoming PRs before/after CI without merging or changing source files.\n\n" +
        "options:\n" +
        "  -h, --help            show this help message and exit\n" +
        "  --mode {snapshot,compare}\n" +
        "  --snapshot SNAPSHOT\n",
    );
  });

  test("at 80 columns the usage wraps under the program name", () => {
    at("80");
    expect(usage()).toBe(
      `usage: ${P} [-h] [--mode {snapshot,compare}]\n${" ".repeat(25)}[--snapshot SNAPSHOT]\n`,
    );
  });

  test("at 40 columns the description and help wrap too", () => {
    at("40");
    expect(help()).toBe(
      `usage: ${P} [-h]\n` +
        `${" ".repeat(25)}[--mode {snapshot,compare}]\n` +
        `${" ".repeat(25)}[--snapshot SNAPSHOT]\n\n` +
        "Check incoming PRs before/after CI\nwithout merging or changing source\nfiles.\n\n" +
        "options:\n" +
        "  -h, --help      show this help\n" +
        "                  message and exit\n" +
        "  --mode {snapshot,compare}\n" +
        "  --snapshot SNAPSHOT\n",
    );
  });

  test("at 20 columns the program name stands alone", () => {
    at("20");
    expect(help()).toBe(
      `usage: ${P}\n       [-h]\n       [--mode {snapshot,compare}]\n       [--snapshot SNAPSHOT]\n\n` +
        "Check incoming PRs\nbefore/after CI\nwithout merging or\nchanging source\nfiles.\n\n" +
        "options:\n  -h, --help\n    show this help\n    message and\n    exit\n" +
        "  --mode {snapshot,compare}\n  --snapshot SNAPSHOT\n",
    );
  });

  test("a COLUMNS that is not a positive number falls back", () => {
    at("abc");
    const fallback = usage();
    at("0");
    expect(usage()).toBe(fallback);
    at("50");
    const fifty = usage();
    at(" 50 ");
    expect(usage()).toBe(fifty);
    expect(fifty).not.toBe(fallback);
  });
});

describe("command", () => {
  const cli = (args: string[], columns = "80") =>
    Bun.spawnSync([process.execPath, join(import.meta.dir, "..", P), ...args], {
      env: { ...process.env, COLUMNS: columns },
      stdin: "ignore",
    });

  test("a usage error exits 2 with the usage and the error on stderr", () => {
    const result = cli(["--bogus"]);
    expect(result.exitCode).toBe(2);
    expect(result.stdout.toString()).toBe("");
    expect(result.stderr.toString()).toBe(
      `usage: ${P} [-h] [--mode {snapshot,compare}]\n${" ".repeat(25)}[--snapshot SNAPSHOT]\n` +
        `${P}: error: unrecognized arguments: --bogus\n`,
    );
  });

  test("help exits 0 on stdout", () => {
    const result = cli(["-h"], "200");
    expect(result.exitCode).toBe(0);
    expect(result.stderr.toString()).toBe("");
    expect(result.stdout.toString()).toStartWith(`usage: ${P} [-h]`);
  });
});
