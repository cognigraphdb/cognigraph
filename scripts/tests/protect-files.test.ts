// The agent edit hook (.claude/hooks/protect-files.sh), run as Claude Code runs
// it: the tool call as JSON on stdin, exit 2 with "Blocked: …" on stderr to
// refuse, exit 0 and no output to allow. Paths are checked as written and as
// resolved; the target's content is never read.
import { afterAll, beforeAll, describe, expect, setDefaultTimeout, test } from "bun:test";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir, userInfo } from "node:os";
import { join, resolve } from "node:path";
import { expandHome } from "../../.claude/hooks/protect-files";

setDefaultTimeout(60_000);

const ROOT = resolve(import.meta.dir, "../..");
const HOOK = join(ROOT, ".claude/hooks/protect-files.sh");
const PROTECTED =
  "Blocked: Target is protected; do not edit environment, secrets or Git metadata directly\n";
const NO_PATH = "Blocked: Edit hook requires a non-empty file_path\n";

type Env = Record<string, string | undefined>;

function hook(input: string | Uint8Array, options: { cwd?: string; env?: Env } = {}) {
  const env: Env = { ...process.env, CLAUDE_PROJECT_DIR: undefined, ...options.env };
  for (const [key, value] of Object.entries(env)) if (value === undefined) delete env[key];
  const result = Bun.spawnSync(["bash", HOOK], {
    stdin: typeof input === "string" ? Buffer.from(input) : input,
    cwd: options.cwd ?? scratch,
    env: env as Record<string, string>,
  });
  return {
    code: result.exitCode,
    stdout: result.stdout.toString(),
    stderr: result.stderr.toString(),
  };
}

/** The payload Claude Code sends for an edit of `path`. */
const edit = (path: unknown, extra: Record<string, unknown> = {}) =>
  JSON.stringify({ ...extra, tool_input: { file_path: path } });

function expectAllowed(result: ReturnType<typeof hook>) {
  expect(result).toEqual({ code: 0, stdout: "", stderr: "" });
}

function expectBlocked(result: ReturnType<typeof hook>, stderr?: string) {
  expect(result.code).toBe(2);
  expect(result.stdout).toBe("");
  if (stderr === undefined) expect(result.stderr).toStartWith("Blocked: ");
  else expect(result.stderr).toBe(stderr);
}

let scratch = "";
let other = "";
let home = "";

beforeAll(() => {
  const base = realpathSync(mkdtempSync(join(tmpdir(), "protect-files-")));
  scratch = join(base, "project");
  other = join(base, "other");
  home = join(base, "home");
  for (const folder of [scratch, other, home]) mkdirSync(folder);
  writeFileSync(join(scratch, ".env"), "SECRET=1\n");
  mkdirSync(join(scratch, "secrets"));
  mkdirSync(join(scratch, ".git"));
  symlinkSync(join(scratch, ".env"), join(scratch, "alias"));
  symlinkSync(join(scratch, "secrets"), join(scratch, "secret-alias"));
  symlinkSync(join(scratch, ".env"), join(home, "alias"));
  mkdirSync(join(scratch, "upper"));
  writeFileSync(join(scratch, "upper", ".ENV"), "SECRET=1\n");
  symlinkSync(join(scratch, "upper", ".ENV"), join(scratch, "upper-alias"));
});

afterAll(() => {
  if (scratch) rmSync(resolve(scratch, ".."), { recursive: true, force: true });
});

describe("paths", () => {
  test("the Python hook's cases", () => {
    const cases: Record<string, number> = {
      ".env": 2,
      ".env.local": 2,
      ".git": 2,
      ".git/config": 2,
      "secrets/token": 2,
      "secrets/.env.example": 2,
      alias: 2,
      "secret-alias/.env.example": 2,
      "docs/../.env": 2,
      ".env.example": 0,
      "ui/.env.example": 0,
      "docs/normal.md": 0,
    };
    for (const [path, expected] of Object.entries(cases)) {
      const result = hook(edit(path), { env: { CLAUDE_PROJECT_DIR: undefined } });
      expect([path, result.code]).toEqual([path, expected]);
      expect(result.stderr).toBe(expected ? PROTECTED : "");
    }
  });

  test("only exact names are protected", () => {
    for (const path of [
      ".envrc",
      ".env-local",
      "env",
      ".environment",
      "x.env",
      "secrets.txt",
      "my-secrets/x",
      ".gitignore",
      ".github/workflows/ci.yml",
      ".git-blame-ignore-revs",
      "git/config",
    ]) {
      expectAllowed(hook(edit(path)));
    }
    for (const path of [
      "a/b/.env",
      "a/.env.production/x",
      ".env.example/x",
      ".env.example/.env.example",
      ".env./x",
      ".env.",
      "deep/secrets/x/y",
      "x/.git",
      "x/.git/HEAD",
    ]) {
      expectBlocked(hook(edit(path)), PROTECTED);
    }
  });

  test("names are compared with case ignored, everywhere", () => {
    // On a case-insensitive file system (the macOS default) these name the
    // protected files; the rule is the same on every file system. The long s
    // (U+017F) and the Kelvin sign (U+212A) fold to s and k as case folding does.
    for (const path of [
      ".ENV",
      ".Env.local",
      "SECRETS/x",
      ".GIT/config",
      "x/.Git",
      "\u017fecrets/x",
      ".ENV.EXAMPLE/x",
      ".env.Example.bak",
    ]) {
      expectBlocked(hook(edit(path)), PROTECTED);
    }
    for (const path of [".ENV.EXAMPLE", "ui/.Env.Example", ".ENVRC", "SECRETS.txt", ".GITIGNORE"]) {
      expectAllowed(hook(edit(path)));
    }
  });

  test("a protected name in any case blocks through a symlink", () => {
    expectBlocked(hook(edit("upper-alias")), PROTECTED);
  });

  test("absolute paths ignore the working folder", () => {
    expectBlocked(hook(edit(join(other, ".env")), { cwd: scratch }), PROTECTED);
    expectAllowed(hook(edit(join(other, "alias")), { cwd: scratch }));
    expectBlocked(hook(edit(join(scratch, "alias")), { cwd: other }), PROTECTED);
    expectBlocked(hook(edit("//.env")), PROTECTED);
    expectBlocked(hook(edit(`${scratch}/./docs/.././/alias`)), PROTECTED);
  });

  test("symlinks are followed, even dangling and through folders", () => {
    const links = join(scratch, "links");
    mkdirSync(links);
    symlinkSync("../alias", join(links, "chain"));
    symlinkSync("../.git", join(links, "gitdir"));
    symlinkSync(".env", join(links, "dangling"));
    symlinkSync("loop-b", join(links, "loop-a"));
    symlinkSync("loop-a", join(links, "loop-b"));
    symlinkSync("..", join(links, "up"));
    symlinkSync("plain", join(links, "to-plain"));
    expectBlocked(hook(edit("links/chain")), PROTECTED);
    expectBlocked(hook(edit("links/gitdir/config")), PROTECTED);
    expectBlocked(hook(edit("links/dangling")), PROTECTED);
    expectBlocked(hook(edit("links/up/alias")), PROTECTED);
    expectBlocked(hook(edit("links/up/links/up/secrets")), PROTECTED);
    expectAllowed(hook(edit("links/loop-a")));
    expectAllowed(hook(edit("links/loop-a/x")));
    expectAllowed(hook(edit("links/to-plain")));
    expectAllowed(hook(edit("links/missing/../x")));
  });

  test("a protected part removed by .. still blocks", () => {
    expectBlocked(hook(edit(".git/..")), PROTECTED);
    expectBlocked(hook(edit("secrets/../x")), PROTECTED);
    expectBlocked(hook(edit(`${scratch}/.env.local/../x`)), PROTECTED);
  });

  test("a path through a file or a missing folder is checked as written", () => {
    expectAllowed(hook(edit("alias-free/x/y")));
    writeFileSync(join(scratch, "file.txt"), "");
    expectAllowed(hook(edit("file.txt/x")));
    expectBlocked(hook(edit("file.txt/.env")), PROTECTED);
  });
});

describe("relative paths", () => {
  test("resolve against the payload's cwd first", () => {
    expectAllowed(hook(edit("alias", { cwd: other }), { cwd: scratch }));
    expectBlocked(hook(edit("alias", { cwd: scratch }), { cwd: other }), PROTECTED);
    expectBlocked(hook(edit("alias", { cwd: home }), { cwd: other }), PROTECTED);
  });

  test("then CLAUDE_PROJECT_DIR, then the hook's own folder", () => {
    expectBlocked(
      hook(edit("alias"), { cwd: other, env: { CLAUDE_PROJECT_DIR: scratch } }),
      PROTECTED,
    );
    expectAllowed(hook(edit("alias"), { cwd: scratch, env: { CLAUDE_PROJECT_DIR: other } }));
    expectBlocked(
      hook(edit("alias"), { cwd: scratch, env: { CLAUDE_PROJECT_DIR: "" } }),
      PROTECTED,
    );
    expectAllowed(hook(edit("alias"), { cwd: other, env: { CLAUDE_PROJECT_DIR: "" } }));
  });

  test("an empty or false cwd falls back; any other non-text cwd blocks", () => {
    for (const cwd of ["", null, 0, 0.0, false, [], {}]) {
      expectBlocked(
        hook(edit("alias", { cwd }), { cwd: other, env: { CLAUDE_PROJECT_DIR: scratch } }),
        PROTECTED,
      );
      expectAllowed(
        hook(edit("alias", { cwd }), { cwd: scratch, env: { CLAUDE_PROJECT_DIR: other } }),
      );
    }
    for (const cwd of [5, true, [other], { a: 1 }, -0.5]) {
      expectBlocked(hook(edit("x", { cwd })));
    }
    expectBlocked(hook(`{"cwd":NaN,"tool_input":{"file_path":"x"}}`));
    expectBlocked(hook(`{"cwd":-Infinity,"tool_input":{"file_path":"x"}}`));
  });

  test("a relative cwd resolves against the hook's own folder", () => {
    expectBlocked(
      hook(edit("alias", { cwd: "project" }), { cwd: resolve(scratch, "..") }),
      PROTECTED,
    );
    expectAllowed(hook(edit("alias", { cwd: "other" }), { cwd: resolve(scratch, "..") }));
  });

  test("the cwd is not checked when the path is absolute", () => {
    expectAllowed(hook(edit(join(other, "x"), { cwd: 5 })));
    expectAllowed(hook(edit(join(other, "x"), { cwd: "a\u0000b" })));
  });
});

describe("home folders", () => {
  test("~ is the HOME folder", () => {
    expectBlocked(hook(edit("~/alias"), { cwd: other, env: { HOME: home } }), PROTECTED);
    expectAllowed(hook(edit("~/x"), { cwd: other, env: { HOME: home } }));
    expectBlocked(hook(edit("~"), { env: { HOME: join(home, "alias") } }), PROTECTED);
    expectBlocked(hook(edit("~"), { env: { HOME: `${join(home, "alias")}///` } }), PROTECTED);
  });

  test("an empty HOME is the root folder", () => {
    expectAllowed(hook(edit("~/x"), { env: { HOME: "" } }));
    expectBlocked(hook(edit("~/.env"), { env: { HOME: "" } }), PROTECTED);
    expectBlocked(hook(edit(`~${scratch}/alias`), { cwd: other, env: { HOME: "" } }), PROTECTED);
    expectBlocked(hook(edit(`~${scratch}/alias`), { cwd: other, env: { HOME: "/" } }), PROTECTED);
  });

  test("without HOME, the account's home folder", () => {
    expectAllowed(hook(edit("~/x"), { env: { HOME: undefined } }));
    expectBlocked(hook(edit("~/.git"), { env: { HOME: undefined } }), PROTECTED);
  });

  test("the account's home folder comes from the password database", () => {
    const saved = process.env.HOME;
    delete process.env.HOME;
    try {
      expect(expandHome("~")).toBe(userInfo().homedir);
    } finally {
      process.env.HOME = saved;
    }
    expect(expandHome(`~${userInfo().username}`)).toBe(userInfo().homedir);
    expect(["/var/root", "/root"]).toContain(expandHome("~root"));
    expect(expandHome("~no-such-account-x9")).toBe("~no-such-account-x9");
    expect(() => expandHome("~ro\u0000ot")).toThrow();
  });

  test("~user is that account's home folder; an unknown account blocks", () => {
    expectAllowed(hook(edit("~root/x")));
    expectBlocked(hook(edit("~root/.env")), PROTECTED);
    expectBlocked(hook(edit("~no-such-account-x9/x")));
  });

  test("only a leading ~ expands, after . parts are dropped", () => {
    expectBlocked(hook(edit("./~/alias"), { cwd: other, env: { HOME: home } }), PROTECTED);
    expectBlocked(hook(edit(".//./~/alias"), { cwd: other, env: { HOME: home } }), PROTECTED);
    expectAllowed(hook(edit("a/~/alias"), { cwd: other, env: { HOME: home } }));
    expectAllowed(hook(edit("/~/alias"), { cwd: other, env: { HOME: home } }));
    // The first part is expanded before .. is applied: an unknown account blocks.
    expectBlocked(hook(edit("~no-such-account-x9/../alias"), { cwd: other }));
  });

  test("a ~ cwd is not expanded", () => {
    expectAllowed(hook(edit("alias", { cwd: "~" }), { cwd: other, env: { HOME: scratch } }));
    mkdirSync(join(other, "~"));
    symlinkSync(join(scratch, ".env"), join(other, "~", "alias"));
    expectBlocked(
      hook(edit("alias", { cwd: "~" }), { cwd: other, env: { HOME: home } }),
      PROTECTED,
    );
  });
});

describe("payloads", () => {
  test("a missing, empty or non-text file_path blocks with its message", () => {
    for (const payload of [
      "{}",
      '{"tool_input":{}}',
      '{"tool_input":{"file_path":null}}',
      '{"tool_input":{"file_path":""}}',
      '{"tool_input":{"file_path":5}}',
      '{"tool_input":{"file_path":["x"]}}',
      '{"tool_input":{"file_path":{"a":1}}}',
      '{"tool_input":{"file_path":true}}',
      '{"tool_input":{"path":"x"}}',
    ]) {
      expectBlocked(hook(payload), NO_PATH);
    }
  });

  test("input that is not an object of objects blocks with its own error", () => {
    for (const payload of [
      "",
      "{",
      "null",
      "[]",
      '"x"',
      "5",
      '{"tool_input":null}',
      '{"tool_input":[]}',
      '{"tool_input":"x"}',
      '{"tool_input":5}',
      `${edit("x")} 1`,
      `${edit("x")}x`,
      "{'tool_input': {}}",
    ]) {
      const result = hook(payload);
      expectBlocked(result);
      expect([payload, result.stderr]).not.toEqual([payload, NO_PATH]);
    }
  });

  test("JSON is read as Python reads it", () => {
    expectAllowed(hook(`{"n":NaN,"m":Infinity,"o":-Infinity,"tool_input":{"file_path":"x"}}`));
    expectAllowed(hook(` \t\r\n${edit("x")} \t\r\n`));
    expectAllowed(hook(`{"s":"NaN [{","tool_input":{"file_path":"x"}}`));
    expectAllowed(hook(`{"s":"\\" NaN [{\\\\","tool_input":{"file_path":"x"}}`));
    expectAllowed(hook(`{"s":"${"[".repeat(10_000)}","tool_input":{"file_path":"x"}}`));
    expectAllowed(hook(`{"s":"\\" ${"[".repeat(10_000)}","tool_input":{"file_path":"x"}}`));
    expectBlocked(hook(`{"n":nan,"tool_input":{"file_path":"x"}}`));
    expectBlocked(hook(`{"n":-NaN,"tool_input":{"file_path":"x"}}`));
    expectBlocked(hook(`\ufeff${edit("x")}`));
    expectBlocked(hook(`${edit("x")}\u00a0`));
    expectBlocked(hook(`{"tool_input":{"file_path":"a\tb"}}`));
  });

  test("the last of repeated keys wins", () => {
    expectAllowed(hook('{"tool_input":{"file_path":".env"},"tool_input":{"file_path":"x"}}'));
    expectBlocked(
      hook('{"tool_input":{"file_path":"x"},"tool_input":{"file_path":".env"}}'),
      PROTECTED,
    );
    expectBlocked(hook('{"tool_input":{"file_path":"x","file_path":".git"}}'), PROTECTED);
  });

  test("nesting deeper than CPython 3.13 reads blocks", () => {
    const nested = (depth: number) =>
      `{"a":${"[".repeat(depth - 1)}${"]".repeat(depth - 1)},"tool_input":{"file_path":"x"}}`;
    expectAllowed(hook(nested(9998)));
    expectBlocked(hook(nested(9999)));
    const objects = (depth: number) =>
      `${'{"a":'.repeat(depth - 1)}${edit("x")}${"}".repeat(depth - 1)}`;
    expectBlocked(hook(objects(9999)));
  });

  test("escaped text in names", () => {
    expectAllowed(hook(edit("caf\u00e9/\u{1f600}.md")));
    expectBlocked(hook(edit(".\u0065nv")), PROTECTED);
    expectBlocked(hook('{"tool_input":{"file_path":".\\u0065nv"}}'), PROTECTED);
    expectBlocked(hook('{"tool_input":{"file_path":"a\\u0000b"}}'));
    expectBlocked(hook('{"tool_input":{"file_path":"rel"},"cwd":"a\\u0000"}'));
    expectBlocked(hook('{"tool_input":{"file_path":"\\ud800"}}'));
    expectBlocked(hook('{"tool_input":{"file_path":"\\udfff/x"}}'));
  });

  test("a lone surrogate standing for a raw byte blocks", () => {
    // Deliberate difference: Python looked U+DC80–U+DCFF up as raw bytes.
    expectBlocked(hook('{"tool_input":{"file_path":"\\udc80"}}'));
  });

  test("input that is not UTF-8 blocks", () => {
    // Deliberate difference: Python in its UTF-8 mode (a C locale) read the
    // byte as a raw file name byte.
    expectBlocked(
      hook(
        new Uint8Array([
          ...Buffer.from('{"tool_input":{"file_path":"'),
          0xff,
          ...Buffer.from('"}}'),
        ]),
      ),
    );
    expectBlocked(hook(new Uint8Array([0xff])));
  });

  test("a protected path blocks even when the rest of the payload is odd", () => {
    // The cwd is joined first, so a bad one blocks with its own error.
    expectBlocked(hook(edit(".env", { cwd: 5 })));
    expectBlocked(hook(edit(join(other, ".env"), { cwd: 5 })), PROTECTED);
    expectBlocked(hook(edit("secrets/x", { cwd: "a\u0000b" })), PROTECTED);
  });
});
