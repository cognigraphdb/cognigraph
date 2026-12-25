// Build metadata, packaged-image checks and opt-in Docker Hub publication.
//
// Usage: bun scripts/docker_images.ts check|export|load|preflight|publish [--platform OS/ARCH]
import { randomBytes } from "node:crypto";
import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { hasVersion } from "./lib/changelog";
import {
  closedToOthers,
  docker,
  origin,
  packagedFileNonempty,
  pid1Status,
  ROOT,
  RUNTIME_USER,
  ready,
  require,
  statusField,
} from "./lib/docker";
import { http, type Json } from "./lib/probe";

export const REPOSITORY = "cognigraphdb/cognigraph";
export const SOURCE = `https://github.com/${REPOSITORY}`;
export const IMAGES: Record<string, [string, string]> = {
  community: ["cognigraph:ci", "cognigraph/cognigraph"],
  enterprise: ["cognigraph:ci-enterprise", "cognigraph/cognigraph-enterprise"],
};
// Published platforms and their per-architecture tag suffix (`<version>-<arch>`).
export const PLATFORMS: Record<string, string> = { "linux/amd64": "amd64", "linux/arm64": "arm64" };
export const REGISTRY = "docker.io";
export const VERSION_TAG_RULE = "^[0-9]+\\.[0-9]+\\.[0-9]+(-(amd64|arm64))?$";
const DIGEST = /^sha256:[0-9a-f]{64}$/;
const STABLE = /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/;
const EDITIONS = Object.keys(IMAGES);
type Tested = Record<string, Record<string, string>>;
type Receipt = {
  platform: string;
  version: string;
  revision: string;
  images: Record<string, string>;
};

const known = (platform: unknown): platform is string =>
  typeof platform === "string" && Object.hasOwn(PLATFORMS, platform);
const token = (bytes: number) => randomBytes(bytes).toString("base64url");
const sameSet = (a: string[], b: string[]) =>
  a.length === b.length && [...a].sort().join("\n") === [...b].sort().join("\n");

export const images = {
  // Tested image tarballs and per-platform receipts exchanged between CI jobs.
  exports: join(ROOT, "target/ci/images"),

  metadata(root: string = ROOT): [string, string] {
    const manifest = Bun.TOML.parse(readFileSync(join(root, "Cargo.toml"), "utf8")) as Json;
    const version = manifest?.workspace?.package?.version;
    require(typeof version === "string" &&
      STABLE.test(version), "Docker releases require a stable x.y.z workspace version");
    const lock = Bun.TOML.parse(readFileSync(join(root, "Cargo.lock"), "utf8")) as Json;
    const local = ((lock.package ?? []) as Json[]).filter(
      (p) => String(p.name).startsWith("cognigraph") && !("source" in p),
    );
    require(local.length > 0 &&
      local.every((p) => p.version === version), "Cargo.lock version mismatch");
    require(hasVersion(root, version), "CHANGELOG.md has no entry for the workspace version");
    const revision = docker.output("git", "rev-parse", "HEAD");
    require(/^[0-9a-f]{40}$/.test(revision), "Invalid commit identity");
    return [version, revision];
  },

  async smoke(image: string, edition: string, version: string): Promise<void> {
    // Docker owns this anonymous /data volume; rm -v removes only this probe's data.
    const password = token(24);
    const container = docker.output(
      "docker",
      "create",
      "--read-only",
      "--cap-drop=ALL",
      "--mount",
      "type=volume,target=/data",
      "--security-opt=no-new-privileges",
      "--publish",
      "127.0.0.1::3000",
      "--env",
      "COGNIGRAPH_AUTH_ENABLED=true",
      "--env",
      `COGNIGRAPH_ADMIN_PASSWORD=${password}`,
      "--env",
      `COGNIGRAPH_JWT_SECRET=${token(32)}`,
      "--env",
      "COGNIGRAPH_EMBEDDING_PROVIDER=none",
      image,
    );
    try {
      docker.output("docker", "start", container);
      let base = origin(container);
      await ready(base);
      const health = await http(base, "/health");
      require(health.version === version && health.edition === edition, "Binary identity mismatch");
      require(statusField(pid1Status(container), "Uid").join(" ") ===
        "10001 10001 10001 10001", "Runtime UID mismatch");
      await http(
        base,
        "/api/documents?collection=release_probe",
        undefined,
        undefined,
        undefined,
        401,
      );
      const { token: session } = await http(base, "/api/auth/login", {
        username: "admin",
        password,
      });
      await http(
        base,
        "/api/documents",
        { collection: "release_probe", _key: "one", text: "synthetic image publication probe" },
        session,
      );
      const spec = await http(base, "/openapi.yaml");
      require("/api/neurons" in spec.paths === (edition === "enterprise"), "Edition API mismatch");
      for (const name of [
        "LICENSE",
        "LICENSE-COMMERCIAL",
        "LICENSE-LUAJIT",
        "THIRD-PARTY-NOTICES.txt",
        "rust-standard-library.html",
      ]) {
        const archive = docker.raw([
          "docker",
          "cp",
          `${container}:/usr/share/licenses/cognigraph/${name}`,
          "-",
        ]).stdout;
        require(packagedFileNonempty(archive), `Missing packaged license ${name}`);
      }
      const licenses = docker.raw(["docker", "cp", `${container}:/usr/share/licenses`, "-"]).stdout;
      const closed = closedToOthers(licenses);
      require(closed.length === 0, `Only root can read ${closed.join(", ")}`);
      docker.output("docker", "restart", "--timeout", "15", container);
      // Docker may allocate a different ephemeral host port after restart.
      base = origin(container);
      await ready(base);
      const query = "FOR d IN release_probe RETURN d.text";
      const rows = (await http(base, "/api/search/query", { query }, session)).results;
      require(JSON.stringify(rows) ===
        JSON.stringify(["synthetic image publication probe"]), "Persisted CGQL query failed");
      const cli = docker.output(
        "docker",
        "exec",
        container,
        "cognigraph",
        "--url",
        "http://127.0.0.1:3000",
        "--token",
        session,
        "query",
        query,
      );
      require(JSON.stringify(JSON.parse(cli).results) ===
        JSON.stringify(rows), "Packaged CLI query failed");
      console.log(
        `PASS: ${edition} ${version}: auth, edition API, CLI, licenses, restart and CGQL`,
      );
    } finally {
      docker.quiet(["docker", "rm", "--force", "--volumes", container]);
    }
  },

  hostPlatform(): string {
    return docker.output("docker", "version", "--format", "{{.Server.Os}}/{{.Server.Arch}}");
  },

  /** Metadata checks that never start a container; returns the image ID. */
  inspectImage(
    reference: string,
    version: string,
    revision: string,
    edition: string,
    platform: string,
  ): string {
    const info = JSON.parse(docker.output("docker", "image", "inspect", reference))[0];
    const config = info.Config ?? {};
    const labels = config.Labels ?? {};
    require(labels["org.opencontainers.image.version"] === version &&
      labels["org.opencontainers.image.revision"] === revision &&
      labels["org.opencontainers.image.source"] === SOURCE &&
      labels["io.cognigraph.edition"] === edition, `${reference}: rebuild stale image metadata`);
    require(config.User ===
      RUNTIME_USER, `${reference}: expected non-root runtime ${RUNTIME_USER}`);
    require(JSON.stringify(config.Entrypoint) ===
      JSON.stringify([
        "/usr/local/bin/cognigraph-server",
      ]), `${reference}: expected the server as the entrypoint`);
    require(!config.Volumes ||
      Object.keys(config.Volumes).length ===
        0, `${reference}: Railway rejects image VOLUME declarations; attach storage at deployment`);
    const actual = `${info.Os}/${info.Architecture}`;
    require(actual === platform, `${reference}: expected ${platform}, got ${actual}`);
    return info.Id;
  },

  receiptPath(platform: string): string {
    return join(images.exports, `${PLATFORMS[platform]}.json`);
  },

  tarballPath(platform: string, edition: string): string {
    return join(images.exports, `${PLATFORMS[platform]}-${edition}.tar`);
  },

  async checkedImages(version: string, revision: string, platform: string) {
    require(known(
      platform,
    ), `Unsupported platform ${JSON.stringify(platform) ?? "(none)"}; publish covers ${Object.keys(PLATFORMS).join(", ")}`);
    // Resolve both identities before testing; publication uses these IDs, never mutable local tags.
    const ids: Record<string, string> = {};
    for (const [edition, [tag]] of Object.entries(IMAGES)) {
      ids[edition] = images.inspectImage(tag, version, revision, edition, platform);
    }
    for (const [edition, image] of Object.entries(ids)) await images.smoke(image, edition, version);
    mkdirSync(images.exports, { recursive: true });
    writeFileSync(
      images.receiptPath(platform),
      `${JSON.stringify({ platform, version, revision, images: ids }, null, 2)}\n`,
    );
    return ids;
  },

  readReceipt(version: string, revision: string, platform: string): Receipt {
    require(known(platform), `Unsupported platform ${JSON.stringify(platform)}`);
    const path = images.receiptPath(platform);
    require(existsSync(
      path,
    ), `${platform}: no runtime-check receipt at ${path}; run the Docker suite first`);
    const receipt = JSON.parse(readFileSync(path, "utf8")) as Json;
    const ids = receipt?.images;
    require(receipt?.platform === platform &&
      receipt.version === version &&
      receipt.revision === revision &&
      ids !== null &&
      typeof ids === "object" &&
      sameSet(Object.keys(ids), EDITIONS) &&
      Object.values(ids).every(
        (id) => typeof id === "string" && id.startsWith("sha256:"),
      ), `${platform}: receipt at ${path} does not describe ${version} at ${revision}`);
    return receipt as Receipt;
  },

  /** Saves the exact images the runtime checks covered for the publish job. */
  exportImages(version: string, revision: string, platform: string): void {
    const receipt = images.readReceipt(version, revision, platform);
    for (const [edition, [tag]] of Object.entries(IMAGES)) {
      const image = images.inspectImage(tag, version, revision, edition, platform);
      require(image ===
        receipt.images[
          edition
        ], `${tag}: rebuilt since its runtime checks; rerun the Docker suite before exporting`);
      docker.output("docker", "save", "-o", images.tarballPath(platform, edition), image);
      console.log(`EXPORT ${platform} ${edition} ${image}`);
    }
  },

  /** Loads every platform's tested images and proves they are the receipted identities. */
  loadImages(version: string, revision: string): Tested {
    const receipts = Object.fromEntries(
      Object.keys(PLATFORMS).map((p) => [p, images.readReceipt(version, revision, p)]),
    );
    const tested: Tested = {};
    for (const [platform, receipt] of Object.entries(receipts)) {
      tested[platform] = {};
      for (const edition of EDITIONS) {
        const expected = receipt.images[edition] as string;
        const loaded = docker.output("docker", "load", "-i", images.tarballPath(platform, edition));
        const match = loaded.match(/Loaded image ID: (\S+)/);
        require(match?.[1] ===
          expected, `${platform} ${edition}: loaded identity differs from the tested receipt`);
        require(images.inspectImage(expected, version, revision, edition, platform) ===
          expected, `${platform} ${edition}: loaded identity mismatch`);
        tested[platform][edition] = expected;
      }
    }
    return tested;
  },

  hubFetch(url: string): Promise<Response> {
    return fetch(url, { signal: AbortSignal.timeout(30_000) });
  },

  async hubJson(path: string, missingOk = false): Promise<Json> {
    const response = await images.hubFetch(`https://hub.docker.com/v2/namespaces/${path}`);
    if (response.ok) return response.json();
    await response.body?.cancel();
    if (response.status === 404 && missingOk) return null;
    throw new Error(`Docker Hub preflight failed for ${path}: HTTP ${response.status}`);
  },

  async availableTags(version: string): Promise<void> {
    for (const [, repository] of Object.values(IMAGES)) {
      const [namespace, name] = repository.split("/");
      const path = `${namespace}/repositories/${name}`;
      const info = await images.hubJson(path, true);
      require(info !==
        null, `Create the public Docker Hub repository ${repository} before publishing`);
      require(info.namespace === namespace &&
        info.name === name &&
        info.is_private === false, `${repository}: public repository identity mismatch`);
      require(JSON.stringify(info.immutable_tags_settings) ===
        JSON.stringify({
          enabled: true,
          rules: [VERSION_TAG_RULE],
        }), `${repository}: require immutable x.y.z tags and a mutable latest alias`);
      require((await images.hubJson(`${path}/tags/${version}`, true)) ===
        null, `${repository}:${version} already exists; never overwrite a release tag`);
    }
  },

  currentCandidate(revision: string): void {
    const env = process.env;
    require(env.GITHUB_ACTIONS === "true" &&
      env.GITHUB_EVENT_NAME === "workflow_dispatch" &&
      env.GITHUB_REPOSITORY === REPOSITORY &&
      env.GITHUB_REF === "refs/heads/main" &&
      env.GITHUB_SHA ===
        revision, "Publication is restricted to a manual CI run of cognigraphdb/cognigraph main");
    require(!docker.output(
      "git",
      "status",
      "--porcelain",
      "--untracked-files=all",
    ), "Publication requires a clean checkout");
    const remote = docker.output("git", "ls-remote", "origin", "refs/heads/main").split(/\s+/);
    require(remote.length === 2 &&
      remote[0] === revision &&
      remote[1] === "refs/heads/main", "Main changed; publish a newly verified candidate");
  },

  async preflight(version: string, revision: string): Promise<void> {
    images.currentCandidate(revision);
    await images.availableTags(version);
  },

  async tagDigest(repository: string, tag: string, missingOk = false): Promise<string | null> {
    const [namespace, name] = repository.split("/");
    const info = await images.hubJson(`${namespace}/repositories/${name}/tags/${tag}`, missingOk);
    if (info === null) return null;
    const digest = info.digest;
    require(typeof digest === "string" &&
      DIGEST.test(digest), `${repository}:${tag}: missing or invalid registry digest`);
    return digest;
  },

  async verifyTag(repository: string, tag: string, expected: string): Promise<void> {
    // Hub metadata may lag a successful push. Only absence or mismatch is retried;
    // authentication, rate-limit and transport errors still fail closed.
    for (let attempt = 0; attempt < 6; attempt++) {
      if ((await images.tagDigest(repository, tag, true)) === expected) return;
      if (attempt < 5) await docker.sleep(2000);
    }
    throw new Error(
      `${repository}:${tag}: registry digest mismatch; inspect remote state before retrying`,
    );
  },

  publicationRecord(target: string, digest: string, edition: string, revision: string): void {
    const record = `- \`${target}@${digest}\` — ${edition}, commit \`${revision}\`\n`;
    console.log(record);
    const summary = process.env.GITHUB_STEP_SUMMARY;
    if (summary) appendFileSync(summary, record);
  },

  pushImage(image: string, target: string): string {
    docker.output("docker", "tag", image, target);
    // Docker reads credentials from its credential store. No token argument, file or log handling here.
    const result = docker.output("docker", "push", target);
    console.log(result);
    const digests = [...result.matchAll(/digest: (sha256:[0-9a-f]{64})/g)].map((m) => m[1]);
    require(digests.length ===
      1, `${target}: push returned no unique digest; inspect remote state before retrying`);
    return digests[0] as string;
  },

  /** Composes one multi-architecture index from already-verified per-architecture digests. */
  createManifest(repository: string, tag: string, sources: string[]): string {
    const target = `${REGISTRY}/${repository}:${tag}`;
    docker.output("docker", "buildx", "imagetools", "create", "-t", target, ...sources);
    const index = JSON.parse(
      docker.output(
        "docker",
        "buildx",
        "imagetools",
        "inspect",
        target,
        "--format",
        "{{json .Manifest}}",
      ),
    );
    const digest = index.digest;
    require(typeof digest === "string" &&
      DIGEST.test(digest), `${target}: missing or invalid index digest`);
    // Docker's containerd image store attaches a build attestation to each image; the index
    // lists it as unknown/unknown with an annotation naming the image it describes.
    const entries = (index.manifests ?? []) as Json[];
    const isAttestation = (m: Json) =>
      m.annotations?.["vnd.docker.reference.type"] === "attestation-manifest";
    const imageEntries = entries.filter((m) => !isAttestation(m));
    const covered = imageEntries.map((m) => `${m.platform?.os}/${m.platform?.architecture}`).sort();
    const expected = Object.keys(PLATFORMS).sort();
    require(covered.length === expected.length &&
      sameSet(
        covered,
        expected,
      ), `${target}: index covers ${JSON.stringify(covered)}, expected ${JSON.stringify(expected)}`);
    const imageDigests = new Set(imageEntries.map((m) => m.digest));
    for (const attestation of entries.filter(isAttestation)) {
      const describes = attestation.annotations?.["vnd.docker.reference.digest"];
      require(typeof describes === "string" &&
        imageDigests.has(
          describes,
        ), `${target}: attestation ${attestation.digest} describes ${describes ?? "no image"}, not an image of this index`);
    }
    return digest;
  },

  async publish(version: string, revision: string): Promise<void> {
    await images.preflight(version, revision);
    const tested = images.loadImages(version, revision);
    const host = images.hostPlatform();
    require(Object.hasOwn(tested, host), `Publish host ${host} is not one of the tested platforms`);
    // The native images of this host run their checks again; the other platform's
    // receipts come from the CI job that ran the same checks natively.
    for (const [edition, image] of Object.entries(tested[host] as Record<string, string>)) {
      await images.smoke(image, edition, version);
    }
    // Every platform has passed before any upload. Recheck the remote head and the tags.
    await images.preflight(version, revision);
    const previous: Record<string, string | null> = {};
    for (const [edition, [, repository]] of Object.entries(IMAGES)) {
      previous[edition] = await images.tagDigest(repository, "latest", true);
    }
    const sources: Record<string, string[]> = {};
    for (const [edition, [, repository]] of Object.entries(IMAGES)) {
      sources[edition] = [];
      for (const [platform, arch] of Object.entries(PLATFORMS)) {
        const target = `${REGISTRY}/${repository}:${version}-${arch}`;
        const digest = images.pushImage(tested[platform]?.[edition] as string, target);
        // Preserve successful push receipts even if readback or the next upload fails.
        images.publicationRecord(target, digest, `${edition} ${platform}`, revision);
        await images.verifyTag(repository, `${version}-${arch}`, digest);
        sources[edition].push(`${REGISTRY}/${repository}@${digest}`);
      }
    }
    const platforms = Object.keys(PLATFORMS).join("+");
    // Version indexes only after every per-architecture tag has a verified registry receipt.
    images.currentCandidate(revision);
    const indexes: Record<string, string> = {};
    for (const [edition, [, repository]] of Object.entries(IMAGES)) {
      const digest = images.createManifest(repository, version, sources[edition] as string[]);
      images.publicationRecord(
        `${REGISTRY}/${repository}:${version}`,
        digest,
        `${edition} ${platforms}`,
        revision,
      );
      await images.verifyTag(repository, version, digest);
      indexes[edition] = digest;
    }
    // Advance aliases only after BOTH version indexes have verified registry receipts.
    images.currentCandidate(revision);
    for (const [edition, [, repository]] of Object.entries(IMAGES)) {
      require((await images.tagDigest(repository, "latest", true)) ===
        previous[
          edition
        ], `${repository}: latest changed during publication; inspect remote state`);
    }
    for (const [edition, [, repository]] of Object.entries(IMAGES)) {
      images.currentCandidate(revision);
      const target = `${REGISTRY}/${repository}:latest`;
      const digest = images.createManifest(repository, "latest", sources[edition] as string[]);
      images.publicationRecord(target, digest, `${edition} ${platforms}`, revision);
      require(digest ===
        indexes[edition], `${target}: alias differs from the verified version digest`);
      await images.verifyTag(repository, "latest", digest);
    }
  },
};

async function main() {
  const [command] = Bun.argv.slice(2);
  const at = Bun.argv.indexOf("--platform");
  const requested = at > 0 ? Bun.argv[at + 1] : process.env.DOCKER_DEFAULT_PLATFORM;
  const commands = ["check", "export", "load", "preflight", "publish"];
  if (!command || !commands.includes(command)) {
    console.error(`usage: bun scripts/docker_images.ts ${commands.join("|")} [--platform OS/ARCH]`);
    process.exit(2);
  }
  const [version, revision] = images.metadata();
  if (command === "check" || command === "export") {
    const platform = requested || images.hostPlatform();
    if (command === "check") await images.checkedImages(version, revision, platform);
    else images.exportImages(version, revision, platform);
  } else if (command === "load") {
    for (const [platform, ids] of Object.entries(images.loadImages(version, revision))) {
      console.log(`LOADED ${platform} ${JSON.stringify(ids)}`);
    }
  } else if (command === "preflight") {
    await images.preflight(version, revision);
  } else {
    await images.publish(version, revision);
  }
}

if (import.meta.main) {
  try {
    await main();
  } catch (error) {
    console.error(`FAIL: ${(error as Error).message}`);
    process.exit(1);
  }
}
