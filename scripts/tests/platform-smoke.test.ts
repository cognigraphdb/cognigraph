// Host-platform binary smoke: build identity, ordering and report completeness.
import { describe, expect, test } from "bun:test";
import {
  accessSync,
  chmodSync,
  constants,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { build, host, run, validateReport } from "../check-platform-smoke";
import { rejects } from "./rejects";

function folder(): string {
  return mkdtempSync(join(tmpdir(), "cg-platform-test-"));
}

function artifact(name: string, executable: string, kind = "bin"): string {
  return JSON.stringify({
    reason: "compiler-artifact",
    target: { name, kind: [kind] },
    executable,
  });
}

describe("host", () => {
  test("platform names follow the Docker convention", () => {
    for (const [system, machine, expected] of [
      ["darwin", "arm64", "darwin/arm64"],
      ["linux", "aarch64", "linux/arm64"],
      ["linux", "x86_64", "linux/amd64"],
      ["linux", "x64", "linux/amd64"],
      ["darwin", "x86_64", "darwin/amd64"],
      ["Linux", "AMD64", "linux/amd64"],
      ["freebsd", "riscv64", "freebsd/riscv64"],
    ]) {
      expect(host(system as string, machine as string)).toBe(expected as string);
    }
  });
});

describe("build", () => {
  test("both binaries come from Cargo and the Enterprise feature is explicit", () => {
    const root = folder();
    try {
      for (const name of ["server-bin", "cli-bin"]) {
        writeFileSync(join(root, name), "#!/bin/sh\n");
        chmodSync(join(root, name), 0o644);
      }
      const lines = [
        artifact("cognigraph-server", join(root, "server-bin")),
        artifact("cognigraph", join(root, "cli-bin")),
        JSON.stringify({ reason: "build-finished", success: true }),
      ].join("\n");
      const commands: string[][] = [];
      const cargo = (command: string[]) => {
        commands.push(command);
        return lines;
      };
      const binaries = build("enterprise", join(root, "out"), cargo);
      const command = commands[0] as string[];
      expect(command.slice(0, 5)).toEqual([
        "cargo",
        "build",
        "--locked",
        "--release",
        "--no-default-features",
      ]);
      expect(command[command.indexOf("--features") + 1]).toBe("enterprise");
      expect(command).toContain("cognigraph-server");
      expect(command).toContain("cognigraph-cli");
      expect(binaries).toEqual({
        server: join(root, "out/cognigraph-server"),
        cli: join(root, "out/cognigraph"),
      });
      for (const path of Object.values(binaries)) accessSync(path, constants.X_OK);
      build("community", join(root, "community"), cargo);
      expect(commands[1]).not.toContain("--features");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  test("missing or ambiguous executables are refused", () => {
    const root = folder();
    try {
      writeFileSync(join(root, "server-bin"), "");
      const onlyServer = artifact("cognigraph-server", join(root, "server-bin"));
      const twice = [onlyServer, onlyServer, artifact("cognigraph", join(root, "server-bin"))].join(
        "\n",
      );
      const library = artifact("cognigraph", join(root, "server-bin"), "lib");
      for (const stdout of [onlyServer, twice, "", [onlyServer, library].join("\n")]) {
        expect(() => build("community", join(root, "out"), () => stdout)).toThrow("exactly one");
      }
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

describe("run", () => {
  const binaries = { server: "s", cli: "c" };
  const steps = {
    host: () => "darwin/arm64",
    toolchain: () => "rustc synthetic",
    build: () => binaries,
  };

  test("a failed build stops before any smoke and writes no report", async () => {
    const dir = folder();
    try {
      let smoked = 0;
      (
        await rejects(
          run(dir, {
            ...steps,
            build: () => {
              throw new Error("synthetic failed build");
            },
            smoke: async () => {
              smoked++;
              return { edition: "community", checks: 1, binary_sha256: {} };
            },
          }),
        )
      ).toThrow("failed build");
      expect(smoked).toBe(0);
      expect(readdirSync(dir)).toEqual([]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("a failed Community smoke stops the Enterprise build", async () => {
    const dir = folder();
    try {
      const built: string[] = [];
      (
        await rejects(
          run(dir, {
            ...steps,
            build: (edition: string) => {
              built.push(edition);
              return binaries;
            },
            smoke: async () => {
              throw new Error("synthetic failed check");
            },
          }),
        )
      ).toThrow("failed check");
      expect(built).toEqual(["community"]);
      expect(readdirSync(dir)).toEqual([]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("the report names the platform, the version and both editions", async () => {
    const dir = folder();
    try {
      const output = join(dir, "nested", "platform");
      const path = await run(output, {
        ...steps,
        smoke: async (_binaries: unknown, edition: string) => ({
          edition,
          checks: 9,
          binary_sha256: {},
        }),
      });
      expect(path).toBe(join(output, "darwin-arm64.json"));
      const report = JSON.parse(readFileSync(path, "utf8"));
      expect(report.platform).toBe("darwin/arm64");
      expect(report.check).toBe("platform-smoke");
      expect(report.toolchain).toBe("rustc synthetic");
      // Only the caller that has opened a clean room may say so.
      expect(report.clean_room).toBe(false);
      expect(report.version).toMatch(/^\d+\.\d+\.\d+$/);
      expect(report.editions.map((e: { edition: string }) => e.edition)).toEqual([
        "community",
        "enterprise",
      ]);
      validateReport(path);
      for (const broken of [
        { ...report, editions: report.editions.slice(0, 1) },
        { ...report, editions: [...report.editions].reverse() },
        { ...report, editions: [report.editions[0], { ...report.editions[1], checks: 0 }] },
        { ...report, platform: "" },
        { ...report, version: undefined },
      ]) {
        writeFileSync(path, JSON.stringify(broken));
        expect(() => validateReport(path)).toThrow("both editions");
      }
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
