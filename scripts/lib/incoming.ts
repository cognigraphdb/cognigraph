// Exact-head disposition rules for incoming pull requests, shared by the push
// gate and the incoming check: every open PR is either already in the
// candidate's history or has a reviewed disposition for its current head.
import { existsSync } from "node:fs";
import { join } from "node:path";
import { byCodePoint, get, item, type Json, pyEqual } from "./pyjson";
import { onPath, readText, strip } from "./pystd";

/** (number, head sha, base ref) of an open pull request. */
export type Pr = [number, string, string];

/** Python's tuple order: number, then head and base by code point. */
function comparePrs(a: Pr, b: Pr): number {
  if (a[0] !== b[0]) return a[0] < b[0] ? -1 : 1;
  return byCodePoint(a[1], b[1]) || byCodePoint(a[2], b[2]);
}

/** Every page of open pull requests, sorted. */
export function openPrs(repository: string, output: (...args: string[]) => string): Pr[] {
  const pages: Json = JSON.parse(
    output(
      "gh",
      "api",
      "--paginate",
      "--slurp",
      `repos/${repository}/pulls?state=open&per_page=100`,
    ),
  );
  const prs: Pr[] = [];
  for (const page of pages) {
    for (const pr of page) {
      prs.push([item(pr, "number"), item(item(pr, "head"), "sha"), item(item(pr, "base"), "ref")]);
    }
  }
  return prs.sort(comparePrs);
}

const DISPOSITIONS = ["superseded", "deferred", "needs-changes"];

/** str.strip() of a text, which only a str has. */
function stripped(value: Json): string {
  if (typeof value !== "string")
    throw new TypeError(`'${typeof value}' object has no attribute 'strip'`);
  return strip(value);
}

/** Refuse unless each PR is integrated or dispositioned at its exact head. */
export function verify(
  prs: Json[],
  head: string,
  root: string,
  ancestor: (base: string, tip: string) => boolean,
): void {
  const path = join(root, "scripts/policies/pr-dispositions.json");
  const records: Json = existsSync(path) ? JSON.parse(onPath(path, () => readText(path))) : [];
  for (const [number, sha] of prs) {
    if (ancestor(sha, head)) continue;
    const matched = [...records].filter(
      (record: Json) =>
        pyEqual(get(record, "number"), number) &&
        pyEqual(get(record, "head"), sha) &&
        DISPOSITIONS.some((name) => pyEqual(get(record, "disposition"), name)) &&
        stripped(get(record, "reason", "")) &&
        stripped(get(record, "decision", "")),
    );
    if (!matched.length) {
      throw new Error(`PR #${number} is not integrated or explicitly dispositioned at head ${sha}`);
    }
  }
}
