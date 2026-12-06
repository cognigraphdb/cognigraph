// Refuse Python in the repository: a Python file, a Python interpreter line,
// or a workflow, hook, chart, skill, document or configuration file that runs
// Python. The repository's tooling is Bun and TypeScript, its product Rust.
// Usage: bun scripts/check-no-python.ts [--root DIR]
import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { candidateFiles } from "./check-public-distribution";

const PYTHON_EXTENSIONS = [".py", ".pyc", ".pyo", ".pyd", ".pyi", ".pyw", ".pyx", ".pxd", ".ipynb"];
const PYTHON_NAMES = [
  "pyproject.toml",
  "setup.py",
  "setup.cfg",
  "Pipfile",
  "Pipfile.lock",
  "poetry.lock",
  "uv.lock",
  "tox.ini",
  ".python-version",
];

/** A file Python owns: a source, compiled file, notebook, packaging file or cache. */
export function isPythonFile(name: string): boolean {
  const parts = name.split("/");
  const base = parts.at(-1) as string;
  if (parts.slice(0, -1).includes("__pycache__")) return true;
  if (PYTHON_NAMES.includes(base)) return true;
  if (/requirements[^/]*\.txt$/.test(base)) return true;
  return PYTHON_EXTENSIONS.some((extension) => base.endsWith(extension));
}

// Data and third-party trees hold text, not instructions.
const NOT_SCANNED = ["fixtures/", "vendor/", "data/", "ui/audit/"];
const SCANNED_EXTENSIONS = [".md", ".yml", ".yaml", ".sh", ".toml", ".json", ".tpl"];

/** Whether a file may run commands or tell a reader which to run. */
export function scansForCalls(name: string): boolean {
  if (NOT_SCANNED.some((prefix) => name.startsWith(prefix))) return false;
  if (name.split("/").includes("node_modules")) return false;
  const base = name.split("/").at(-1) as string;
  if (name.startsWith(".githooks/") || name.startsWith("deploy/")) return true;
  if (base.startsWith("Dockerfile")) return true;
  return SCANNED_EXTENSIONS.some((extension) => base.endsWith(extension));
}

// A command word: an interpreter, an installer with a subcommand, or the
// GitHub action that installs Python. "Python" in prose is capitalised; an
// image reference (python:slim) is not a call.
const BEFORE = "(?:^|[\\s\"'`;|&(=\\[,{/])";
const AFTER = "(?=$|[\\s\"'`;|&)\\],}])";
const CALLS = [
  new RegExp(`${BEFORE}(?:python[0-9.]*|pipx|uvx)${AFTER}`),
  new RegExp(`${BEFORE}pip[0-9.]*\\s+(?:install|uninstall|download|wheel|freeze|list|show)\\b`),
  /setup-python/,
];

/** Whether a line runs Python. */
export function callsPython(line: string): boolean {
  return CALLS.some((pattern) => pattern.test(line));
}

const strict = new TextDecoder("utf-8", { fatal: true });

/** The file's text, or undefined for a binary or non-UTF-8 file. */
function text(path: string): string | undefined {
  try {
    const value = strict.decode(readFileSync(path));
    return value.includes("\0") ? undefined : value;
  } catch {
    return undefined;
  }
}

export function check(root: string) {
  const files = candidateFiles(root);
  const errors: string[] = [];
  let scanned = 0;
  for (const name of files) {
    if (isPythonFile(name)) {
      errors.push(`${name}: Python file`);
      continue;
    }
    const content = text(join(root, name));
    if (content === undefined) continue;
    const lines = content.split(/\r\n|\n|\r/);
    if (lines[0]?.startsWith("#!") && lines[0].includes("python")) {
      errors.push(`${name}: Python interpreter line`);
    }
    if (!scansForCalls(name)) continue;
    scanned++;
    lines.forEach((line, index) => {
      if (callsPython(line)) errors.push(`${name}:${index + 1}: runs Python`);
    });
  }
  return { candidate_files: files.length, scanned_files: scanned, errors };
}

if (import.meta.main) {
  const at = Bun.argv.indexOf("--root");
  const root =
    at > 0 && Bun.argv[at + 1]
      ? resolve(Bun.argv[at + 1] as string)
      : resolve(import.meta.dir, "..");
  const result = check(root);
  console.log(JSON.stringify(result, null, 2));
  process.exit(result.errors.length ? 1 : 0);
}
