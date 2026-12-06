// The public CHANGELOG.md: one section per released version, newest first.
// The image gates read it to tell that the workspace version has an entry.
import { readFileSync, statSync } from "node:fs";
import { join } from "node:path";

export const NAME = "CHANGELOG.md";
const HEADING =
  /^## v((?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)) - (\d{4}-\d{2}-\d{2})$/;

/** Versions of the well-formed section headings outside code fences, in file order. */
export function versions(text: string): string[] {
  const found: string[] = [];
  let fence = false;
  for (const line of text.split(/\r?\n/)) {
    if (line.startsWith("```")) fence = !fence;
    if (fence || !line.startsWith("## ")) continue;
    const heading = line.match(HEADING);
    if (heading) found.push(heading[1] as string);
  }
  return found;
}

export function hasVersion(root: string, version: string): boolean {
  const path = join(root, NAME);
  return (
    statSync(path, { throwIfNoEntry: false })?.isFile() === true &&
    versions(readFileSync(path, "utf8")).includes(version)
  );
}
