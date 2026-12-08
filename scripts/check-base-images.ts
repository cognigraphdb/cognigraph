// Base image freshness: every FROM in the Dockerfile is pinned by digest, and
// a pin whose tag now resolves to another digest is reported. Read-only.
// Usage: bun scripts/check-base-images.ts
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

export type Pin = { image: string; tag: string; digest: string; line: number };
export type Resolver = (ref: string) => Promise<string>;

const FROM = /^FROM\s+(?:--platform=\S+\s+)?(\S+)(?:\s+AS\s+(\S+))?\s*$/i;
const TAG = /^\w[\w.-]{0,127}$/;
const DIGEST = /^sha256:[0-9a-f]{64}$/;

/** The pinned base images, in order; a FROM naming an earlier stage is skipped. */
export function parsePins(dockerfile: string): Pin[] {
  const stages = new Set<string>();
  const pins: Pin[] = [];
  dockerfile.split("\n").forEach((text, index) => {
    const line = index + 1;
    const from = FROM.exec(text.trim());
    if (!from) return;
    const [, ref, stage] = from as unknown as [string, string, string | undefined];
    if (stages.has(ref.toLowerCase())) {
      if (stage) stages.add(stage.toLowerCase());
      return;
    }
    const [name, digest, extra] = ref.split("@");
    if (digest === undefined) {
      throw new Error(
        `Dockerfile line ${line}: ${ref} has no pinned digest (write image:tag@sha256:...)`,
      );
    }
    // The tag follows the last ":" after the last "/", so a registry port
    // is not taken for one.
    const colon = (name as string).lastIndexOf(":");
    const image = (name as string).slice(0, colon);
    const tag = (name as string).slice(colon + 1);
    if (
      extra !== undefined ||
      colon <= 0 ||
      colon < (name as string).lastIndexOf("/") ||
      !image ||
      !TAG.test(tag) ||
      !DIGEST.test(digest)
    ) {
      throw new Error(
        `Dockerfile line ${line}: ${ref} must name its tag and digest (image:tag@sha256:...)`,
      );
    }
    pins.push({ image, tag, digest, line });
    if (stage) stages.add(stage.toLowerCase());
  });
  return pins;
}

/** Which pins are behind the digest their tag resolves to now. */
export async function checkPins(
  pins: Pin[],
  resolveDigest: Resolver,
): Promise<{ behind: (Pin & { current: string })[]; errors: string[] }> {
  const behind: (Pin & { current: string })[] = [];
  const errors: string[] = [];
  for (const pin of pins) {
    const ref = `${pin.image}:${pin.tag}`;
    try {
      const current = await resolveDigest(ref);
      if (current !== pin.digest) behind.push({ ...pin, current });
    } catch (error) {
      errors.push(`${ref}: ${error instanceof Error ? error.message : String(error)}`);
    }
  }
  return { behind, errors };
}

/** The multi-platform index digest a tag resolves to, read from its registry. */
export const registryDigest: Resolver = async (ref) => {
  const run = Bun.spawnSync(["docker", "buildx", "imagetools", "inspect", ref], {
    stdout: "pipe",
    stderr: "pipe",
    timeout: 120_000,
  });
  const out = run.stdout.toString();
  const digest = /^Digest:\s+(sha256:[0-9a-f]{64})\s*$/m.exec(out)?.[1];
  if (run.exitCode !== 0 || !digest) {
    throw new Error(
      run.stderr.toString().trim() || "no digest in docker buildx imagetools inspect output",
    );
  }
  return digest;
};

if (import.meta.main) {
  const root = resolve(import.meta.dir, "..");
  const pins = parsePins(readFileSync(resolve(root, "Dockerfile"), "utf8"));
  const { behind, errors } = await checkPins(pins, registryDigest);
  for (const pin of behind) {
    console.error(
      `Dockerfile line ${pin.line}: ${pin.image}:${pin.tag} is pinned to ${pin.digest}; the tag now resolves to ${pin.current}`,
    );
  }
  for (const error of errors) console.error(`cannot resolve ${error}`);
  console.log(JSON.stringify({ pins: pins.length, behind: behind.length, errors: errors.length }));
  process.exit(behind.length || errors.length ? 1 : 0);
}
