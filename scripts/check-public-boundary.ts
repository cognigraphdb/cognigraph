/**
 * Apply the public-boundary rules to the product's other public repositories,
 * the website and the organisation profile: no ticket number or decision-record
 * name, no path into the private records or withdrawn design notes, no Google
 * Cloud project id, and no name from the private confidential list.
 *
 * A tree may keep `.public-boundary.json` at its root, `{"exempt": {"path":
 * "reason"}}`, for files whose job is to name such things (a test of these
 * rules). The confidential list is read from this repository's private records
 * checkout; without it the name check reports "skipped", never "passed".
 *
 * Usage:
 *   bun scripts/check-public-boundary.ts --root DIR    check one tree
 *   bun scripts/check-public-boundary.ts --siblings    check ../website and ../github-profile
 *                                                      next to this repository, when present
 */
import { existsSync, lstatSync, readFileSync } from "node:fs";
import { basename, join, resolve } from "node:path";
import { candidateFiles, POLICY, ROOT } from "./check-public-distribution";
import {
  type Confidential,
  confidentialHits,
  gcpProjectIds,
  INTERNAL_REFERENCE,
  isBinary,
  loadConfidential,
  PRIVATE_PATH,
} from "./lib/public-boundary";

export const EXEMPTIONS = ".public-boundary.json";
export const SIBLINGS = ["website", "github-profile"];
// The project-id placeholders a public file may show: the same list this repository's policy holds.
export const PLACEHOLDERS: string[] = JSON.parse(
  readFileSync(join(ROOT, POLICY), "utf8"),
).gcp_project_placeholders;

export type TreeReport = {
  root: string;
  status: "checked" | "skipped";
  files?: number;
  confidential_names: "checked" | "skipped";
  errors: string[];
};

function exemptions(root: string, errors: string[]): Map<string, string> {
  const path = join(root, EXEMPTIONS);
  if (!existsSync(path)) return new Map();
  const parsed = JSON.parse(readFileSync(path, "utf8"));
  const exempt = parsed?.exempt;
  if (typeof exempt !== "object" || exempt === null || Array.isArray(exempt)) {
    errors.push(`${EXEMPTIONS}: "exempt" must map paths to reasons`);
    return new Map();
  }
  const result = new Map<string, string>();
  for (const [name, reason] of Object.entries(exempt)) {
    if (typeof reason !== "string" || !reason.trim()) {
      errors.push(`${EXEMPTIONS}: ${name} lacks a reason`);
      continue;
    }
    result.set(name, reason);
  }
  return result;
}

export function checkTree(
  root: string,
  confidential: Confidential | null,
  names?: string[],
): TreeReport {
  const errors: string[] = [];
  const exempt = exemptions(root, errors);
  // Path order, so the report reads the same whatever order the files are found in.
  const candidates = [...(names ?? candidateFiles(root))].sort();
  let files = 0;
  for (const name of candidates) {
    const path = join(root, name);
    let stat: ReturnType<typeof lstatSync>;
    try {
      stat = lstatSync(path);
    } catch {
      continue;
    }
    if (!stat.isFile()) continue;
    files++;
    if (name === EXEMPTIONS) continue;
    const content = readFileSync(path);
    if (isBinary(content)) continue;
    const bytes = content.toString("latin1");
    if (!exempt.has(name)) {
      if (INTERNAL_REFERENCE.test(bytes)) {
        errors.push(`${name}: names an internal ticket or decision record`);
      }
      if (PRIVATE_PATH.test(bytes)) {
        errors.push(`${name}: points into the private records or withdrawn design notes`);
      }
      for (const id of gcpProjectIds(bytes, PLACEHOLDERS)) {
        errors.push(`${name}: names a Google Cloud project (${id}); use a placeholder`);
      }
    }
    // An exemption covers the rules a file exists to test, never confidential names.
    if (confidential !== null) {
      for (const hit of confidentialHits(bytes, confidential)) {
        errors.push(`${name}: contains confidential ${hit} of the private list`);
      }
    }
  }
  for (const name of exempt.keys()) {
    if (!candidates.includes(name)) errors.push(`${EXEMPTIONS}: ${name} is not in the tree`);
  }
  return {
    root: basename(resolve(root)),
    status: "checked",
    files,
    confidential_names: confidential === null ? "skipped" : "checked",
    errors,
  };
}

export function checkSiblings(codeRoot: string, confidential: Confidential | null): TreeReport[] {
  return SIBLINGS.map((sibling) => {
    const root = resolve(codeRoot, "..", sibling);
    if (!existsSync(join(root, ".git"))) {
      return {
        root: sibling,
        status: "skipped",
        confidential_names: "skipped",
        errors: [],
      } satisfies TreeReport;
    }
    return checkTree(root, confidential);
  });
}

const USAGE = "usage: check-public-boundary.ts (--root DIR | --siblings)";

if (import.meta.main) {
  const argv = process.argv.slice(2);
  let reports: TreeReport[];
  let confidential: Confidential | null;
  try {
    confidential = loadConfidential(ROOT);
  } catch (error) {
    console.log(JSON.stringify({ errors: [(error as Error).message] }, null, 2));
    process.exit(1);
  }
  if (argv.length === 1 && argv[0] === "--siblings") {
    reports = checkSiblings(ROOT, confidential);
  } else if (argv.length === 2 && argv[0] === "--root" && argv[1]) {
    reports = [checkTree(resolve(argv[1]), confidential)];
  } else {
    console.error(USAGE);
    process.exit(2);
  }
  const errors = reports.flatMap((report) => report.errors.map((e) => `${report.root}/${e}`));
  console.log(JSON.stringify({ trees: reports, errors }, null, 2));
  process.exit(errors.length ? 1 : 0);
}
