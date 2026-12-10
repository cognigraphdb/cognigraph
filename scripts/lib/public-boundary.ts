/**
 * Rules shared by every public repository of the product: what a public file
 * may not name. `check-public-distribution.ts` applies them to this repository
 * with its own policy; `check-public-boundary.ts` applies them to the website
 * and organisation-profile trees.
 *
 * Every pattern runs over bytes read as latin1, so \w and \b are ASCII.
 */
import { join } from "node:path";
import { readText } from "./pystd";

// A ticket number counts in any case, with or without `-` or `_` between the letters and
// the digits; `cgql` and other words are not numbers.
export const INTERNAL_REFERENCE =
  /(?<![A-Za-z0-9])[Cc][Gg][-_]?[0-9]+|decision_[a-z0-9][a-z0-9_]*\.md(?![A-Za-z0-9_]|\.[A-Za-z0-9_])/;

// Paths that exist only in the private records repository or were withdrawn from the
// public tree; a public file that names one points readers at nothing they can open.
export const PRIVATE_PATH = /docs\/private\/|docs\/decisions\/|docs\/architecture\/design-notes\//;

// A Google Cloud project id: 6 to 30 characters, lower-case letters, digits and
// hyphens, starting with a letter and not ending with a hyphen. Only ids in a
// project position are read, so ordinary hyphenated words are not candidates.
const ID = "([a-z][a-z0-9-]{4,28}[a-z0-9])(?![a-z0-9-])";
const GCP_CONTEXTS = [
  new RegExp(`projects/${ID}`, "g"),
  new RegExp(`VERTEX_PROJECT["']?\\s*[=:]\\s*["']?${ID}`, "g"),
  new RegExp(`--project(?:=|\\s+)["']?${ID}`, "g"),
  new RegExp(`"project(?:_id|Id)?"\\s*:\\s*"${ID}"`, "g"),
];

/** Project ids in a project position that are not listed placeholders, in order of appearance. */
export function gcpProjectIds(bytes: string, placeholders: readonly string[]): string[] {
  const found = new Set<string>();
  for (const pattern of GCP_CONTEXTS) {
    for (const match of bytes.matchAll(pattern)) {
      const id = match[1] as string;
      if (!placeholders.includes(id)) found.add(id);
    }
  }
  return [...found];
}

export const CONFIDENTIAL_LIST = "docs/private/policies/confidential-names.json";
export const CONFIDENTIAL_SCHEMA = "cognigraph-confidential-names-v1";
const MIN_NAME = 4;

export type Confidential = { names: string[]; projects: string[] };

/**
 * The private list of names and project ids that may not appear in public, or
 * `null` when the records checkout is absent (the check then reports
 * "skipped", never "passed"). A malformed list throws: a list that cannot be
 * read must not pass silently.
 */
export function loadConfidential(codeRoot: string): Confidential | null {
  let text: string;
  try {
    text = readText(join(codeRoot, CONFIDENTIAL_LIST));
  } catch {
    return null;
  }
  const list = JSON.parse(text);
  if (list?.schema !== CONFIDENTIAL_SCHEMA) throw new Error("Unknown confidential-names schema");
  const strings = (value: unknown, field: string): string[] => {
    if (
      !Array.isArray(value) ||
      !value.every((v) => typeof v === "string" && v.trim() === v && v)
    ) {
      throw new Error(`Confidential-names field ${field} must be a list of trimmed strings`);
    }
    return value as string[];
  };
  const names = strings(list.names, "names");
  const projects = strings(list.gcp_projects, "gcp_projects");
  const short = names.find((name) => name.length < MIN_NAME);
  if (short !== undefined) {
    throw new Error(
      `Confidential name "${short}" is shorter than ${MIN_NAME} characters and would match ordinary text`,
    );
  }
  return { names, projects };
}

const escapeRegExp = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

/**
 * Indexes into `confidential` of the entries a file contains. Names match as
 * whole words in any case, with any run of spaces or hyphens between their words;
 * project ids match exactly wherever they appear.
 */
export function confidentialHits(bytes: string, confidential: Confidential): string[] {
  const hits: string[] = [];
  confidential.names.forEach((name, index) => {
    const words = name
      .split(/[\s-]+/)
      .map(escapeRegExp)
      .join("[\\s-]+");
    if (new RegExp(`(?<![A-Za-z0-9])${words}(?![A-Za-z0-9])`, "i").test(bytes)) {
      hits.push(`name #${index + 1}`);
    }
  });
  confidential.projects.forEach((project, index) => {
    if (bytes.includes(project)) hits.push(`project #${index + 1}`);
  });
  return hits;
}

/** A file with a NUL byte in its first 8 KiB is binary; text rules do not read it. */
export const isBinary = (content: Uint8Array) => content.subarray(0, 8192).includes(0);
