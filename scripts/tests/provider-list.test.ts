import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const ROOT = join(import.meta.dir, "../..");
const read = (path: string) => readFileSync(join(ROOT, path), "utf8");

/** The provider names the server accepts, in the order its parser lists them. */
function accepted(): string[] {
  const config = read("crates/cognigraph-server/src/config.rs");
  const at = config.indexOf('"COGNIGRAPH_EMBEDDING_PROVIDER",');
  const list = config.slice(at, config.indexOf("],", at));
  return [...list.matchAll(/\("([a-z]+)", EmbeddingProvider::/g)].map((m) => m[1] ?? "");
}

describe("embedding provider list", () => {
  test("the configuration reference lists exactly the providers the server accepts", () => {
    const names = accepted();
    expect(names.length).toBeGreaterThan(1);
    const row = read("docs/operations/configuration.md")
      .split("\n")
      .find((line) => line.startsWith("| `COGNIGRAPH_EMBEDDING_PROVIDER` |"));
    const cell = row?.split("|")[3] ?? "";
    const listed = [...cell.slice(0, cell.indexOf(", with")).matchAll(/`([a-z]+)`/g)].map(
      (m) => m[1],
    );
    expect(listed).toEqual(names);
  });

  test("other documents link to that list instead of restating it", () => {
    const licensing = read("LICENSING.md");
    expect(licensing).toContain("docs/operations/configuration.md#configuration-reference");
    for (const claim of ["Cloudflare", "ONNX", "index-assisted"])
      expect(licensing).not.toContain(claim);
    expect(read("docs/architecture/components.md")).not.toContain("OpenAI / Ollama");
    expect(read("crates/cognigraph-embeddings/src/lib.rs")).toContain(
      "docs/operations/configuration.md",
    );
  });
});
