// The public CHANGELOG.md: one section per released version, newest first.
// Detailed change records are kept privately. This file is the public summary,
// and the gates read it to tell that the outgoing version has an entry.
import { statSync } from "node:fs";
import { join } from "node:path";
import { splitlines } from "./pyjson";
import { isoDate, readText } from "./pystd";

export const NAME = "CHANGELOG.md";
// The date's \d is Python's: any decimal digit, which the date check then refuses.
const HEADING =
  /^## v((?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)) - (\p{Nd}{4}-\p{Nd}{2}-\p{Nd}{2})$/u;

export type Section = [version: string, date: string, body: string[]];

/** Sections in file order and the heading errors found on the way. */
export function sections(text: string): [Section[], string[]] {
  const found: Section[] = [];
  const errors: string[] = [];
  let fence = false;
  splitlines(text).forEach((line, index) => {
    if (line.startsWith("```")) fence = !fence;
    if (fence || !line.startsWith("## ")) {
      found.at(-1)?.[2].push(line);
      return;
    }
    const heading = line.match(HEADING);
    if (!heading) {
      errors.push(`${NAME}:${index + 1}: section heading must be "## vX.Y.Z - YYYY-MM-DD"`);
      return;
    }
    found.push([heading[1] as string, heading[2] as string, []]);
  });
  return [found, errors];
}

const isFile = (path: string) => statSync(path, { throwIfNoEntry: false })?.isFile() === true;

/** Format errors of the public changelog. */
export function check(root: string): string[] {
  const path = join(root, NAME);
  if (!isFile(path)) return [`${NAME} is missing`];
  const text = readText(path);
  const [found, errors] = sections(text);
  if (!text.startsWith("# Changelog\n")) errors.push(`${NAME}: first line must be "# Changelog"`);
  if (!found.length) errors.push(`${NAME}: no version section`);
  let previous: bigint[] | undefined;
  for (const [version, day, body] of found) {
    const number = version.split(".").map(BigInt);
    if (previous !== undefined && compare(number, previous) >= 0) {
      errors.push(`${NAME}: v${version} is out of order; newest version first, each once`);
    }
    previous = number;
    if (!isoDate(day)) errors.push(`${NAME}: v${version} has an invalid date ${day}`);
    if (!body.some((line) => line.startsWith("- "))) {
      errors.push(`${NAME}: v${version} has no entry line`);
    }
  }
  return errors;
}

function compare(a: bigint[], b: bigint[]): number {
  for (let i = 0; i < Math.min(a.length, b.length); i++) {
    if (a[i] !== b[i]) return (a[i] as bigint) < (b[i] as bigint) ? -1 : 1;
  }
  return a.length - b.length;
}

/** Versions of the well-formed section headings outside code fences, in file order. */
export function versions(text: string): string[] {
  return sections(text)[0].map(([version]) => version);
}

export function hasVersion(root: string, version: string): boolean {
  const path = join(root, NAME);
  return isFile(path) && versions(readText(path)).includes(version);
}
