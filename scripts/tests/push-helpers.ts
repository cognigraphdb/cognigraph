// A disposable candidate checkout with a real bare remote, as the push gate
// tests use it: Cargo.toml, Cargo.lock and CHANGELOG.md at one version.
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

export const ZERO = "0".repeat(40);

export class Checkout {
  readonly temp = realpathSync(mkdtempSync(join(tmpdir(), "push-gate-")));
  readonly root = join(this.temp, "checkout");
  readonly remote = join(this.temp, "remote.git");

  constructor(options: { bareBranch?: boolean } = {}) {
    mkdirSync(this.root);
    this.git("init", "-q", "-b", "main");
    this.git("config", "user.email", "qa@example.invalid");
    this.git("config", "user.name", "Synthetic QA");
    this.git("config", "core.autocrlf", "false");
    const bare = [
      "git",
      "init",
      "-q",
      "--bare",
      ...(options.bareBranch === false ? [] : ["-b", "main"]),
    ];
    Bun.spawnSync([...bare, this.remote]);
    this.git("remote", "add", "origin", this.remote);
  }

  git(...args: string[]): string {
    const result = Bun.spawnSync(["git", ...args], { cwd: this.root });
    if (result.exitCode) throw new Error(`git ${args.join(" ")}: ${result.stderr.toString()}`);
    return result.stdout.toString().trim();
  }

  write(relative: string, text: string): void {
    const path = join(this.root, relative);
    mkdirSync(join(path, ".."), { recursive: true });
    writeFileSync(path, text);
  }

  writeVersion(version: string, day = "2026-01-02"): void {
    this.write("Cargo.toml", `[workspace.package]\nversion = "${version}"\n`);
    this.write("Cargo.lock", `[[package]]\nname = "cognigraph-core"\nversion = "${version}"\n`);
    this.write(
      "CHANGELOG.md",
      `# Changelog\n\n## v${version} - ${day}\n\n- Synthetic candidate.\n`,
    );
  }

  commit(message: string): string {
    this.git("add", "--all");
    this.git("commit", "-qm", message);
    return this.git("rev-parse", "HEAD");
  }

  remove(): void {
    rmSync(this.temp, { recursive: true, force: true });
  }
}
