// Fails when docs/reference/http-api.md and the server's openapi.yaml list
// different routes, or a route table does not state its edition consistently
// with the server's Enterprise-only paths (edition_paths.rs).
//
// Usage: bun scripts/check-http-reference.ts
import { join, resolve } from "node:path";
import { checkReference, enterprisePrefixes } from "./lib/http-reference";

const root = resolve(import.meta.dir, "..");
const problems = checkReference(
  await Bun.file(join(root, "docs/reference/http-api.md")).text(),
  await Bun.file(join(root, "crates/cognigraph-server/openapi.yaml")).text(),
  enterprisePrefixes(
    await Bun.file(join(root, "crates/cognigraph-server/src/edition_paths.rs")).text(),
  ),
);
if (problems.length > 0) {
  for (const problem of problems) console.error(`FAIL ${problem}`);
  process.exit(1);
}
console.log("PASS: the HTTP reference lists every OpenAPI route once with its edition");
