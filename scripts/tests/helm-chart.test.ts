// The chart's appVersion selects the default image tag, so it must be the
// workspace version; the render checks in check-helm.ts need Helm, this one
// does not.
import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";

const ROOT = resolve(import.meta.dir, "../..");

test("the Helm chart's appVersion is the workspace version", () => {
  const cargo = Bun.TOML.parse(readFileSync(join(ROOT, "Cargo.toml"), "utf8")) as {
    workspace: { package: { version: string } };
  };
  const chart = Bun.YAML.parse(
    readFileSync(join(ROOT, "deploy/helm/cognigraph/Chart.yaml"), "utf8"),
  ) as { appVersion: unknown };
  expect(String(chart.appVersion)).toBe(cargo.workspace.package.version);
});
