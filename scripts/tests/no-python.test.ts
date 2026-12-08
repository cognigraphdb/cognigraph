// The repository carries no Python: no Python file, no Python interpreter
// line, and no workflow, hook, chart, skill or document that runs Python.
import { afterEach, describe, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { callsPython, check, isPythonFile, scansForCalls } from "../check-no-python";

let roots: string[] = [];
afterEach(() => {
  for (const root of roots) rmSync(root, { recursive: true, force: true });
  roots = [];
});

/** A Git repository holding `files`; `ignored` names go to .gitignore. */
function repo(files: Record<string, string>, ignored: string[] = []) {
  const root = mkdtempSync(join(tmpdir(), "cg-no-python-test-"));
  roots.push(root);
  Bun.spawnSync(["git", "init", "-q"], { cwd: root });
  const all = { ...files, ".gitignore": ignored.map((name) => `${name}\n`).join("") };
  for (const [path, text] of Object.entries(all)) {
    const full = join(root, path);
    mkdirSync(dirname(full), { recursive: true });
    writeFileSync(full, text);
  }
  return root;
}

describe("Python file names", () => {
  test("sources, compiled files, notebooks and packaging files are Python", () => {
    for (const name of [
      "a.py",
      "scripts/tool.py",
      "x/y.pyc",
      "x/y.pyo",
      "x/y.pyi",
      "x/y.pyw",
      "x/y.pyx",
      "x/y.pyd",
      "x/y.pxd",
      "n.ipynb",
      "pyproject.toml",
      "sub/setup.py",
      "setup.cfg",
      "Pipfile",
      "Pipfile.lock",
      "poetry.lock",
      "uv.lock",
      "requirements.txt",
      "requirements-dev.txt",
      "dev-requirements.txt",
      "tox.ini",
      ".python-version",
      "scripts/__pycache__/x.bin",
    ]) {
      expect([name, isPythonFile(name)]).toEqual([name, true]);
    }
  });

  test("names that only resemble Python are not", () => {
    for (const name of [
      "a.pyramid",
      "copy.rs",
      "spy.ts",
      "happy.md",
      "docs/python-free.md",
      "requirements.md",
      "notpyproject.toml",
      "my-tox.ini",
      "Cargo.toml",
      "x.py.md",
      "pycache/x",
    ]) {
      expect([name, isPythonFile(name)]).toEqual([name, false]);
    }
  });
});

describe("Python calls", () => {
  test("interpreters and installers called as commands are found", () => {
    for (const line of [
      "python3 scripts/x.py",
      "  - run: python -m unittest",
      "python3.13 -I x",
      "cmd: [python, x]",
      'exec "python3" "$@"',
      "RUN pip install x",
      "pip3 install -r r.txt",
      "pipx run x",
      "uvx ruff",
      "a && python3 b",
      "x | python - <<EOF",
      "$(python3 -c 1)",
      "`python3 x`",
      "uses: actions/setup-python@v5",
      "/usr/bin/python3 x",
      "/opt/homebrew/opt/python@3.13/bin/python3.13 -I x",
    ]) {
      expect([line, callsPython(line)]).toEqual([line, true]);
    }
  });

  test("prose, images and look-alikes are not calls", () => {
    for (const line of [
      "Python's json.loads read it so",
      "CPython 3.13 decodes it",
      "the earlier Python harness",
      "image: python:slim was removed",
      "pythonic",
      "mypython x",
      "pipeline step",
      "pip-audit-like",
      "a pip of fruit",
      "pip is the installer",
      "snakepip",
      "python_version = 3",
    ]) {
      expect([line, callsPython(line)]).toEqual([line, false]);
    }
  });

  test("run files, documents and configuration are scanned; sources and data are not", () => {
    for (const name of [
      ".github/workflows/ci.yml",
      "Taskfile.yml",
      ".githooks/pre-push",
      "Dockerfile",
      "deploy/Dockerfile.enterprise",
      "docker-compose.yml",
      "deploy/helm/cognigraph/templates/job.yaml",
      "deploy/helm/cognigraph/templates/NOTES.txt",
      ".claude/hooks/protect-files.sh",
      ".claude/settings.json",
      ".claude/skills/check/SKILL.md",
      ".agents/skills/x/SKILL.md",
      "README.md",
      "docs/reference/cgql.md",
      "scripts/package.json",
      "tools/run.sh",
      "docs/examples/fixtures/run.sh",
      "scripts/tests/data/policy.json",
      "Cargo.toml",
    ]) {
      expect([name, scansForCalls(name)]).toEqual([name, true]);
    }
    for (const name of [
      "scripts/check-docs.ts",
      "crates/a/src/lib.rs",
      "Cargo.lock",
      "scripts/bun.lock",
      "fixtures/x/chunks.jsonl",
      "fixtures/x/eval.json",
      "vendor/x/README.md",
      "data/x.json",
      "ui/src/App.tsx",
      "ui/node_modules/x/README.md",
    ]) {
      expect([name, scansForCalls(name)]).toEqual([name, false]);
    }
  });
});

describe("check", () => {
  test("a repository without Python passes and reports what it read", () => {
    const root = repo({
      "README.md": "# Tool\n\nThe earlier Python version wrote the same report.\n",
      "Taskfile.yml": "tasks:\n  a:\n    cmds:\n      - bun scripts/a.ts\n",
      "scripts/a.ts": '// "python3" in a comment of a source file is not scanned\n',
    });
    expect(check(root)).toEqual({ candidate_files: 4, scanned_files: 2, errors: [] });
  });

  test("each kind of Python is reported with its file and line", () => {
    const root = repo({
      "scripts/tool.py": "print(1)\n",
      "bin/run": "#!/usr/bin/env python3\nprint(1)\n",
      ".github/workflows/ci.yml": "jobs:\n  a:\n    steps:\n      - run: python3 -m unittest\n",
      "docs/guide.md": "Run it:\n\n```sh\npip install x\n```\n",
    });
    expect(check(root).errors).toEqual([
      ".github/workflows/ci.yml:4: runs Python",
      "bin/run: Python interpreter line",
      "docs/guide.md:4: runs Python",
      "scripts/tool.py: Python file",
    ]);
  });

  test("untracked files count; ignored ones do not", () => {
    const root = repo({ "new.py": "", "target/x.py": "", "scripts/__pycache__/a.pyc": "" }, [
      "target/",
    ]);
    expect(check(root).errors).toEqual([
      "new.py: Python file",
      "scripts/__pycache__/a.pyc: Python file",
    ]);
  });

  test("a Python file is reported once, whatever it holds", () => {
    const root = repo({
      "pyproject.toml": '[tool.x]\nrun = "python3 -m x"\n',
      "tools/setup.py": "#!/usr/bin/env python3\n",
    });
    expect(check(root).errors).toEqual([
      "pyproject.toml: Python file",
      "tools/setup.py: Python file",
    ]);
  });

  test("an interpreter line names Python only on the first line", () => {
    const root = repo({
      "a.txt": "#!/bin/sh\n# not #!/usr/bin/python\n",
      b: "#! /usr/bin/python3.13 -I\n",
      c: "\n#!/usr/bin/env python3\n",
    });
    expect(check(root).errors).toEqual(["b: Python interpreter line"]);
  });

  test("binary and non-UTF-8 files are skipped, not misread", () => {
    const root = repo({ "docs/a.md": "ok\n" });
    writeFileSync(join(root, "docs/b.md"), Buffer.from([0xff, 0x70, 0x69, 0x70, 0x20, 0x69]));
    writeFileSync(join(root, "docs/c.md"), "pip install x\0");
    expect(check(root)).toMatchObject({ scanned_files: 1, errors: [] });
  });
});

describe("command", () => {
  const cli = (root: string) =>
    Bun.spawnSync([
      process.execPath,
      join(import.meta.dir, "../check-no-python.ts"),
      "--root",
      root,
    ]);

  test("exits 1 with the report when Python is found, 0 when not", () => {
    const bad = cli(repo({ "a.py": "" }));
    expect(bad.exitCode).toBe(1);
    expect(JSON.parse(bad.stdout.toString()).errors).toEqual(["a.py: Python file"]);
    const good = cli(repo({ "a.ts": "" }));
    expect(good.exitCode).toBe(0);
    expect(JSON.parse(good.stdout.toString())).toEqual({
      candidate_files: 2,
      scanned_files: 0,
      errors: [],
    });
  });
});
