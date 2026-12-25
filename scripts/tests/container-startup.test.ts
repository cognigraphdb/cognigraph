// Packaged-container helpers: process status, packaged files, console assets and cleanup.
import { afterEach, describe, expect, spyOn, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { HELPER as HARNESS_HELPER } from "../../docs/verification/harnesses/runtime-build-comparison";
import { consoleAssets, isolatedEnv, startup } from "../check-container-startup";
import {
  CommandError,
  closedToOthers,
  docker,
  HELPER,
  packagedFileNonempty,
  statusField,
  tarMembers,
} from "../lib/docker";
import { rejects } from "./rejects";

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

/** One ustar entry: a 512-byte header, then the data padded to 512 bytes. */
function entry(
  name: string,
  data: string | Uint8Array,
  type = "0",
  size?: number,
  mode = "644",
): Uint8Array {
  const body = typeof data === "string" ? new TextEncoder().encode(data) : data;
  const header = new Uint8Array(512);
  const put = (text: string, at: number) => header.set(new TextEncoder().encode(text), at);
  put(name, 0);
  put(`${mode.padStart(7, "0")}\0`, 100);
  put(`${(size ?? body.length).toString(8).padStart(11, "0")}\0`, 124);
  put(type, 156);
  put("ustar\x0000", 257);
  const padded = new Uint8Array(Math.ceil(body.length / 512) * 512);
  padded.set(body);
  const out = new Uint8Array(512 + padded.length);
  out.set(header);
  out.set(padded, 512);
  return out;
}
function archive(...entries: Uint8Array[]): Uint8Array {
  const total = entries.reduce((n, e) => n + e.length, 0) + 1024;
  const out = new Uint8Array(total);
  let at = 0;
  for (const e of entries) {
    out.set(e, at);
    at += e.length;
  }
  return out;
}
function pax(records: Record<string, string>): string {
  return Object.entries(records)
    .map(([key, value]) => {
      const line = ` ${key}=${value}\n`;
      let length = line.length + 1;
      while (`${length}${line}`.length !== length) length = `${length}${line}`.length;
      return `${length}${line}`;
    })
    .join("");
}

describe("process status", () => {
  const STATUS =
    "Name:\tcognigraph-serv\nUid:\t10001\t10001\t10001\t10001\nGroups:\t\nNStgid:\t1\nCapEff:\t0000000000000000\n";

  test("fields split and an empty field stays empty", () => {
    expect(statusField(STATUS, "Uid")).toEqual(Array(4).fill("10001"));
    expect(statusField(STATUS, "Groups")).toEqual([]);
    expect(statusField(STATUS, "CapEff")).toEqual(["0000000000000000"]);
    expect(() => statusField(STATUS, "NoNewPrivs")).toThrow("NoNewPrivs");
  });

  test("a name only matches at the start of a line and in full", () => {
    expect(() => statusField("XUid:\t0\n", "Uid")).toThrow("Uid");
    expect(() => statusField("Uids:\t0\n", "Uid")).toThrow("Uid");
    expect(statusField("Name:\tx\nGid: 5 6\n", "Gid")).toEqual(["5", "6"]);
  });
});

describe("packaged files", () => {
  test("a single non-empty regular file counts", () => {
    expect(packagedFileNonempty(archive(entry("LICENSE", "text")))).toBe(true);
    // Old-style regular files carry a NUL type.
    expect(packagedFileNonempty(archive(entry("LICENSE", "text", "\0")))).toBe(true);
  });

  test("an empty, missing, directory, link or repeated entry does not", () => {
    for (const bytes of [
      archive(entry("LICENSE", "")),
      archive(),
      new Uint8Array(),
      archive(entry("LICENSE/", "", "5")),
      archive(entry("LICENSE", "", "2")),
      archive(entry("LICENSE", "target", "2")),
      archive(entry("LICENSE", "data", "5")),
      archive(entry("LICENSE", "a"), entry("LICENSE", "b")),
    ]) {
      expect(packagedFileNonempty(bytes)).toBe(false);
    }
  });

  test("a file or folder that other users cannot open is named", () => {
    const folder = (mode: string) => entry("licenses/", "", "5", 0, mode);
    const file = (mode: string) => entry("licenses/LICENSE", "text", "0", 4, mode);
    expect(closedToOthers(archive(folder("755"), file("644")))).toEqual([]);
    // A folder has to be entered as well as listed.
    for (const mode of ["644", "750", "751", "754"]) {
      expect(closedToOthers(archive(folder(mode), file("644")))).toEqual(["licenses/"]);
    }
    expect(closedToOthers(archive(folder("755"), file("640")))).toEqual(["licenses/LICENSE"]);
    expect(() => closedToOthers(archive())).toThrow("empty");
  });

  test("extended headers are not members and their size applies to the next entry", () => {
    const header = entry("PaxHeader/LICENSE", pax({ path: "long/LICENSE", size: "4" }), "x");
    expect(tarMembers(archive(header, entry("LICENSE", "1234", "0", 0), entry("B", "1")))).toEqual([
      { name: "long/LICENSE", type: "0", size: 4, mode: 0o644 },
      { name: "B", type: "0", size: 1, mode: 0o644 },
    ]);
    const attributes = entry("PaxHeader/LICENSE", pax({ "LIBARCHIVE.xattr.x": "eA==" }), "x");
    expect(packagedFileNonempty(archive(attributes, entry("LICENSE", "1234")))).toBe(true);
    const global = entry("pax_global_header", pax({ comment: "c" }), "g");
    expect(tarMembers(archive(global, entry("A", "1"), entry("B", "22")))).toEqual([
      { name: "A", type: "0", size: 1, mode: 0o644 },
      { name: "B", type: "0", size: 2, mode: 0o644 },
    ]);
  });

  test("data spanning several blocks is skipped exactly", () => {
    const big = "x".repeat(1500);
    expect(tarMembers(archive(entry("A", big), entry("B", "y")))).toEqual([
      { name: "A", type: "0", size: 1500, mode: 0o644 },
      { name: "B", type: "0", size: 1, mode: 0o644 },
    ]);
  });

  test("a truncated or malformed archive is refused", () => {
    const whole = archive(entry("A", "x".repeat(1500)));
    expect(() => tarMembers(whole.subarray(0, 900))).toThrow("truncated");
    const bad = entry("A", "x");
    bad.set(new TextEncoder().encode("zzzzzzzzzzz"), 124);
    expect(() => tarMembers(archive(bad))).toThrow("size");
    const partial = entry("A", "x");
    partial.set(new TextEncoder().encode("0000000001z"), 124);
    expect(() => tarMembers(archive(partial))).toThrow("size");
  });
});

describe("console", () => {
  test("bundle URLs are read from src and href, scripts required", () => {
    const html =
      '<html><head><link rel="stylesheet" href="/assets/index-a1.css"><script type="module" src="/assets/index-b2.js"></script><link rel="icon" href="/favicon.svg"></head></html>';
    expect(consoleAssets(html)).toEqual(["/assets/index-a1.css", "/assets/index-b2.js"]);
    expect(() => consoleAssets('<link href="/assets/a.css">')).toThrow("No bundled script");
    expect(() => consoleAssets("<html></html>")).toThrow("No bundled script");
  });

  test("an off-origin or relative bundle URL is refused", () => {
    for (const path of [
      "//cdn.example.test/a.js",
      "https://cdn.example.test/a.js",
      "assets/a.js",
    ]) {
      expect(() => consoleAssets(`<script src="${path}"></script>`)).toThrow("Non-local");
    }
  });
});

describe("isolated environment", () => {
  test("only the listed variables pass", () => {
    const env = isolatedEnv({
      PATH: "/bin",
      HOME: "/home/x",
      CI: "true",
      PLAYWRIGHT_BROWSERS_PATH: "/pw",
      COGNIGRAPH_ADMIN_PASSWORD: "leak",
      OPENAI_API_KEY: "leak",
      SHELL: "/bin/zsh",
    });
    expect(env).toEqual({
      PATH: "/bin",
      HOME: "/home/x",
      CI: "true",
      PLAYWRIGHT_BROWSERS_PATH: "/pw",
    });
  });
});

describe("startup", () => {
  test("an unsafe root start must exit non-zero with the mount-contract message", () => {
    const calls: string[][] = [];
    const reply = (code: string, stderr: string) => {
      spy(docker, "output").mockImplementation((...args: string[]) => {
        calls.push(args);
        return args[1] === "create" ? "probe" : "";
      });
      spy(docker, "command").mockImplementation(() => code);
      spy(docker, "raw").mockImplementation(() => ({ stdout: new Uint8Array(), stderr }));
    };
    reply("1", "Root startup requires an explicit mount");
    startup.rejected(["--user=0"], "sha256:image");
    expect(calls.at(-1)).toEqual(["docker", "rm", "--force", "--volumes", "probe"]);
    for (const [code, stderr] of [
      ["0", "Root startup requires an explicit mount"],
      ["1", "some other failure"],
    ] as const) {
      calls.length = 0;
      reply(code, stderr);
      expect(() => startup.rejected(["--user=0"], "sha256:image")).toThrow("not rejected");
      expect(calls.at(-1)).toEqual(["docker", "rm", "--force", "--volumes", "probe"]);
    }
  });

  test("a failure after the volume exists removes the container and the volume", async () => {
    const calls: string[][] = [];
    spy(docker, "output").mockImplementation((...args: string[]) => {
      calls.push(args);
      if (args[1] === "volume" && args[2] === "create") return "vol-1";
      return "";
    });
    spy(startup, "rejected").mockImplementation(() => {});
    spy(docker, "command").mockImplementation(() => "container-1");
    spy(startup, "origin").mockImplementation(async () => {
      throw new Error("Packaged server did not become ready");
    });
    (await rejects(startup.run("sha256:image", "community", false))).toThrow("ready");
    expect(calls.slice(-2)).toEqual([
      ["docker", "rm", "--force", "--volumes", "container-1"],
      ["docker", "volume", "rm", "vol-1"],
    ]);
  });

  test("secrets reach the container by name, never on the command line", async () => {
    spy(docker, "output").mockImplementation((...args: string[]) =>
      args[2] === "create" ? "vol-1" : "",
    );
    spy(startup, "rejected").mockImplementation(() => {});
    const create = spy(docker, "command").mockImplementation(() => "container-1");
    spy(startup, "origin").mockImplementation(async () => {
      throw new Error("stop");
    });
    for (const edition of ["community", "enterprise"]) {
      create.mockClear();
      (await rejects(startup.run("sha256:image", edition, false))).toThrow("stop");
      const [command, options] = create.mock.calls[0] as [
        string[],
        { env: Record<string, string> },
      ];
      const names = ["COGNIGRAPH_ADMIN_PASSWORD", "COGNIGRAPH_JWT_SECRET"];
      if (edition === "enterprise") names.push("COGNIGRAPH_HOST_ADMIN_PASSWORD");
      for (const name of names) {
        expect(command).toContain(name);
        expect(options.env[name]?.length).toBeGreaterThanOrEqual(32);
        expect(command.join(" ")).not.toContain(options.env[name] as string);
      }
      expect(command.includes("COGNIGRAPH_HOST_ADMIN_PASSWORD")).toBe(edition === "enterprise");
      expect(command).toContain("type=volume,source=vol-1,target=/data,volume-nocopy");
      expect(command.at(-1)).toBe("sha256:image");
    }
  });

  test("a container on another COGNIGRAPH_PORT must turn healthy and is always removed", async () => {
    const calls: string[][] = [];
    let health = "healthy";
    spy(docker, "output").mockImplementation((...args: string[]) => {
      calls.push(args);
      return args[1] === "inspect" ? health : "";
    });
    const create = spy(docker, "command").mockImplementation(() => "port-1");
    const origin = spy(startup, "origin").mockImplementation(async () => "http://127.0.0.1:1");
    const base = ["docker", "create", "--env", "COGNIGRAPH_JWT_SECRET"];
    await startup.healthyOnPort(base, "sha256:image", {}, 8080);
    expect(create.mock.calls[0]?.[0]).toEqual([
      ...base,
      "--publish",
      "127.0.0.1::8080",
      "--env",
      "COGNIGRAPH_PORT=8080",
      "sha256:image",
    ]);
    expect(origin.mock.calls[0]).toEqual(["port-1", 8080]);
    expect(calls.at(-1)).toEqual(["docker", "rm", "--force", "--volumes", "port-1"]);
    health = "unhealthy";
    calls.length = 0;
    (await rejects(startup.healthyOnPort(base, "sha256:image", {}, 8080))).toThrow(
      "HEALTHCHECK on port 8080 reported unhealthy",
    );
    expect(calls.at(-1)).toEqual(["docker", "rm", "--force", "--volumes", "port-1"]);
  });

  test("a command failure carries the command, never its output", () => {
    const error = new CommandError(["docker", "start", "x"], 125);
    expect(error.message).toBe("docker start x exited 125");
  });
});

describe("helper pin", () => {
  test("the load harness uses the same digest-pinned helper and pins none of its own", () => {
    const path = join(
      import.meta.dir,
      "../../docs/verification/harnesses/runtime-build-comparison.ts",
    );
    expect(HARNESS_HELPER).toBe(HELPER);
    expect(readFileSync(path, "utf8")).not.toContain("busybox:");
    expect(HELPER).toMatch(/^busybox:[0-9.]+@sha256:[0-9a-f]{64}$/);
  });
});
