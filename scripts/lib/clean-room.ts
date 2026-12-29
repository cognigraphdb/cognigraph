// A clean room on macOS: a copy of the working tree in a temporary folder, and
// the system's own sandbox around everything that runs there. A build in it has
// the Rust toolchain, Apple's command-line tools and the crates of Cargo.lock,
// and nothing else that happens to be installed on the machine.
//
// It is not another machine: the version of macOS and Apple's tools are those
// of the host. `prove` tries every rule before the room is used, because a rule
// that does not match anything is accepted without a word.
import {
  copyFileSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readlinkSync,
  realpathSync,
  rmSync,
  symlinkSync,
} from "node:fs";
import { homedir, tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { candidateFiles } from "../check-public-distribution";

const SANDBOX = "/usr/bin/sandbox-exec";
/** Where people, Homebrew, MacPorts and installers put things. */
const INSTALLED = ["/Users", "/opt", "/usr/local", "/Applications"];
const SYSTEM_PATH = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"];

export type Room = {
  /** Everything the room may write, removed when it closes. */
  directory: string;
  /** The copy of the working tree. */
  source: string;
  /** The tree it was copied from, which the room cannot see. */
  root: string;
  hidden: string[];
  profile: string;
  env: Record<string, string>;
  command: (command: string[]) => string[];
};

/** Copies the files Git knows or would add, as they are now, and no ignored one. */
export function copyTree(root: string, target: string): void {
  for (const path of candidateFiles(root)) {
    const from = join(root, path);
    const found = lstatSync(from, { throwIfNoEntry: false });
    // Removed but still tracked, or a repository of its own inside this one.
    if (!found || found.isDirectory()) continue;
    const to = join(target, path);
    mkdirSync(dirname(to), { recursive: true });
    if (found.isSymbolicLink()) symlinkSync(readlinkSync(from), to);
    else copyFileSync(from, to);
  }
}

function output(command: string[], cwd: string, env = process.env): string {
  const result = Bun.spawnSync(command, { cwd, env, stdout: "pipe", stderr: "pipe" });
  if (result.exitCode !== 0) throw new Error(`${command.join(" ")}: ${result.stderr}`);
  return result.stdout.toString().trim();
}

/** Later rules win over earlier ones. */
function rules(directory: string, hidden: string[], readable: string[]): string {
  const under = (paths: string[]) => paths.map((p) => `(subpath ${JSON.stringify(p)})`).join(" ");
  return [
    "(version 1)",
    "(allow default)",
    `(deny file-read-data process-exec* ${under(hidden)})`,
    "(deny file-write*)",
    "(deny network-outbound)",
    `(allow file-read-data process-exec* ${under(readable)})`,
    `(allow file-read* file-write* process-exec* ${under([directory])})`,
    `(allow file-write* ${under(["/dev"])})`,
    `(allow network-outbound (remote ip "localhost:*") (remote unix-socket ${under([directory])}))`,
  ].join("\n");
}

function open(root: string, home: string): Room {
  if (!existsSync(SANDBOX)) {
    throw new Error(`${SANDBOX} is missing: the clean room needs the sandbox of macOS`);
  }
  const directory = realpathSync(mkdtempSync(join(tmpdir(), "cg-clean-room-")));
  try {
    const source = join(directory, "source");
    copyTree(root, source);
    for (const name of ["home", "tmp", "cargo/registry"]) {
      mkdirSync(join(directory, name), { recursive: true });
    }
    // The packages as they were downloaded; Cargo unpacks them in the room.
    const registry = join(process.env.CARGO_HOME ?? join(homedir(), ".cargo"), "registry");
    const downloaded = ["cache", "index"].map((n) => join(registry, n)).filter(existsSync);
    for (const path of downloaded) {
      symlinkSync(
        realpathSync(path),
        join(directory, "cargo", path.slice(dirname(registry).length)),
      );
    }
    const toolchain = realpathSync(output(["rustc", "--print", "sysroot"], root));
    // What the system has selected, as the room does not know DEVELOPER_DIR. Xcode
    // keeps parts of its tools beside that folder, so all of the app is needed.
    const selected = realpathSync(output(["/usr/bin/xcode-select", "-p"], root, {}));
    const developer = selected.replace(/(\.app)\/.*$/, "$1");
    const readable = [toolchain, developer, realpathSync(process.execPath)];
    const hidden = [...new Set([...INSTALLED, realpathSync(home), realpathSync(root)])];
    const profile = rules(directory, hidden, [
      ...readable,
      ...downloaded.map((path) => realpathSync(path)),
    ]);
    return {
      directory,
      source,
      root: realpathSync(root),
      hidden,
      profile,
      env: {
        HOME: join(directory, "home"),
        TMPDIR: join(directory, "tmp"),
        CARGO_HOME: join(directory, "cargo"),
        CARGO_NET_OFFLINE: "true",
        LANG: "C.UTF-8",
        PATH: [join(toolchain, "bin"), ...SYSTEM_PATH].join(":"),
      },
      command: (command) => [SANDBOX, "-p", profile, ...command],
    };
  } catch (error) {
    rmSync(directory, { recursive: true, force: true });
    throw error;
  }
}

/** Tries what the room must refuse. Each attempt has to fail for that reason. */
export function prove(room: Room): void {
  const outside = `${room.directory}-outside`;
  const attempts: [string, string[]][] = [
    ...room.hidden
      .filter((path) => existsSync(path))
      .map((path): [string, string[]] => [`read ${path}`, ["/bin/ls", path]]),
    ["write outside its folder", ["/usr/bin/touch", outside]],
    // An address kept for documentation: nothing answers there. A sandbox that
    // refuses says so at once, and an open one would try until the time is up.
    ["connect to the network", ["/bin/bash", "-c", "exec 3<>/dev/tcp/192.0.2.1/9"]],
  ];
  try {
    for (const [what, command] of attempts) {
      const result = Bun.spawnSync([SANDBOX, "-p", room.profile, ...command], {
        cwd: room.source,
        env: room.env,
        stdout: "ignore",
        stderr: "pipe",
        timeout: 2_000,
      });
      if (result.exitCode === 0 || !result.stderr.includes("Operation not permitted")) {
        throw new Error(`the clean room lets a build ${what}`);
      }
    }
  } finally {
    rmSync(outside, { force: true });
  }
}

/** Runs a command in the room; its output goes where the caller's goes. */
export async function runIn(room: Room, command: string[]): Promise<void> {
  // A group of its own, so that an interruption reaches all it has started.
  const child = Bun.spawn(room.command(command), {
    cwd: room.source,
    env: room.env,
    stdin: "ignore",
    stdout: "inherit",
    stderr: "inherit",
    detached: true,
  });
  const stop = () => {
    try {
      process.kill(-child.pid, "SIGKILL");
    } catch {
      // It has ended by itself.
    }
  };
  // Before the room is removed, which listens to the same event.
  process.prependListener("exit", stop);
  try {
    const code = await child.exited;
    if (code !== 0) throw new Error(`the clean room's command ended with ${code}`);
  } finally {
    process.off("exit", stop);
    stop();
  }
}

/** Opens a room for `root`, and removes it whatever happens to `work`. */
export async function inCleanRoom<T>(
  root: string,
  work: (room: Room) => Promise<T>,
  { home = homedir() }: { home?: string } = {},
): Promise<T> {
  const room = open(root, home);
  const remove = () =>
    rmSync(room.directory, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  const interrupted = () => process.exit(1);
  process.on("exit", remove);
  process.on("SIGINT", interrupted);
  process.on("SIGTERM", interrupted);
  try {
    return await work(room);
  } finally {
    process.off("exit", remove);
    process.off("SIGINT", interrupted);
    process.off("SIGTERM", interrupted);
    remove();
  }
}
