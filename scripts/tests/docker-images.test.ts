// Fail-closed publication gates; runtime coverage lives in the Docker suite.
import { afterEach, beforeEach, describe, expect, spyOn, test } from "bun:test";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { IMAGES, images, PLATFORMS, REPOSITORY, SOURCE, VERSION_TAG_RULE } from "../docker_images";
import { CommandError, docker } from "../lib/docker";
import { rejects } from "./rejects";

const REVISION = "a".repeat(40);
const VERSION = "1.2.3";
const DIGEST = `sha256:${"c".repeat(64)}`;
const SETTINGS = { enabled: true, rules: [VERSION_TAG_RULE] };
const AMD64 = "linux/amd64";
const ARM64 = "linux/arm64";
const ENV: Record<string, string> = {
  GITHUB_ACTIONS: "true",
  GITHUB_EVENT_NAME: "workflow_dispatch",
  GITHUB_REPOSITORY: REPOSITORY,
  GITHUB_REF: "refs/heads/main",
  GITHUB_SHA: REVISION,
};
const sha = (c: string) => `sha256:${c.repeat(64)}`;
type Spy = { mockRestore(): void };
const spies: Spy[] = [];
function spy<T extends object, K extends keyof T>(object: T, key: K) {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any -- spyOn's key type is narrower than keyof.
  const created = spyOn(object, key as any);
  // A second spy on one property is the same spy; start its call record afresh.
  created.mockClear();
  spies.push(created);
  return created;
}
/** Replies in order, like a side_effect list: values are returned, errors thrown. */
function sequence(...replies: unknown[]) {
  let at = 0;
  return (..._args: unknown[]) => {
    if (at >= replies.length) throw new Error(`unexpected call ${at + 1}`);
    const reply = replies[at++];
    if (reply instanceof Error) throw reply;
    return reply;
  };
}
function asyncSequence(...replies: unknown[]) {
  const next = sequence(...replies);
  return async (...args: unknown[]) => next(...args);
}
let savedEnv: Record<string, string | undefined>;
beforeEach(() => {
  savedEnv = { ...process.env };
});
afterEach(() => {
  for (const created of spies.splice(0)) created.mockRestore();
  for (const key of Object.keys(process.env)) if (!(key in savedEnv)) delete process.env[key];
  Object.assign(process.env, savedEnv);
});
function setEnv(values: Record<string, string>, clear = false) {
  if (clear) for (const key of Object.keys(process.env)) delete process.env[key];
  Object.assign(process.env, values);
}
function folder() {
  return mkdtempSync(join(tmpdir(), "cg-docker-test-"));
}

describe("metadata", () => {
  test("version, lock and changelog must agree", () => {
    const root = folder();
    try {
      spy(docker, "output").mockImplementation(() => REVISION);
      const record = join(root, "CHANGELOG.md");
      const lock = join(root, "Cargo.lock");
      const good = "# Changelog\n\n## v1.2.3 - 2026-01-02\n\n- Synthetic release.\n";
      writeFileSync(record, good);
      writeFileSync(join(root, "Cargo.toml"), '[workspace.package]\nversion="1.2.3"\n');
      writeFileSync(lock, '[[package]]\nname="cognigraph-server"\nversion="1.2.3"\n');
      expect(images.metadata(root)).toEqual([VERSION, REVISION]);
      writeFileSync(lock, '[[package]]\nname="cognigraph-server"\nversion="1.2.2"\n');
      expect(() => images.metadata(root)).toThrow("Cargo.lock");
      // A registry package of the same prefix is not a workspace member.
      writeFileSync(
        lock,
        '[[package]]\nname="cognigraph-server"\nversion="1.2.3"\n\n' +
          '[[package]]\nname="cognigraph-other"\nversion="0.1.0"\nsource="registry+x"\n',
      );
      expect(images.metadata(root)).toEqual([VERSION, REVISION]);
      writeFileSync(lock, '[[package]]\nname="unrelated"\nversion="1.2.3"\n');
      expect(() => images.metadata(root)).toThrow("Cargo.lock");
      writeFileSync(lock, '[[package]]\nname="cognigraph-server"\nversion="1.2.3"\n');
      // A mention is not an entry: only a version section counts.
      for (const text of [
        "# Changelog\n\n## v1.2.2 - 2026-01-01\n\n- Before v1.2.3.\n",
        "# Changelog\n\n## v1.2.30 - 2026-01-02\n\n- Another version.\n",
        "# Changelog\n\n```\n## v1.2.3 - 2026-01-02\n```\n",
      ]) {
        writeFileSync(record, text);
        expect(() => images.metadata(root)).toThrow("CHANGELOG.md");
      }
      unlinkSync(record);
      expect(() => images.metadata(root)).toThrow("CHANGELOG.md");
      mkdirSync(record);
      expect(() => images.metadata(root)).toThrow("has no entry");
      rmSync(record, { recursive: true });
      writeFileSync(record, good);
      writeFileSync(join(root, "Cargo.toml"), '[workspace.package]\nversion="1.2.3-rc1"\n');
      expect(() => images.metadata(root)).toThrow("stable");
      writeFileSync(join(root, "Cargo.toml"), '[workspace.package]\nversion="01.2.3"\n');
      expect(() => images.metadata(root)).toThrow("stable");
      writeFileSync(join(root, "Cargo.toml"), '[workspace.package]\nversion="1.2.3"\n');
      spy(docker, "output").mockImplementation(() => "not-a-commit");
      expect(() => images.metadata(root)).toThrow("commit identity");
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

describe("candidate", () => {
  let command: ReturnType<typeof spy>;
  let tags: ReturnType<typeof spy>;
  beforeEach(() => {
    setEnv(ENV, true);
    tags = spy(images, "availableTags").mockImplementation(async () => {});
    command = spy(docker, "output").mockImplementation(
      sequence("", `${REVISION}\trefs/heads/main`) as () => string,
    );
  });

  test("a clean current main passes", async () => {
    await images.preflight(VERSION, REVISION);
    expect(tags).toHaveBeenCalledTimes(1);
    expect(tags.mock.calls[0]).toEqual([VERSION]);
    expect(command.mock.calls).toEqual([
      ["git", "status", "--porcelain", "--untracked-files=all"],
      ["git", "ls-remote", "origin", "refs/heads/main"],
    ]);
  });

  test("a wrong trigger, repository, ref or revision blocks before the network", async () => {
    for (const [key, value] of [
      ["GITHUB_ACTIONS", "false"],
      ["GITHUB_EVENT_NAME", "pull_request"],
      ["GITHUB_REPOSITORY", "fork/cognigraph"],
      ["GITHUB_REF", "refs/tags/v1.2.3"],
      ["GITHUB_SHA", "b".repeat(40)],
    ] as const) {
      setEnv({ ...ENV, [key]: value });
      (await rejects(images.preflight(VERSION, REVISION))).toThrow("restricted");
      delete process.env[key];
      (await rejects(images.preflight(VERSION, REVISION))).toThrow("restricted");
    }
    expect(command).not.toHaveBeenCalled();
    expect(tags).not.toHaveBeenCalled();
  });

  test("a dirty checkout or a changed main blocks", async () => {
    for (const responses of [
      [" M Dockerfile"],
      ["", `${"b".repeat(40)}\trefs/heads/main`],
      ["", ""],
      ["", `${REVISION}\trefs/heads/main\textra`],
    ]) {
      command.mockImplementation(sequence(...responses) as () => string);
      (await rejects(images.preflight(VERSION, REVISION))).toThrow();
    }
    expect(tags).not.toHaveBeenCalled();
  });
});

describe("registry", () => {
  test("the immutable rule covers version and per-architecture tags only", () => {
    const rule = new RegExp(VERSION_TAG_RULE);
    for (const tag of ["1.2.3", "1.2.3-amd64", "1.2.3-arm64", "10.20.30-arm64"]) {
      expect(rule.test(tag)).toBe(true);
    }
    for (const tag of [
      "latest",
      "1.2.3-x86",
      "1.2.3-amd64-extra",
      "v1.2.3",
      "1.2",
      "1.2.3-",
      "1.2.3-linux-amd64",
    ]) {
      expect(rule.test(tag)).toBe(false);
    }
  });

  test("only an explicit 404 counts as missing", async () => {
    for (const code of [401, 403, 429, 500]) {
      spy(images, "hubFetch").mockImplementation(
        async () => new Response("fixture", { status: code }),
      );
      (await rejects(images.hubJson("fixture", true))).toThrow(`HTTP ${code}`);
    }
    spy(images, "hubFetch").mockImplementation(async () => new Response("", { status: 404 }));
    expect(await images.hubJson("fixture", true)).toBeNull();
    (await rejects(images.hubJson("fixture"))).toThrow("HTTP 404");
    spy(images, "hubFetch").mockImplementation(async () => Response.json({ name: "x" }));
    expect(await images.hubJson("fixture")).toEqual({ name: "x" });
    spy(images, "hubFetch").mockImplementation(async () => {
      throw new TypeError("offline");
    });
    (await rejects(images.hubJson("fixture", true))).toThrow("offline");
  });

  test("the namespace URL is the Docker Hub API", async () => {
    const fetched: string[] = [];
    spy(images, "hubFetch").mockImplementation(async (url: string) => {
      fetched.push(url);
      return Response.json({});
    });
    await images.hubJson("cognigraph/repositories/cognigraph");
    expect(fetched).toEqual([
      "https://hub.docker.com/v2/namespaces/cognigraph/repositories/cognigraph",
    ]);
  });

  test("an existing tag, a missing, private or wrong repository blocks", async () => {
    const valid = {
      namespace: "cognigraph",
      name: "cognigraph",
      is_private: false,
      immutable_tags_settings: SETTINGS,
    };
    for (const responses of [
      [null],
      [{ ...valid, is_private: true }],
      [{ ...valid, is_private: undefined }, null],
      [{ ...valid, namespace: "wrong" }],
      [{ ...valid, name: "wrong" }],
      [valid, { name: VERSION }],
    ]) {
      spy(images, "hubJson").mockImplementation(asyncSequence(...responses));
      (await rejects(images.availableTags(VERSION))).toThrow();
    }
    // The flag must be present and false; an absent one is not public.
    spy(images, "hubJson").mockImplementation(async (path: string) =>
      path.includes("/tags/")
        ? null
        : { ...valid, name: path.split("/").at(-1), is_private: undefined },
    );
    (await rejects(images.availableTags(VERSION))).toThrow("identity mismatch");
  });

  test("both destinations are checked", async () => {
    const repos = Object.values(IMAGES).map(([, repository]) => ({
      namespace: "cognigraph",
      name: repository.split("/")[1],
      is_private: false,
      immutable_tags_settings: SETTINGS,
    }));
    const get = spy(images, "hubJson").mockImplementation(
      asyncSequence(repos[0], null, repos[1], null),
    );
    await images.availableTags(VERSION);
    expect(get.mock.calls).toEqual([
      ["cognigraph/repositories/cognigraph", true],
      ["cognigraph/repositories/cognigraph/tags/1.2.3", true],
      ["cognigraph/repositories/cognigraph-enterprise", true],
      ["cognigraph/repositories/cognigraph-enterprise/tags/1.2.3", true],
    ]);
  });

  test("mutable versions or an immutable latest block publication", async () => {
    for (const settings of [
      null,
      { enabled: false, rules: [] },
      { enabled: true, rules: [".*"] },
      { enabled: true, rules: [VERSION_TAG_RULE, ".*"] },
      { enabled: true, rules: [VERSION_TAG_RULE], extra: 1 },
    ]) {
      spy(images, "hubJson").mockImplementation(async () => ({
        namespace: "cognigraph",
        name: "cognigraph",
        is_private: false,
        immutable_tags_settings: settings,
      }));
      (await rejects(images.availableTags(VERSION))).toThrow("immutable x.y.z");
    }
  });

  test("digest readback retries absence but rejects an invalid identity", async () => {
    const sleep = spy(docker, "sleep").mockImplementation(async () => {});
    spy(images, "hubJson").mockImplementation(asyncSequence(null, { digest: DIGEST }));
    await images.verifyTag("cognigraph/cognigraph", VERSION, DIGEST);
    expect(sleep).toHaveBeenCalledTimes(1);
    spy(images, "hubJson").mockImplementation(async () => ({ digest: "invalid" }));
    (await rejects(images.tagDigest("cognigraph/cognigraph", VERSION))).toThrow(
      "invalid registry digest",
    );
    spy(images, "hubJson").mockImplementation(async () => ({}));
    (await rejects(images.tagDigest("cognigraph/cognigraph", VERSION))).toThrow(
      "missing or invalid registry digest",
    );
  });

  test("a failed digest readback is not accepted", async () => {
    const sleep = spy(docker, "sleep").mockImplementation(async () => {});
    const read = spy(images, "tagDigest").mockImplementation(async () => sha("d"));
    (await rejects(images.verifyTag("cognigraph/cognigraph", "latest", DIGEST))).toThrow(
      "registry digest mismatch",
    );
    expect(read).toHaveBeenCalledTimes(6);
    expect(sleep).toHaveBeenCalledTimes(5);
    expect(sleep.mock.calls[0]).toEqual([2000]);
  });
});

function info(edition: string, architecture = "amd64") {
  return {
    Id: `sha256:${edition}`,
    Os: "linux",
    Architecture: architecture,
    Config: {
      User: "10001:10001",
      Entrypoint: ["/usr/local/bin/cognigraph-server"],
      Labels: {
        "org.opencontainers.image.version": VERSION,
        "org.opencontainers.image.revision": REVISION,
        "org.opencontainers.image.source": SOURCE,
        "io.cognigraph.edition": edition,
      } as Record<string, string>,
    } as Record<string, unknown>,
  };
}
const inspected = (value: unknown) => JSON.stringify([value]);

describe("image identity", () => {
  let exports: string;
  const original = images.exports;
  beforeEach(() => {
    exports = folder();
    images.exports = exports;
  });
  afterEach(() => {
    images.exports = original;
    rmSync(exports, { recursive: true, force: true });
  });

  test("a failed start removes its container and volume", async () => {
    spy(docker, "output").mockImplementation(
      sequence("probe-id", new CommandError(["docker", "start"], 1)) as () => string,
    );
    const cleanup = spy(docker, "quiet").mockImplementation(() => {});
    (await rejects(images.smoke("sha256:fixture", "community", VERSION))).toThrow("docker start");
    expect(cleanup.mock.calls).toEqual([[["docker", "rm", "--force", "--volumes", "probe-id"]]]);
  });

  test("the probe container is locked down and gets its secrets as values it generates", async () => {
    const calls: string[][] = [];
    spy(docker, "output").mockImplementation((...args: string[]) => {
      calls.push(args);
      if (args[1] === "create") return "probe-id";
      throw new CommandError(args, 1);
    });
    spy(docker, "quiet").mockImplementation(() => {});
    (await rejects(images.smoke("sha256:fixture", "community", VERSION))).toThrow();
    const create = calls[0] as string[];
    for (const flag of [
      "--read-only",
      "--cap-drop=ALL",
      "--security-opt=no-new-privileges",
      "127.0.0.1::3000",
      "type=volume,target=/data",
      "COGNIGRAPH_AUTH_ENABLED=true",
      "COGNIGRAPH_EMBEDDING_PROVIDER=none",
    ]) {
      expect(create).toContain(flag);
    }
    expect(create.at(-1)).toBe("sha256:fixture");
    const password = create.find((a) => a.startsWith("COGNIGRAPH_ADMIN_PASSWORD="));
    const secret = create.find((a) => a.startsWith("COGNIGRAPH_JWT_SECRET="));
    expect((password?.split("=")[1] ?? "").length).toBeGreaterThanOrEqual(32);
    expect((secret?.split("=")[1] ?? "").length).toBeGreaterThanOrEqual(43);
  });

  test("both labels and the platform are checked before any container starts", async () => {
    for (const change of [
      "version",
      "revision",
      "source",
      "edition",
      "root",
      "platform",
      "os",
      "volume",
      "entrypoint",
      "no-labels",
    ]) {
      const broken = info("enterprise");
      const labels = broken.Config.Labels as Record<string, string>;
      if (change === "root") broken.Config.User = "root";
      else if (change === "platform") broken.Architecture = "arm64";
      else if (change === "os") broken.Os = "windows";
      else if (change === "volume") broken.Config.Volumes = { "/data": {} };
      else if (change === "entrypoint")
        broken.Config.Entrypoint = ["/usr/local/bin/cognigraph-entrypoint"];
      else if (change === "no-labels") broken.Config.Labels = null;
      else if (change === "edition") labels["io.cognigraph.edition"] = "wrong";
      else labels[`org.opencontainers.image.${change}`] = "wrong";
      spy(docker, "output").mockImplementation(
        sequence(inspected(info("community")), inspected(broken)) as () => string,
      );
      const smoke = spy(images, "smoke").mockImplementation(async () => {});
      (await rejects(images.checkedImages(VERSION, REVISION, AMD64))).toThrow();
      expect(smoke).not.toHaveBeenCalled();
    }
  });

  test("an empty volume map and null volumes are accepted", () => {
    for (const volumes of [null, {}]) {
      const value = info("community");
      value.Config.Volumes = volumes;
      spy(docker, "output").mockImplementation(() => inspected(value));
      expect(images.inspectImage("tag", VERSION, REVISION, "community", AMD64)).toBe(
        "sha256:community",
      );
    }
  });

  test("tests receive pinned IDs and the platform receipt is written", async () => {
    spy(docker, "output").mockImplementation(
      sequence(...Object.keys(IMAGES).map((e) => inspected(info(e, "arm64")))) as () => string,
    );
    const smoke = spy(images, "smoke").mockImplementation(async () => {});
    const result = await images.checkedImages(VERSION, REVISION, ARM64);
    expect(result).toEqual({ community: "sha256:community", enterprise: "sha256:enterprise" });
    expect(smoke.mock.calls).toEqual([
      ["sha256:community", "community", VERSION],
      ["sha256:enterprise", "enterprise", VERSION],
    ]);
    expect(JSON.parse(readFileSync(join(exports, "arm64.json"), "utf8"))).toEqual({
      platform: ARM64,
      version: VERSION,
      revision: REVISION,
      images: result,
    });
  });

  test("a failed smoke writes no receipt", async () => {
    spy(docker, "output").mockImplementation(
      sequence(...Object.keys(IMAGES).map((e) => inspected(info(e)))) as () => string,
    );
    spy(images, "smoke").mockImplementation(asyncSequence(undefined, new Error("enterprise")));
    (await rejects(images.checkedImages(VERSION, REVISION, AMD64))).toThrow("enterprise");
    expect(() => readFileSync(join(exports, "amd64.json"))).toThrow();
  });

  test("an unknown platform is refused before inspection", async () => {
    const output = spy(docker, "output");
    for (const platform of [undefined, "linux/386", "darwin/arm64", "amd64", "toString"]) {
      (
        await rejects(images.checkedImages(VERSION, REVISION, platform as unknown as string))
      ).toThrow("platform");
    }
    expect(output).not.toHaveBeenCalled();
  });

  test("export saves only the images the runtime checks covered", async () => {
    spy(docker, "output").mockImplementation(
      sequence(...Object.keys(IMAGES).map((e) => inspected(info(e)))) as () => string,
    );
    spy(images, "smoke").mockImplementation(async () => {});
    await images.checkedImages(VERSION, REVISION, AMD64);
    const output = spy(docker, "output").mockImplementation(
      sequence(inspected(info("community")), "", inspected(info("enterprise")), "") as () => string,
    );
    images.exportImages(VERSION, REVISION, AMD64);
    expect(output.mock.calls.filter((c) => c[1] === "save")).toEqual([
      ["docker", "save", "-o", join(exports, "amd64-community.tar"), "sha256:community"],
      ["docker", "save", "-o", join(exports, "amd64-enterprise.tar"), "sha256:enterprise"],
    ]);
    // A rebuilt tag no longer matches the tested identity.
    const rebuilt = info("community");
    rebuilt.Id = "sha256:rebuilt";
    const again = spy(docker, "output").mockImplementation(
      sequence(inspected(rebuilt)) as () => string,
    );
    expect(() => images.exportImages(VERSION, REVISION, AMD64)).toThrow("rerun the Docker suite");
    expect(again.mock.calls.some((c) => c[1] === "save")).toBe(false);
    // No receipt for the platform: nothing was checked here.
    const none = spy(docker, "output");
    expect(() => images.exportImages(VERSION, REVISION, ARM64)).toThrow("receipt");
    expect(none).not.toHaveBeenCalled();
  });

  function receipts(revision = REVISION, change?: (r: Record<string, unknown>) => void) {
    for (const [platform, arch] of Object.entries(PLATFORMS)) {
      const receipt: Record<string, unknown> = {
        platform,
        version: VERSION,
        revision,
        images: Object.fromEntries(Object.keys(IMAGES).map((e) => [e, `sha256:${arch}-${e}`])),
      };
      change?.(receipt);
      writeFileSync(join(exports, `${arch}.json`), JSON.stringify(receipt));
    }
  }
  function loaded(arch: string, edition: string) {
    const value = info(edition, arch);
    value.Id = `sha256:${arch}-${edition}`;
    return [`Loaded image ID: sha256:${arch}-${edition}`, inspected(value)];
  }

  test("load returns every platform only when identities match the receipts", () => {
    receipts();
    const replies = ["amd64", "arm64"].flatMap((arch) =>
      Object.keys(IMAGES).flatMap((edition) => loaded(arch, edition)),
    );
    const output = spy(docker, "output").mockImplementation(sequence(...replies) as () => string);
    expect(images.loadImages(VERSION, REVISION)).toEqual({
      [AMD64]: { community: "sha256:amd64-community", enterprise: "sha256:amd64-enterprise" },
      [ARM64]: { community: "sha256:arm64-community", enterprise: "sha256:arm64-enterprise" },
    });
    expect(output.mock.calls[0]).toEqual([
      "docker",
      "load",
      "-i",
      join(exports, "amd64-community.tar"),
    ]);
    for (const reply of [`Loaded image ID: ${sha("e")}`, "Loaded image: cognigraph:ci"]) {
      spy(docker, "output").mockImplementation(sequence(reply) as () => string);
      expect(() => images.loadImages(VERSION, REVISION)).toThrow("identity");
    }
    for (const broken of [
      (r: Record<string, unknown>) => {
        r.version = "1.2.4";
      },
      (r: Record<string, unknown>) => {
        r.images = { community: "sha256:x" };
      },
      (r: Record<string, unknown>) => {
        r.images = { community: "sha256:x", enterprise: "sha256:y", extra: "sha256:z" };
      },
      (r: Record<string, unknown>) => {
        r.images = { community: "md5:x", enterprise: "sha256:y" };
      },
      (r: Record<string, unknown>) => {
        r.images = { community: 7, enterprise: "sha256:y" };
      },
      (r: Record<string, unknown>) => {
        r.platform = "linux/riscv64";
      },
    ]) {
      receipts(REVISION, broken);
      const none = spy(docker, "output");
      expect(() => images.loadImages(VERSION, REVISION)).toThrow("receipt");
      expect(none).not.toHaveBeenCalled();
    }
    receipts("b".repeat(40));
    const none = spy(docker, "output");
    expect(() => images.loadImages(VERSION, REVISION)).toThrow("receipt");
    expect(none).not.toHaveBeenCalled();
    receipts();
    unlinkSync(join(exports, "arm64.json"));
    expect(() => images.loadImages(VERSION, REVISION)).toThrow("linux/arm64");
    expect(none).not.toHaveBeenCalled();
  });
});

describe("manifests", () => {
  test("the index digest and platform coverage are read back", () => {
    const index = {
      digest: DIGEST,
      manifests: [
        { platform: { os: "linux", architecture: "amd64" } },
        { platform: { os: "linux", architecture: "arm64" } },
      ],
    };
    const output = spy(docker, "output").mockImplementation(
      sequence("", JSON.stringify(index)) as () => string,
    );
    const sources = [
      `docker.io/cognigraph/cognigraph@${sha("a")}`,
      `docker.io/cognigraph/cognigraph@${sha("b")}`,
    ];
    expect(images.createManifest("cognigraph/cognigraph", VERSION, sources)).toBe(DIGEST);
    expect(output.mock.calls).toEqual([
      [
        "docker",
        "buildx",
        "imagetools",
        "create",
        "-t",
        `docker.io/cognigraph/cognigraph:${VERSION}`,
        ...sources,
      ],
      [
        "docker",
        "buildx",
        "imagetools",
        "inspect",
        `docker.io/cognigraph/cognigraph:${VERSION}`,
        "--format",
        "{{json .Manifest}}",
      ],
    ]);
    index.manifests.pop();
    spy(docker, "output").mockImplementation(sequence("", JSON.stringify(index)) as () => string);
    expect(() => images.createManifest("cognigraph/cognigraph", VERSION, ["x"])).toThrow(
      "linux/arm64",
    );
    index.manifests.push(
      { platform: { os: "linux", architecture: "arm64" } },
      { platform: { os: "linux", architecture: "s390x" } },
    );
    spy(docker, "output").mockImplementation(sequence("", JSON.stringify(index)) as () => string);
    expect(() => images.createManifest("cognigraph/cognigraph", VERSION, ["x"])).toThrow("s390x");
    spy(docker, "output").mockImplementation(
      sequence("", JSON.stringify({ digest: "bad", manifests: [] })) as () => string,
    );
    expect(() => images.createManifest("cognigraph/cognigraph", VERSION, ["x"])).toThrow("digest");
  });

  // Docker's containerd image store attaches a build attestation to each image; the
  // registry index then lists it as unknown/unknown next to the image it describes.
  const image = (architecture: string, digest: string) => ({
    digest,
    platform: { os: "linux", architecture },
  });
  const attestation = (digest: string, describes?: string) => ({
    digest,
    platform: { os: "unknown", architecture: "unknown" },
    annotations: {
      "vnd.docker.reference.type": "attestation-manifest",
      ...(describes ? { "vnd.docker.reference.digest": describes } : {}),
    },
  });
  const readBack = (manifests: unknown[]) =>
    spy(docker, "output").mockImplementation(
      sequence("", JSON.stringify({ digest: DIGEST, manifests })) as () => string,
    );

  test("attestations of the index's own images are accepted", () => {
    readBack([
      image("amd64", sha("a")),
      attestation(sha("c"), sha("a")),
      image("arm64", sha("b")),
      attestation(sha("d"), sha("b")),
    ]);
    expect(images.createManifest("cognigraph/cognigraph", VERSION, ["x"])).toBe(DIGEST);
  });

  test("an attestation of an image outside the index is refused", () => {
    readBack([image("amd64", sha("a")), image("arm64", sha("b")), attestation(sha("d"), sha("e"))]);
    expect(() => images.createManifest("cognigraph/cognigraph", VERSION, ["x"])).toThrow(sha("e"));
  });

  test("an attestation naming no image is refused", () => {
    readBack([image("amd64", sha("a")), image("arm64", sha("b")), attestation(sha("d"))]);
    expect(() => images.createManifest("cognigraph/cognigraph", VERSION, ["x"])).toThrow(
      "attestation",
    );
  });

  test("an unknown platform that is not an attestation is refused", () => {
    readBack([
      image("amd64", sha("a")),
      image("arm64", sha("b")),
      { digest: sha("d"), platform: { os: "unknown", architecture: "unknown" } },
    ]);
    expect(() => images.createManifest("cognigraph/cognigraph", VERSION, ["x"])).toThrow(
      "unknown/unknown",
    );
  });

  test("a platform listed twice is refused", () => {
    readBack([image("amd64", sha("a")), image("arm64", sha("b")), image("arm64", sha("c"))]);
    expect(() => images.createManifest("cognigraph/cognigraph", VERSION, ["x"])).toThrow(
      "linux/arm64",
    );
  });

  test("attestations alone do not stand in for a missing platform", () => {
    readBack([image("amd64", sha("a")), attestation(sha("c"), sha("a"))]);
    expect(() => images.createManifest("cognigraph/cognigraph", VERSION, ["x"])).toThrow(
      "linux/arm64",
    );
  });
});

describe("publication", () => {
  const TESTED = {
    [AMD64]: { community: "sha256:amd64-community", enterprise: "sha256:amd64-enterprise" },
    [ARM64]: { community: "sha256:arm64-community", enterprise: "sha256:arm64-enterprise" },
  };
  let preflight: ReturnType<typeof spy>;
  let current: ReturnType<typeof spy>;
  let tag: ReturnType<typeof spy>;
  let verify: ReturnType<typeof spy>;
  let load: ReturnType<typeof spy>;
  let smoke: ReturnType<typeof spy>;
  let push: ReturnType<typeof spy>;
  let manifest: ReturnType<typeof spy>;
  let host: ReturnType<typeof spy>;
  beforeEach(() => {
    setEnv({}, true);
    spy(console, "log").mockImplementation(() => {});
    preflight = spy(images, "preflight").mockImplementation(async () => {});
    current = spy(images, "currentCandidate").mockImplementation(() => {});
    tag = spy(images, "tagDigest").mockImplementation(async () => null);
    verify = spy(images, "verifyTag").mockImplementation(async () => {});
    load = spy(images, "loadImages").mockImplementation(() => TESTED);
    host = spy(images, "hostPlatform").mockImplementation(() => AMD64);
    smoke = spy(images, "smoke").mockImplementation(async () => {});
    push = spy(images, "pushImage").mockImplementation(
      sequence(...[..."abcd"].map(sha)) as () => string,
    );
    // Version indexes e/f, then identical alias indexes e/f.
    manifest = spy(images, "createManifest").mockImplementation(
      sequence(...[..."efef"].map(sha)) as () => string,
    );
  });

  test("the host platform's images run again before any upload", async () => {
    await images.publish(VERSION, REVISION);
    expect(smoke.mock.calls).toEqual([
      ["sha256:amd64-community", "community", VERSION],
      ["sha256:amd64-enterprise", "enterprise", VERSION],
    ]);
    smoke.mockImplementation(asyncSequence(undefined, new Error("Enterprise failed")));
    push.mockClear();
    (await rejects(images.publish(VERSION, REVISION))).toThrow("Enterprise failed");
    expect(push).not.toHaveBeenCalled();
  });

  test("a failed load or a changed remote after testing blocks every upload", async () => {
    load.mockImplementation(() => {
      throw new Error("arm64 identity mismatch");
    });
    (await rejects(images.publish(VERSION, REVISION))).toThrow("identity");
    load.mockImplementation(() => TESTED);
    preflight.mockImplementation(asyncSequence(undefined, new Error("main or tag changed")));
    (await rejects(images.publish(VERSION, REVISION))).toThrow("changed");
    expect(push).not.toHaveBeenCalled();
    expect(manifest).not.toHaveBeenCalled();
  });

  test("per-architecture tags precede indexes, which precede aliases", async () => {
    const dir = folder();
    try {
      const summary = join(dir, "summary");
      setEnv({ GITHUB_STEP_SUMMARY: summary });
      await images.publish(VERSION, REVISION);
      const text = readFileSync(summary, "utf8");
      expect(text.match(/sha256:/g)?.length).toBe(8);
      expect(text).toContain(REVISION);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
    expect(push.mock.calls).toEqual([
      ["sha256:amd64-community", "docker.io/cognigraph/cognigraph:1.2.3-amd64"],
      ["sha256:arm64-community", "docker.io/cognigraph/cognigraph:1.2.3-arm64"],
      ["sha256:amd64-enterprise", "docker.io/cognigraph/cognigraph-enterprise:1.2.3-amd64"],
      ["sha256:arm64-enterprise", "docker.io/cognigraph/cognigraph-enterprise:1.2.3-arm64"],
    ]);
    const community = [
      `docker.io/cognigraph/cognigraph@${sha("a")}`,
      `docker.io/cognigraph/cognigraph@${sha("b")}`,
    ];
    const enterprise = [
      `docker.io/cognigraph/cognigraph-enterprise@${sha("c")}`,
      `docker.io/cognigraph/cognigraph-enterprise@${sha("d")}`,
    ];
    expect(manifest.mock.calls).toEqual([
      ["cognigraph/cognigraph", VERSION, community],
      ["cognigraph/cognigraph-enterprise", VERSION, enterprise],
      ["cognigraph/cognigraph", "latest", community],
      ["cognigraph/cognigraph-enterprise", "latest", enterprise],
    ]);
    expect(verify.mock.calls.map((c) => c[1])).toEqual([
      "1.2.3-amd64",
      "1.2.3-arm64",
      "1.2.3-amd64",
      "1.2.3-arm64",
      VERSION,
      VERSION,
      "latest",
      "latest",
    ]);
    expect(verify.mock.calls[0]).toEqual(["cognigraph/cognigraph", "1.2.3-amd64", sha("a")]);
    expect(verify.mock.calls[4]).toEqual(["cognigraph/cognigraph", VERSION, sha("e")]);
    expect(preflight).toHaveBeenCalledTimes(2);
    expect(current).toHaveBeenCalledTimes(4);
  });

  test("an unverified architecture tag prevents every index", async () => {
    verify.mockImplementation(
      asyncSequence(undefined, undefined, undefined, new Error("registry digest mismatch")),
    );
    (await rejects(images.publish(VERSION, REVISION))).toThrow("mismatch");
    expect(push).toHaveBeenCalledTimes(4);
    expect(manifest).not.toHaveBeenCalled();
  });

  test("an unverified index prevents every alias update", async () => {
    verify.mockImplementation(
      asyncSequence(...Array(5).fill(undefined), new Error("registry digest mismatch")),
    );
    (await rejects(images.publish(VERSION, REVISION))).toThrow("mismatch");
    expect(manifest).toHaveBeenCalledTimes(2);
  });

  test("main or latest drift after the indexes prevents alias updates", async () => {
    for (const drift of ["main", "latest"]) {
      manifest.mockClear();
      manifest.mockImplementation(sequence(...[..."efef"].map(sha)) as () => string);
      push.mockImplementation(sequence(...[..."abcd"].map(sha)) as () => string);
      current.mockImplementation(
        drift === "main"
          ? (sequence(undefined, undefined, new Error("Main changed")) as () => void)
          : () => {},
      );
      tag.mockImplementation(
        drift === "latest" ? asyncSequence(null, null, DIGEST) : async () => null,
      );
      (await rejects(images.publish(VERSION, REVISION))).toThrow();
      expect(manifest).toHaveBeenCalledTimes(2);
    }
  });

  test("the alias index must equal its version index", async () => {
    manifest.mockImplementation(sequence(...[..."efe"].map(sha), sha("9")) as () => string);
    (await rejects(images.publish(VERSION, REVISION))).toThrow("alias differs");
    expect(manifest).toHaveBeenCalledTimes(4);
    expect(verify).toHaveBeenCalledTimes(7);
  });

  test("a failed first push stops the second", async () => {
    push.mockImplementation(() => {
      throw new CommandError(["docker", "push"], 1);
    });
    (await rejects(images.publish(VERSION, REVISION))).toThrow("docker push");
    expect(push).toHaveBeenCalledTimes(1);
  });

  test("a partial publication keeps the successful digest", async () => {
    const digest = sha("c");
    push.mockImplementation(
      sequence(digest, new CommandError(["docker", "push"], 1)) as () => string,
    );
    const dir = folder();
    try {
      const summary = join(dir, "summary");
      setEnv({ GITHUB_STEP_SUMMARY: summary });
      (await rejects(images.publish(VERSION, REVISION))).toThrow("docker push");
      const text = readFileSync(summary, "utf8");
      expect(text).toContain(`cognigraph/cognigraph:${VERSION}-amd64@${digest}`);
      expect(text).not.toContain("arm64");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("the publish host must be one of the tested platforms", async () => {
    host.mockImplementation(() => "linux/386");
    (await rejects(images.publish(VERSION, REVISION))).toThrow("linux/386");
    expect(smoke).not.toHaveBeenCalled();
    expect(push).not.toHaveBeenCalled();
  });
});

describe("push result", () => {
  test("the registry digest is recorded and an ambiguous success is rejected", () => {
    spy(console, "log").mockImplementation(() => {});
    const digest = sha("f");
    const output = spy(docker, "output").mockImplementation(
      sequence("", `1.2.3: digest: ${digest} size: 123`) as () => string,
    );
    expect(images.pushImage("sha256:tested", "localhost:5000/probe:1.2.3")).toBe(digest);
    expect(output.mock.calls).toEqual([
      ["docker", "tag", "sha256:tested", "localhost:5000/probe:1.2.3"],
      ["docker", "push", "localhost:5000/probe:1.2.3"],
    ]);
    for (const reply of ["no digest", `digest: ${digest}\ndigest: ${sha("e")}`]) {
      spy(docker, "output").mockImplementation(sequence("", reply) as () => string);
      expect(() => images.pushImage("sha256:tested", "localhost:5000/probe:1.2.3")).toThrow(
        "inspect remote state",
      );
    }
  });
});
