/**
 * Check decision inventory coverage and local index links without dependencies.
 *
 * Decision records are internal. They live in the private records repository at
 * `docs/private/`; a checkout without it has no inventory to check.
 *
 * Usage: bun scripts/check-decision-index.ts
 */
import { realpathSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { byCodePoint, dumps, splitlines } from "./lib/pyjson";
import {
  glob,
  isRelativeTo,
  pathJoin,
  readText,
  realpath,
  repr,
  SPACE,
  strip,
  suffix,
  unquote,
  urlsplit,
} from "./lib/pystd";

export const STATUSES = new Set(["Active", "Amended", "Research", "Historical"]);
export const SECTIONS = new Set([
  "Standing conventions",
  "Platform contracts",
  "Construction and review contracts",
  "Governed operations and authority generations",
  "Research evidence and historical priorities",
  "Superseded identity history",
]);
const LINK = /\[([^\]]+)\]\(([^)]+)\)/g;
const FENCE = new RegExp(`^[${SPACE}]{0,3}(\`{3,}|~{3,})`);
const HEADING = new RegExp(`^#{1,6}[${SPACE}]+(.+?)(?:[${SPACE}]+#+)?[${SPACE}]*$`);
// Python's \w: letters, digits and the underscore, in any script.
const DECISION = /^decision_[\p{L}\p{N}_]+\.md$/u;
const PUNCTUATION_OR_SYMBOL = /(?![-_])[\p{P}\p{S}]/gu;

/** GitHub-style slugs for the ATX headings used by the owner documents. */
export function anchors(path: string): Set<string> {
  const result = new Set<string>();
  const used = new Map<string, number>();
  let fence: string | undefined;
  for (const line of splitlines(readText(path))) {
    const marker = line.match(FENCE);
    if (marker) {
      const value = marker[1] as string;
      if (fence === undefined) fence = value;
      else if (value[0] === fence[0] && value.length >= fence.length) fence = undefined;
      continue;
    }
    if (fence !== undefined) continue;
    const heading = line.match(HEADING);
    if (!heading) continue;
    const label = (heading[1] as string)
      .replace(LINK, "$1")
      .replace(/<[^>]*>/g, "")
      .toLowerCase();
    const slug = label.replace(PUNCTUATION_OR_SYMBOL, "").replaceAll(" ", "-");
    let unique = slug;
    while (result.has(unique)) {
      used.set(slug, (used.get(slug) ?? 0) + 1);
      unique = `${slug}-${used.get(slug)}`;
    }
    result.add(unique);
  }
  return result;
}

export type Report = {
  decisions: number;
  inventory_rows: number;
  categories: Map<string, number>;
  statuses: Map<string, number>;
  local_links_checked: number;
  markdown_anchors_checked: number;
  external_links_not_checked: number;
  optional_product_links_not_checked: number;
  errors: string[];
};
export type Skipped = { skipped: string; errors: string[] };

const isFile = (path: string) => {
  try {
    return statSync(path, { throwIfNoEntry: false })?.isFile() === true;
  } catch {
    return false;
  }
};
const exists = (path: string) => {
  try {
    return statSync(path, { throwIfNoEntry: false }) !== undefined;
  } catch {
    return false;
  }
};
const count = (counter: Map<string, number>, key: string) =>
  counter.set(key, (counter.get(key) ?? 0) + 1);

export function check(root: string): Report | Skipped {
  const index = join(root, "docs/private/decisions/README.md");
  if (!isFile(index)) {
    return {
      skipped: "the private records repository is not checked out at docs/private/",
      errors: [],
    };
  }
  const content = readText(index);
  const errors: string[] = [];
  const inventory = new Map<string, number>();
  const categories = new Map<string, number>();
  const statuses = new Map<string, number>();
  let section = "";
  splitlines(content).forEach((line, i) => {
    const number = i + 1;
    if (line.startsWith("## ")) section = line.slice(3);
    if (!line.startsWith("| [")) return;
    const cells = line
      .replace(/^\|+|\|+$/g, "")
      .split("|")
      .map(strip);
    const first = (cells[0] as string).match(new RegExp(`^(?:${LINK.source})$`));
    if (!first || !DECISION.test(first[2] as string)) {
      errors.push(`line ${number}: invalid decision row`);
      return;
    }
    count(inventory, first[2] as string);
    count(categories, section);
    if (cells.length !== 4 || !cells.every(Boolean)) {
      errors.push(`line ${number}: expected four nonempty decision cells`);
      return;
    }
    const status = cells[1] as string;
    count(statuses, status);
    if (!STATUSES.has(status)) errors.push(`line ${number}: unknown status ${repr(status)}`);
    if (!SECTIONS.has(section))
      errors.push(`line ${number}: decision outside an inventory section`);
  });

  const folder = dirname(index);
  const expected = new Set(glob(folder, ".md", "decision_").map((p) => p.slice(folder.length + 1)));
  for (const name of [...expected].filter((n) => !inventory.has(n)).sort(byCodePoint)) {
    errors.push(`unindexed decision: ${name}`);
  }
  for (const name of [...inventory.keys()].filter((n) => !expected.has(n)).sort(byCodePoint)) {
    errors.push(`missing decision file: ${name}`);
  }
  for (const [name, rows] of [...inventory].sort(([a], [b]) => byCodePoint(a, b))) {
    if (rows !== 1) errors.push(`duplicate decision: ${name} (${rows} rows)`);
  }
  for (const name of [...SECTIONS].filter((n) => !categories.has(n)).sort(byCodePoint)) {
    errors.push(`empty inventory section: ${name}`);
  }

  let localLinks = 0;
  let checkedAnchors = 0;
  let externalLinks = 0;
  let optionalProductLinks = 0;
  const anchorCache = new Map<string, Set<string>>();
  const product = join(dirname(realpath(root)), "docs");
  for (const match of content.matchAll(LINK)) {
    const destination = match[2] as string;
    const target = urlsplit(destination.replace(/^[<>]+|[<>]+$/g, ""));
    if (target.scheme || target.netloc) {
      externalLinks++;
      continue;
    }
    const path = target.path ? realpath(pathJoin(folder, unquote(target.path))) : index;
    if (isRelativeTo(path, product)) {
      // Business and publication documents have a separate, optional checkout;
      // `check-docs.ts --include-product` validates these when requested.
      optionalProductLinks++;
      continue;
    }
    localLinks++;
    if (!exists(path)) {
      errors.push(`missing local link: ${destination}`);
    } else if (target.fragment && suffix(path) === ".md") {
      checkedAnchors++;
      if (!anchorCache.has(path)) anchorCache.set(path, anchors(path));
      if (!anchorCache.get(path)?.has(unquote(target.fragment))) {
        errors.push(`missing Markdown anchor: ${destination}`);
      }
    }
  }

  return {
    decisions: expected.size,
    inventory_rows: [...inventory.values()].reduce((a, b) => a + b, 0),
    categories,
    statuses,
    local_links_checked: localLinks,
    markdown_anchors_checked: checkedAnchors,
    external_links_not_checked: externalLinks,
    optional_product_links_not_checked: optionalProductLinks,
    errors,
  };
}

if (import.meta.main) {
  const report = check(realpathSync(resolve(import.meta.dir, "..")));
  console.log(dumps(report, { indent: 2, ensureAscii: true }));
  process.exit(report.errors.length ? 1 : 0);
}
