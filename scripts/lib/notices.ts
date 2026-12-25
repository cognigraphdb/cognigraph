// The licence notices of the libraries in the image: which packages there
// are, where their texts are, and the one file that holds them all.
import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { basename, dirname, join, relative } from "node:path";

export interface Package {
  name: string;
  version: string;
  /** The licence as the package gives it. */
  license: string;
  dir: string;
}

/** Where the text of a package that ships none comes from. */
export interface Exception {
  /** Another package of the image, published from the same repository. */
  text_of?: string;
  /** A file of this repository. */
  file?: string;
  /** A file of the package itself, from the heading "License" on. */
  section_of?: string;
  reason: string;
}

/** By `name`, or by `name@version` for one of several versions. */
export type Exceptions = Record<string, Exception>;

/** Files that hold the terms of a licence, also as `MIT-LICENSE.txt`. */
const TERMS = /^([\w.]+[-_])?(licen[cs]es?|copying|copyright|unlicense)([-._ ].*)?$/i;
/** A text with fewer characters names a licence and leaves out its terms: the
 * shortest licences in use have more than 500. */
const SHORTEST = 400;
/** Files a licence asks to keep next to its terms. */
const NAMES = /^(notice|authors)([-._ ].*)?$/i;
const SOURCE = /\.(rs|c|h|cc|cpp|js|cjs|mjs|ts|json|html|py|pl|sh|toml|ya?ml|png|svg)$/i;

/** The packages of `linked-crates.sh`, each once. The repository's own crates
 * are left out: the product's licence covers them. */
export function linkedCrates(list: string): Omit<Package, "dir">[] {
  const crates = new Map<string, Omit<Package, "dir">>();
  for (const line of list.split("\n").map((line) => line.trim())) {
    if (!line) continue;
    const [, name, version, rest, license] =
      /^(\S+) v([^\s|]+)([^|]*)\|(.*?)(?: \(\*\))?$/.exec(line) ?? [];
    if (!name || !version) throw new Error(`Not a line of cargo tree: ${line}`);
    const path = /\((\/[^)]*)\)/.exec(rest ?? "")?.[1];
    if (path) {
      if (/\/crates\/[^/]+$/.test(path)) continue;
      throw new Error(`${name} is neither from the registry nor one of the product's crates`);
    }
    crates.set(`${name} ${version}`, { name, version, license: license ?? "" });
  }
  return [...crates.values()];
}

/** The directory of a crate in Cargo's unpacked registry sources. */
export function crateDir(registry: string, crate: { name: string; version: string }): string {
  for (const index of readdirSync(registry)) {
    const dir = join(registry, index, `${crate.name}-${crate.version}`);
    if (existsSync(dir)) return dir;
  }
  throw new Error(`${crate.name} ${crate.version} is not in ${registry}`);
}

interface Manifest {
  name: string;
  version: string;
  license?: unknown;
  dependencies?: Record<string, string>;
}

const manifest = (dir: string): Manifest =>
  JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));

/** Where `name` is installed for the package in `dir`: in it, or in a folder
 * above it. */
function installed(name: string, dir: string, ui: string): string {
  for (let at = dir; at.startsWith(ui); at = dirname(at)) {
    const path = join(at, "node_modules", name);
    if (existsSync(join(path, "package.json"))) return path;
  }
  throw new Error(`${name}, which ${relative(ui, dir)} depends on, is not installed`);
}

/** The packages in the console's bundle, as its build lists them, with those
 * that a prebuilt file holds. */
export function consolePackages(
  ui: string,
  list: { packages: string[]; prebuilt: string[] },
): Package[] {
  const held = new Set<string>();
  const visit = (dir: string) => {
    for (const name of Object.keys(manifest(dir).dependencies ?? {})) {
      const path = installed(name, dir, ui);
      if (held.has(path)) continue;
      held.add(path);
      visit(path);
    }
  };
  for (const path of list.prebuilt) visit(join(ui, path));
  return [...new Set([...list.packages.map((path) => join(ui, path)), ...held])].map((dir) => {
    const { name, version, license } = manifest(dir);
    return { name, version, license: typeof license === "string" ? license : "", dir };
  });
}

/** The notice files of a package, including those of code it carries in
 * folders of its own, such as the C library a crate wraps. */
export function noticeFiles(dir: string, at = dir): string[] {
  return readdirSync(at, { withFileTypes: true })
    .sort((left, right) => (left.name < right.name ? -1 : 1))
    .flatMap((entry) => {
      const path = join(at, entry.name);
      if (entry.isDirectory()) return entry.name === "node_modules" ? [] : noticeFiles(dir, path);
      const named = TERMS.test(entry.name) || NAMES.test(entry.name);
      return named && !SOURCE.test(entry.name) ? [relative(dir, path)] : [];
    });
}

interface Text {
  /** What it is, when that is not plain from the package it belongs to. */
  from: string;
  text: string;
}

const isTerms = (path: string) => !path.includes("/") && TERMS.test(basename(path));

function read(path: string, from: string): Text {
  const text = readFileSync(path, "utf8")
    .replace(/^\uFEFF/, "")
    .replaceAll("\r\n", "\n");
  return { from, text: text.replace(/[ \t]+$/gm, "").trim() };
}

function section(path: string, from: string): Text {
  const { text } = read(path, from);
  const start = text.search(/^#+ *licen[cs]e\b/im);
  if (start < 0) throw new Error(`${path} has no heading "License"`);
  return { from, text: text.slice(start).replace(/^.*\n+/, "") };
}

export interface Noticed extends Package {
  texts: Text[];
}

/** Every package with its texts. Throws one error that names every package
 * without a text and every exception that is wrong. */
export function collect(
  packages: Package[],
  exceptions: Exceptions,
  root: string,
): { noticed: Noticed[]; used: Set<string> } {
  const wrong: string[] = [];
  const used = new Set<string>();
  const own = (of: Package) =>
    noticeFiles(of.dir)
      .map((path) => read(join(of.dir, path), path))
      .filter(({ text }) => text);
  const noticed = packages.map((one) => {
    const texts = own(one);
    const has = texts.some(({ from, text }) => isTerms(from) && text.length >= SHORTEST);
    const versioned = `${one.name}@${one.version}`;
    const key = versioned in exceptions ? versioned : one.name;
    const exception = exceptions[key];
    const label = `${one.name} ${one.version}`;
    if (exception) used.add(key);
    if (has) {
      if (exception) wrong.push(`${label} ships its text: remove its exception`);
    } else if (!exception) {
      wrong.push(`${label} (${one.license || "no licence given"}) has no notice text`);
    } else {
      const { text_of, file, section_of } = exception;
      if (text_of) {
        const other = packages.find(({ name }) => name === text_of);
        const given = other ? own(other).filter(({ from }) => !from.includes("/")) : [];
        // The library a crate wraps has its text in a folder.
        const found = given.length > 0 || !other ? given : own(other);
        if (found.length === 0) wrong.push(`${label}: there is no text of ${text_of}`);
        texts.push(...found.map((text) => ({ ...text, from: `${text_of}: ${text.from}` })));
      }
      if (file) texts.push(read(join(root, file), file));
      if (section_of) texts.push(section(join(one.dir, section_of), section_of));
    }
    return { ...one, texts };
  });
  if (wrong.length > 0) {
    throw new Error(
      `${wrong.join("\n")}\nRecord where a missing text comes from in scripts/policies/notice-exceptions.json`,
    );
  }
  return { noticed, used };
}

const RULE = "=".repeat(78);

/** One file: the packages with the numbers of their texts, then every text
 * once, since most packages share a few. */
export function render(sections: { title: string; packages: Noticed[] }[]): string {
  const numbers = new Map<string, number>();
  const texts: { text: string; of: string[] }[] = [];
  const lists = sections.map(({ title, packages }) => {
    const sorted = [...packages].sort((left, right) =>
      `${left.name} ${left.version}` < `${right.name} ${right.version}` ? -1 : 1,
    );
    const rows = sorted.map(({ name, version, license, texts: own }) => {
      const cited = own.map(({ from, text }) => {
        // The same text with other line breaks is the same text.
        const key = createHash("sha256").update(text.replace(/\s+/g, " ")).digest("hex");
        let number = numbers.get(key);
        if (number === undefined) {
          number = texts.push({ text, of: [] });
          numbers.set(key, number);
        }
        const label = `${name} ${version}${from.includes("/") ? ` (${from})` : ""}`;
        const of = texts[number - 1]?.of ?? [];
        if (!of.includes(label)) of.push(label);
        return number;
      });
      const unique = [...new Set(cited)].sort((left, right) => left - right);
      return `${name} ${version}: ${license} [${unique.join(", ")}]`;
    });
    const heading = `${title} (${rows.length})`;
    return `${heading}\n${"-".repeat(heading.length)}\n${rows.join("\n")}`;
  });
  const bodies = texts.map(
    ({ text, of }, at) => `${RULE}\n[${at + 1}] ${of.join(", ")}\n${RULE}\n\n${text}`,
  );
  return `${[
    "Third-party notices\n===================",
    "CogniGraph contains the libraries listed here. The numbers after each one are\nthose of the texts below that apply to it.",
    ...lists,
    ...bodies,
  ].join("\n\n")}\n`;
}
