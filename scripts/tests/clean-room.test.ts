// The clean room of the platform smoke: what it copies, what it hides and that
// a room with a hole is refused before anything is built in it.
import { afterEach, describe, expect, test } from "bun:test";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  readlinkSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { check } from "../check-platform-smoke";
import { copyTree, inCleanRoom, prove, type Room } from "../lib/clean-room";
import { rejects } from "./rejects";

const made: string[] = [];
afterEach(() => {
  for (const path of made.splice(0)) rmSync(path, { recursive: true, force: true });
});
function folder(): string {
  const path = realpathSync(mkdtempSync(join(tmpdir(), "cg-room-test-")));
  made.push(path);
  return path;
}

function git(root: string, ...command: string[]): void {
  const result = Bun.spawnSync(["git", ...command], { cwd: root, stderr: "pipe" });
  if (result.exitCode !== 0) throw new Error(result.stderr.toString());
}

/** A repository with tracked, new, changed, removed and ignored files. */
function repository(): string {
  const root = folder();
  git(root, "init", "-q");
  mkdirSync(join(root, "deep/er"), { recursive: true });
  writeFileSync(join(root, ".gitignore"), "secret.env\ntarget/\n");
  writeFileSync(join(root, "deep/er/kept.txt"), "before");
  writeFileSync(join(root, "removed.txt"), "gone");
  writeFileSync(join(root, "run.sh"), "#!/bin/sh\n");
  chmodSync(join(root, "run.sh"), 0o755);
  symlinkSync("deep/er/kept.txt", join(root, "link"));
  git(root, "add", "-A");
  rmSync(join(root, "removed.txt"));
  writeFileSync(join(root, "deep/er/kept.txt"), "after");
  writeFileSync(join(root, "new file.txt"), "new");
  writeFileSync(join(root, "secret.env"), "KEY=1");
  mkdirSync(join(root, "target"));
  writeFileSync(join(root, "target/old"), "built before");
  return root;
}

describe("the copy", () => {
  test("has the files of the working tree as they are and none that Git ignores", () => {
    const root = repository();
    const target = join(folder(), "source");
    copyTree(root, target);
    expect(readdirSync(target).sort()).toEqual([
      ".gitignore",
      "deep",
      "link",
      "new file.txt",
      "run.sh",
    ]);
    expect(readFileSync(join(target, "deep/er/kept.txt"), "utf8")).toBe("after");
    expect(lstatSync(join(target, "run.sh")).mode & 0o777).toBe(0o755);
    expect(readlinkSync(join(target, "link"))).toBe("deep/er/kept.txt");
  });
});

describe("where the smoke runs", () => {
  const steps = () => {
    const ran: string[] = [];
    return {
      ran,
      here: async () => {
        ran.push("here");
        return "";
      },
      room: async () => {
        ran.push("room");
        return "";
      },
    };
  };

  test("in a clean room on macOS, in place elsewhere and when it is asked to", async () => {
    for (const [platform, args, expected] of [
      ["darwin", [], "room"],
      ["darwin", ["--output", "x"], "room"],
      ["darwin", ["--here"], "here"],
      ["linux", [], "here"],
    ] as const) {
      const s = steps();
      await check("out", [...args], { ...s, platform });
      expect(s.ran, `${platform} ${args.join(" ")}`).toEqual([expected]);
    }
  });
});

// `sandbox-exec` exists on macOS only, and the room with it.
describe.skipIf(process.platform !== "darwin")("the room", () => {
  const run = (room: Room, ...command: string[]) => {
    const r = Bun.spawnSync(room.command(command), {
      cwd: room.source,
      env: room.env,
      stdout: "pipe",
      stderr: "pipe",
      timeout: 5_000,
    });
    return { code: r.exitCode, text: `${r.stdout}${r.stderr}` };
  };
  const REFUSED = "Operation not permitted";

  test("is sealed: no home, no repository, no Homebrew, no network, no writing outside", async () => {
    const root = repository();
    const home = folder();
    writeFileSync(join(home, "note"), "private");
    copyFileSync("/bin/echo", join(home, "tool"));
    chmodSync(join(home, "tool"), 0o755);
    const outside = folder();
    await inCleanRoom(
      root,
      async (room) => {
        prove(room);
        for (const command of [
          ["/bin/cat", join(home, "note")],
          ["/bin/ls", home],
          [join(home, "tool"), "ran"],
          ["/bin/cat", join(root, "secret.env")],
          ["/bin/ls", root],
          ["/usr/bin/touch", join(outside, "written")],
          ["/bin/bash", "-c", "exec 3<>/dev/tcp/192.0.2.1/9"],
        ]) {
          const r = run(room, ...command);
          expect(r.text, command.join(" ")).toContain(REFUSED);
          expect(r.code, command.join(" ")).not.toBe(0);
        }
        expect(readdirSync(outside)).toEqual([]);
      },
      { home },
    );
  });

  test("has its sources, its own home and temporary folder, the toolchain and loopback", async () => {
    const root = repository();
    const server = Bun.serve({ port: 0, hostname: "127.0.0.1", fetch: () => new Response("here") });
    try {
      await inCleanRoom(root, async (room) => {
        expect(run(room, "/bin/cat", "deep/er/kept.txt").text).toBe("after");
        const own = run(room, "/bin/sh", "-c", 'touch "$HOME/a" "$TMPDIR/b" c && echo written');
        expect(own.text).toBe("written\n");
        expect(run(room, "cargo", "--version").text).toMatch(/^cargo \d/);
        expect(run(room, "rustc", "--version").text).toMatch(/^rustc \d/);
        expect(run(room, "/usr/bin/xcrun", "--find", "clang").text).toContain("clang");
        const bun = run(room, process.execPath, "-e", "console.log(6 * 7)");
        expect(bun.text).toBe("42\n");
        const child = Bun.spawn(room.command(["/usr/bin/curl", "-sS", String(server.url)]), {
          env: room.env,
          stdout: "pipe",
        });
        expect(await new Response(child.stdout).text()).toBe("here");
      });
    } finally {
      await server.stop(true);
    }
  });

  test("gets no setting of the caller", async () => {
    process.env.CG_ROOM_TEST_SECRET = "synthetic";
    try {
      await inCleanRoom(repository(), async (room) => {
        const names = run(room, "/usr/bin/env")
          .text.trim()
          .split("\n")
          .map((line) => line.split("=")[0]);
        expect(names.sort()).toEqual([
          "CARGO_HOME",
          "CARGO_NET_OFFLINE",
          "HOME",
          "LANG",
          "PATH",
          "TMPDIR",
        ]);
        for (const part of (room.env.PATH ?? "").split(":").slice(1)) {
          expect(["/usr/bin", "/bin", "/usr/sbin", "/sbin"]).toContain(part);
        }
      });
    } finally {
      delete process.env.CG_ROOM_TEST_SECRET;
    }
  });

  test("is refused when it has a hole", async () => {
    const home = folder();
    await inCleanRoom(
      repository(),
      async (room) => {
        prove(room);
        for (const [hole, rule] of [
          ["read", `(allow file-read-data (subpath ${JSON.stringify(home)}))`],
          ["read", `(allow file-read-data (subpath ${JSON.stringify(room.root)}))`],
          ["write", "(allow file-write*)"],
          ["connect", "(allow network-outbound)"],
        ] as const) {
          expect(() => prove({ ...room, profile: `${room.profile}\n${rule}` }), rule).toThrow(
            `the clean room lets a build ${hole}`,
          );
        }
      },
      { home },
    );
  });

  test("goes away afterwards, also when what runs in it fails", async () => {
    let seen = "";
    (
      await rejects(
        inCleanRoom(repository(), async (room) => {
          seen = room.directory;
          expect(existsSync(seen)).toBe(true);
          throw new Error("synthetic failure");
        }),
      )
    ).toThrow("synthetic failure");
    expect(existsSync(seen)).toBe(false);
  });

  test("goes away when it is interrupted, after everything that runs in it", async () => {
    // It fills its home, so that removing the room takes a while, and tells when
    // a part of the room is gone while it is still there itself.
    const inside = `mkdir "$HOME/many" && cd "$HOME/many" && touch {1..4000} "$TMPDIR/a" "$HOME/b"
      echo "$$ $CARGO_HOME"
      while [ -e "$TMPDIR/a" ] && [ -e "$HOME/b" ] && [ -e "$CARGO_HOME" ]; do :; done
      echo "removed too early"`;
    const script = `
      import { inCleanRoom, runIn } from ${JSON.stringify(join(import.meta.dir, "../lib/clean-room"))};
      await inCleanRoom(${JSON.stringify(repository())}, (room) =>
        runIn(room, ["/bin/bash", "-c", ${JSON.stringify(inside)}]));`;
    const child = Bun.spawn([process.execPath, "-e", script], { stdout: "pipe", stderr: "pipe" });
    const reader = child.stdout.getReader();
    const line = new TextDecoder().decode((await reader.read()).value).trim();
    const [pid, cargo] = [Number(line.split(" ")[0]), line.slice(line.indexOf(" ") + 1)];
    expect(existsSync(cargo)).toBe(true);
    child.kill("SIGTERM");
    expect(await child.exited).toBe(1);
    expect((await reader.read()).value).toBeUndefined();
    expect(existsSync(dirname(cargo))).toBe(false);
    expect(() => process.kill(pid, 0)).toThrow();
  });
});
