// Image scan regressions: coverage, exact subject, failures and suppression bypasses.
import { afterEach, describe, expect, spyOn, test } from "bun:test";
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { scanner } from "../check-image-vulnerabilities";
import { CommandError, docker } from "../lib/docker";

const IMAGE = `sha256:${"a".repeat(64)}`;
type Report = {
  SchemaVersion?: number;
  Metadata: { ImageID?: string; OS?: Record<string, unknown> };
  Results: { Class?: string; Packages?: Record<string, string>[]; Vulnerabilities?: unknown[] }[];
};
function base(): Report {
  return {
    SchemaVersion: 2,
    Metadata: { ImageID: IMAGE, OS: { Family: "debian" } },
    Results: [{ Class: "os-pkgs", Packages: [{ Name: "base-files" }], Vulnerabilities: [] }],
  };
}
function vulnerability(severity = "LOW", fixed = "2") {
  return {
    VulnerabilityID: "CVE-2099-0001",
    PkgName: "synthetic",
    InstalledVersion: "1",
    FixedVersion: fixed,
    Severity: severity,
  };
}
const spies: { mockRestore(): void }[] = [];
afterEach(() => {
  for (const created of spies.splice(0)) created.mockRestore();
});
function spy<T extends object, K extends keyof T>(object: T, key: K) {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any -- spyOn's key type is narrower than keyof.
  const created = spyOn(object, key as any);
  // A second spy on one property is the same spy; start its call record afresh.
  created.mockClear();
  spies.push(created);
  return created;
}
function folder() {
  return mkdtempSync(join(tmpdir(), "cg-scan-test-"));
}

describe("scan coverage", () => {
  test("an empty inventory, wrong identity or unsupported OS is not a clean scan", () => {
    const variants: Report[] = [];
    for (const change of [
      (r: Report) => {
        r.SchemaVersion = 1;
      },
      (r: Report) => {
        r.SchemaVersion = undefined;
      },
      (r: Report) => {
        r.Results = [];
      },
      (r: Report) => {
        r.Results = [{ Class: "os-pkgs", Packages: [] }];
      },
      (r: Report) => {
        r.Results = [{ Class: "lang-pkgs", Packages: [{ Name: "x" }] }];
      },
      (r: Report) => {
        r.Metadata.OS = {};
      },
      (r: Report) => {
        r.Metadata.OS = undefined;
      },
      (r: Report) => {
        r.Metadata.OS = { Family: "debian", EOSL: true };
      },
      (r: Report) => {
        r.Metadata.OS = { Family: "unknown" };
      },
      (r: Report) => {
        r.Metadata.ImageID = `sha256:${"b".repeat(64)}`;
      },
    ]) {
      const report = base();
      change(report);
      variants.push(report);
    }
    for (const report of variants) expect(() => scanner.findings(report, IMAGE)).toThrow();
    expect(scanner.findings(base(), IMAGE)).toEqual([]);
  });

  test("an incomplete finding cannot silently qualify", () => {
    for (const key of ["VulnerabilityID", "PkgName", "InstalledVersion", "Severity"]) {
      const report = base();
      const item: Record<string, string> = vulnerability();
      delete item[key];
      report.Results[0] = { ...report.Results[0], Vulnerabilities: [item] };
      expect(() => scanner.findings(report, IMAGE)).toThrow("Incomplete");
    }
  });

  test("findings are collected from every result, and a null list is empty", () => {
    const report = base();
    report.Results[0] = { ...report.Results[0], Vulnerabilities: [vulnerability()] };
    report.Results.push({ Class: "lang-pkgs", Vulnerabilities: [vulnerability("HIGH")] });
    report.Results.push({ Class: "lang-pkgs", Packages: undefined, Vulnerabilities: undefined });
    expect(scanner.findings(report, IMAGE).length).toBe(2);
  });

  test("every fixable severity blocks and unfixed findings are retained", () => {
    const report = base();
    report.Results[0] = {
      ...report.Results[0],
      Vulnerabilities: [
        ...["LOW", "MEDIUM", "HIGH", "CRITICAL"].map((s) => vulnerability(s)),
        vulnerability("HIGH", ""),
        vulnerability("LOW", "   "),
      ],
    };
    const directory = folder();
    const saved = { ...process.env };
    try {
      Object.assign(process.env, { TRIVY_IGNORE_UNFIXED: "true", TRIVY_SEVERITY: "LOW" });
      spy(console, "log").mockImplementation(() => {});
      const run = spy(docker, "command").mockImplementation(
        (command: string[], options: { cwd: string; env: Record<string, string> }) => {
          expect(command.at(-1)).toBe(IMAGE);
          expect(command.slice(0, 3)).toEqual(["trivy", "image", "--scanners"]);
          expect(options.cwd).toBe(directory);
          expect(Object.keys(options.env).some((k) => k.startsWith("TRIVY_"))).toBe(false);
          expect(options.env.PATH).toBe(process.env.PATH as string);
          for (const [flag, value] of [
            ["--ignorefile", join(directory, "empty.ignore")],
            ["--config", join(directory, "empty.yaml")],
            ["--output", join(directory, "community.json")],
            ["--image-src", "docker"],
            ["--format", "json"],
          ]) {
            expect(command[command.indexOf(flag as string) + 1]).toBe(value as string);
          }
          expect(command).toContain("--list-all-pkgs");
          writeFileSync(join(directory, "community.json"), JSON.stringify(report));
          return "";
        },
      );
      const result = scanner.scan("community", IMAGE, directory);
      expect(run).toHaveBeenCalledTimes(1);
      expect(result).toEqual({
        image_id: IMAGE,
        findings: 6,
        by_severity: { LOW: 2, MEDIUM: 1, HIGH: 2, CRITICAL: 1 },
        fixable: 4,
        report: "community.json",
      });
    } finally {
      for (const key of Object.keys(process.env)) if (!(key in saved)) delete process.env[key];
      rmSync(directory, { recursive: true, force: true });
    }
  });

  test("a failure in either edition blocks even if the other is clean", () => {
    for (const failure of [new Error("invalid report"), new CommandError(["trivy"], 1)]) {
      const root = folder();
      const original = scanner.root;
      try {
        scanner.root = root;
        spy(docker, "output").mockImplementation(() => IMAGE);
        let calls = 0;
        spy(scanner, "scan").mockImplementation(() => {
          calls++;
          if (calls === 1) throw failure;
          return { fixable: 0 };
        });
        expect(() => scanner.main()).toThrow("Image scan failed");
        expect(calls).toBe(2);
        const parent = join(root, "target/ci/image-security");
        const [run] = readdirSync(parent);
        const summary = JSON.parse(
          readFileSync(join(parent, run as string, "summary.json"), "utf8"),
        );
        expect(summary.errors.length).toBe(1);
        expect(summary.errors[0]).toStartWith("community: ");
        expect(Object.keys(summary.editions)).toEqual(["enterprise"]);
      } finally {
        scanner.root = original;
        rmSync(root, { recursive: true, force: true });
      }
    }
  });

  test("a fixable finding fails the complete gate", () => {
    const root = folder();
    const original = scanner.root;
    try {
      scanner.root = root;
      const output = spy(docker, "output").mockImplementation(() => IMAGE);
      let calls = 0;
      spy(scanner, "scan").mockImplementation(() => ({ fixable: calls++ === 0 ? 0 : 1 }));
      expect(() => scanner.main()).toThrow("Fixable image vulnerabilities");
      // Both identities are pinned before the first scan.
      expect(output.mock.calls.slice(0, 2)).toEqual([
        ["docker", "image", "inspect", "--format", "{{.Id}}", "cognigraph:ci"],
        ["docker", "image", "inspect", "--format", "{{.Id}}", "cognigraph:ci-enterprise"],
      ]);
    } finally {
      scanner.root = original;
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("a clean pair passes and records the scanner", () => {
    const root = folder();
    const original = scanner.root;
    try {
      scanner.root = root;
      spy(console, "log").mockImplementation(() => {});
      spy(docker, "output").mockImplementation((...args: string[]) =>
        args[0] === "trivy" ? '{"Version":"synthetic"}' : IMAGE,
      );
      const scan = spy(scanner, "scan").mockImplementation(() => ({ fixable: 0 }));
      scanner.main();
      expect(scan.mock.calls.map((c) => [c[0], c[1]])).toEqual([
        ["community", IMAGE],
        ["enterprise", IMAGE],
      ]);
      const parent = join(root, "target/ci/image-security");
      const [run] = readdirSync(parent);
      const directory = join(parent, run as string);
      expect(run).toStartWith("run-");
      expect(readFileSync(join(directory, "scanner.json"), "utf8")).toBe('{"Version":"synthetic"}');
      expect(readFileSync(join(directory, "empty.yaml"), "utf8")).toBe("{}\n");
      expect(readFileSync(join(directory, "empty.ignore"), "utf8")).toBe("");
    } finally {
      scanner.root = original;
      rmSync(root, { recursive: true, force: true });
    }
  });
});

describe("runtime inventory", () => {
  // The binaries are static, so the image must ship no C library, compiler runtime or OpenSSL.
  function report(...packages: Record<string, string>[]) {
    const value = base();
    value.Results[0] = {
      ...value.Results[0],
      Packages: [{ Name: "base-files", SrcName: "base-files" }, ...packages],
    };
    return value;
  }

  test("an image that carries a C library does not qualify", () => {
    for (const p of [
      { Name: "libc6", SrcName: "glibc" },
      { Name: "libc-bin", SrcName: "glibc" },
      { Name: "musl", SrcName: "musl" },
      { Name: "musl-utils", SrcName: "musl" },
      { Name: "renamed-by-a-transition", SrcName: "glibc" },
      // An inventory without source names is judged by the binary name.
      { Name: "libc6" },
      { Name: "libc6-amd64-cross" },
      { Name: "libc-bin" },
      { Name: "musl" },
      { Name: "glibc" },
    ]) {
      expect(() => scanner.findings(report(p as Record<string, string>), IMAGE)).toThrow(
        "C library",
      );
    }
  });

  test("an image that carries the compiler runtime does not qualify", () => {
    for (const p of [
      { Name: "libgcc-s1", SrcName: "gcc-14" },
      { Name: "gcc-14-base", SrcName: "gcc-14" },
      { Name: "libstdc++6", SrcName: "gcc-15" },
      { Name: "libgomp1", SrcName: "gcc-14" },
      { Name: "x", SrcName: "gcc" },
      { Name: "libgcc-s1" },
      { Name: "gcc-14-base" },
      { Name: "libstdc++6" },
      { Name: "libgcc" },
    ]) {
      expect(() => scanner.findings(report(p as Record<string, string>), IMAGE)).toThrow(
        "compiler runtime",
      );
    }
  });

  test("every refused package is named once, in order", () => {
    const value = report(
      { Name: "libssl3t64", SrcName: "openssl" },
      { Name: "libc6", SrcName: "glibc" },
      { Name: "libgcc-s1", SrcName: "gcc-14" },
    );
    value.Results.push({ Class: "os-pkgs", Packages: [{ Name: "libc6", SrcName: "glibc" }] });
    let message = "";
    try {
      scanner.findings(value, IMAGE);
    } catch (error) {
      message = (error as Error).message;
    }
    expect(message.match(/libc6/g)?.length).toBe(1);
    expect(message).toContain("C library libc6; compiler runtime libgcc-s1; OpenSSL libssl3t64");
  });

  test("names within one kind are sorted", () => {
    expect(() =>
      scanner.findings(report({ Name: "musl" }, { Name: "libc6" }, { Name: "libc-bin" }), IMAGE),
    ).toThrow("C library libc-bin, libc6, musl");
  });

  test("the static base inventory passes", () => {
    const value = report(
      ...["ca-certificates", "media-types", "netbase", "tzdata"].map((n) => ({
        Name: n,
        SrcName: n,
      })),
      { Name: "tzdata-legacy", SrcName: "tzdata" },
    );
    expect(scanner.findings(value, IMAGE)).toEqual([]);
  });

  test("an image that carries OpenSSL does not qualify", () => {
    for (const p of [
      { Name: "libssl3t64", SrcName: "openssl" },
      { Name: "openssl", SrcName: "openssl" },
      { Name: "openssl-provider-legacy", SrcName: "openssl" },
      { Name: "renamed-by-a-transition", SrcName: "openssl" },
      { Name: "libssl3t64" },
      { Name: "libssl1.1" },
      { Name: "openssl" },
    ]) {
      expect(() => scanner.findings(report(p as Record<string, string>), IMAGE)).toThrow("OpenSSL");
    }
  });

  test("OpenSSL in a second result is found", () => {
    const value = report();
    value.Results.push({
      Class: "os-pkgs",
      Packages: [{ Name: "libssl3t64", SrcName: "openssl" }],
    });
    expect(() => scanner.findings(value, IMAGE)).toThrow("OpenSSL");
  });

  test("packages that only resemble a refused one pass", () => {
    const value = report(
      { Name: "ca-certificates", SrcName: "ca-certificates" },
      { Name: "libcap2", SrcName: "libcap2" },
      { Name: "libc", SrcName: "unrelated" },
      { Name: "gcc-cross-notes", SrcName: "unrelated" },
      { Name: "musllike", SrcName: "unrelated" },
      { Name: "libssh2-1", SrcName: "libssh2" },
      { Name: "libssl-doc-reader", SrcName: "unrelated" },
      { Name: "opensslish", SrcName: "unrelated" },
      { Name: "x", SrcName: "glibc-doc" },
      { Name: "y", SrcName: "xopenssl" },
    );
    expect(scanner.findings(value, IMAGE)).toEqual([]);
  });
});
