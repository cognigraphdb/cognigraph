// Scan both built editions; fail on any vulnerability with an available fix,
// and on an image that ships a library its static binaries cannot load.
//
// Usage: bun scripts/check-image-vulnerabilities.ts
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";
import { IMAGES } from "./docker_images";
import { docker, ROOT, require } from "./lib/docker";
import type { Json } from "./lib/probe";

// Both binaries are static, so nothing in the image can load these.
// An image that ships one anyway is blocked by that library's next advisory
// until its base is rebuilt, which once stopped every candidate.
// Each entry: what it is, its Debian or Alpine source package, its binary names.
const REFUSED_PACKAGES: [string, RegExp, RegExp][] = [
  ["C library", /^(?:glibc|musl)$/, /^(?:glibc|libc6.*|libc-bin|musl|musl-.*)$/],
  [
    "compiler runtime",
    /^(?:gcc(-[0-9]+)?)$/,
    /^(?:libgcc.*|gcc-[0-9]+-base|libstdc\+\+[0-9]*|libgomp[0-9]*)$/,
  ],
  ["OpenSSL", /^(?:openssl)$/, /^(?:openssl|libssl[0-9].*)$/],
];
type Vulnerability = Record<string, string>;
type Summary = { fixable: number } & Record<string, unknown>;

export const scanner = {
  root: ROOT,

  findings(report: Json, imageId: string): Vulnerability[] {
    require(report?.SchemaVersion === 2, "Unsupported Trivy report schema");
    const metadata = report.Metadata ?? {};
    require(metadata.ImageID === imageId, "Scan does not match the built image");
    require(metadata.OS?.Family === "debian", "Missing Debian scan coverage");
    require(!metadata.OS.EOSL, "Container OS is end of life");
    const results = (report.Results ?? []) as Json[];
    require(results.some(
      (r) => r.Class === "os-pkgs" && r.Packages?.length,
    ), "Missing operating-system package inventory");
    const packages = results.flatMap((r) => (r.Packages ?? []) as Json[]);
    const carried: string[] = [];
    for (const [kind, sources, names] of REFUSED_PACKAGES) {
      const found = [
        ...new Set(
          packages
            .filter((p) => sources.test(p.SrcName ?? "") || names.test(p.Name ?? ""))
            .map((p) => (p.Name ?? "?") as string),
        ),
      ].sort();
      if (found.length) carried.push(`${kind} ${found.join(", ")}`);
    }
    require(carried.length ===
      0, `The runtime image carries packages its static binaries cannot load: ${carried.join("; ")}`);
    const vulnerabilities: Vulnerability[] = [];
    for (const result of results) {
      for (const item of (result.Vulnerabilities ?? []) as Vulnerability[]) {
        require(["VulnerabilityID", "PkgName", "InstalledVersion", "Severity"].every(
          (key) => item[key],
        ), "Incomplete vulnerability record");
        vulnerabilities.push(item);
      }
    }
    return vulnerabilities;
  },

  scan(edition: string, imageId: string, directory: string): Summary {
    const reportPath = join(directory, `${edition}.json`);
    // Local ignore files, configuration and TRIVY_* overrides must not weaken CI.
    const environment = Object.fromEntries(
      Object.entries(process.env).filter(([key]) => !key.startsWith("TRIVY_")),
    );
    docker.command(
      [
        "trivy",
        "image",
        "--scanners",
        "vuln",
        "--image-src",
        "docker",
        "--config",
        join(directory, "empty.yaml"),
        "--ignorefile",
        join(directory, "empty.ignore"),
        "--format",
        "json",
        "--output",
        reportPath,
        "--list-all-pkgs",
        "--timeout",
        "10m",
        imageId,
      ],
      { cwd: directory, env: environment, inherit: true },
    );
    const items = scanner.findings(JSON.parse(readFileSync(reportPath, "utf8")), imageId);
    const fixed = items.filter((item) => (item.FixedVersion ?? "").trim());
    const summary: Record<string, number> = {};
    for (const item of items) {
      const severity = item.Severity as string;
      summary[severity] = (summary[severity] ?? 0) + 1;
    }
    console.log(
      `${edition}: ${items.length} package/CVE findings ${JSON.stringify(summary)}; ` +
        `${fixed.length} have fixes; full report: ${reportPath}`,
    );
    for (const item of fixed) {
      console.log(
        `BLOCK ${edition}: ${item.VulnerabilityID} ${item.PkgName} ` +
          `${item.InstalledVersion} -> ${item.FixedVersion} (${item.Severity})`,
      );
    }
    return {
      image_id: imageId,
      findings: items.length,
      by_severity: summary,
      fixable: fixed.length,
      report: basename(reportPath),
    };
  },

  main(): void {
    const parent = join(scanner.root, "target/ci/image-security");
    mkdirSync(parent, { recursive: true });
    const directory = mkdtempSync(join(parent, "run-"));
    writeFileSync(join(directory, "empty.yaml"), "{}\n");
    writeFileSync(join(directory, "empty.ignore"), "");
    // Pin IDs before either scan, so mutable local tags cannot change its subject.
    const ids = Object.fromEntries(
      Object.entries(IMAGES).map(([edition, [image]]) => [
        edition,
        docker.output("docker", "image", "inspect", "--format", "{{.Id}}", image),
      ]),
    );
    const summaries: Record<string, Summary> = {};
    const errors: string[] = [];
    for (const [edition, imageId] of Object.entries(ids)) {
      try {
        summaries[edition] = scanner.scan(edition, imageId, directory);
      } catch (error) {
        errors.push(`${edition}: ${(error as Error).message}`);
      }
    }
    writeFileSync(
      join(directory, "summary.json"),
      `${JSON.stringify({ editions: summaries, errors }, null, 2)}\n`,
    );
    writeFileSync(
      join(directory, "scanner.json"),
      docker.output("trivy", "--version", "--format", "json"),
    );
    require(errors.length === 0, `Image scan failed: ${errors.join("; ")}`);
    require(!Object.values(summaries).some(
      (result) => result.fixable,
    ), "Fixable image vulnerabilities block this candidate");
    console.log(
      "PASS: no fixable image vulnerabilities. Unfixed findings remain in the reports; " +
        "this is not a zero-CVE or exploitability claim.",
    );
  },
};

if (import.meta.main) {
  try {
    scanner.main();
  } catch (error) {
    console.error((error as Error).message);
    process.exit(1);
  }
}
