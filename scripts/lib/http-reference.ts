// Checks docs/reference/http-api.md against the server's OpenAPI document and
// its list of Enterprise-only paths: every route is listed exactly once, no
// listed route is missing from the server, and every section with a route
// table states the edition that serves it.

const METHODS = ["get", "post", "put", "patch", "delete"];
const EDITION_LINE = /^\*\*Edition:\*\* (Enterprise|Community and Enterprise)$/;
const ROW = /^\|\s*(GET|POST|PUT|PATCH|DELETE)\s*\|\s*`([^`]+)`\s*\|/;

export type Section = { heading: string; edition: "enterprise" | "both" | null; routes: string[] };

/** The string literals of the array in `enterprise_path` (edition_paths.rs). */
export function enterprisePrefixes(rust: string): string[] {
  const array = rust.match(/\[\s*([\s\S]*?)\s*\]\s*\.iter\(\)/);
  if (!array?.[1]) throw new Error("edition_paths.rs: no prefix array found");
  return [...array[1].matchAll(/"([^"]+)"/g)].map((m) => m[1] as string);
}

/** The same rule as the server: the prefix itself or a path below it. */
export function isEnterprisePath(path: string, prefixes: string[]): boolean {
  return prefixes.some((prefix) => path === prefix || path.startsWith(`${prefix}/`));
}

export function openapiRoutes(yaml: string): Set<string> {
  const spec = Bun.YAML.parse(yaml) as { paths?: Record<string, Record<string, unknown>> };
  const routes = new Set<string>();
  for (const [path, operations] of Object.entries(spec.paths ?? {})) {
    for (const method of Object.keys(operations ?? {})) {
      if (METHODS.includes(method)) routes.add(`${method.toUpperCase()} ${path}`);
    }
  }
  return routes;
}

/** `/a/{k}/x\|y` lists `/a/{k}/x` and `/a/{k}/y`. */
function expand(path: string): string[] {
  const slash = path.lastIndexOf("/");
  const last = path.slice(slash + 1);
  if (!last.includes("\\|")) return [path];
  return last.split("\\|").map((name) => path.slice(0, slash + 1) + name);
}

export function referenceSections(markdown: string): Section[] {
  const sections: Section[] = [];
  let current: Section | null = null;
  for (const line of markdown.split("\n")) {
    const heading = line.match(/^#{3,4} (.+)$/);
    if (heading?.[1]) {
      current = { heading: heading[1].trim(), edition: null, routes: [] };
      sections.push(current);
      continue;
    }
    if (!current) continue;
    const edition = line.trim().match(EDITION_LINE);
    if (edition) {
      current.edition = edition[1] === "Enterprise" ? "enterprise" : "both";
      continue;
    }
    const row = line.match(ROW);
    if (row?.[1] && row[2]) {
      for (const path of expand(row[2])) current.routes.push(`${row[1]} ${path}`);
    }
  }
  return sections;
}

export function checkReference(markdown: string, yaml: string, prefixes: string[]): string[] {
  const problems: string[] = [];
  const listed = new Map<string, number>();
  for (const section of referenceSections(markdown)) {
    if (section.routes.length > 0 && section.edition === null) {
      problems.push(`section "${section.heading}" lists routes but states no edition`);
    }
    for (const route of section.routes) {
      listed.set(route, (listed.get(route) ?? 0) + 1);
      if (section.edition === null) continue;
      const enterprise = isEnterprisePath(route.slice(route.indexOf(" ") + 1), prefixes);
      if (enterprise && section.edition === "both") {
        problems.push(
          `${route} is Enterprise-only but section "${section.heading}" says both editions`,
        );
      } else if (!enterprise && section.edition === "enterprise") {
        problems.push(
          `${route} is in both editions but section "${section.heading}" says Enterprise`,
        );
      }
    }
  }
  for (const [route, count] of listed) {
    if (count > 1) problems.push(`${route} is listed ${count} times`);
  }
  const served = openapiRoutes(yaml);
  for (const route of served) {
    if (!listed.has(route)) problems.push(`${route} is in openapi.yaml but not in the reference`);
  }
  for (const route of listed.keys()) {
    if (!served.has(route)) problems.push(`${route} is in the reference but not in openapi.yaml`);
  }
  return problems;
}
