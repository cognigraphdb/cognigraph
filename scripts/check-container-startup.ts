// Exercise root-owned volume provisioning and the actual packaged console.
//
// Runs only disposable loopback containers. --browser additionally needs the
// repository's frozen UI dependencies and Playwright Chromium.
//
// Usage: bun scripts/check-container-startup.ts [--browser]
import { randomBytes } from "node:crypto";
import { join } from "node:path";
import {
  docker,
  HELPER,
  origin,
  pid1Status,
  ROOT,
  ready,
  require,
  statusField,
} from "./lib/docker";
import { http } from "./lib/probe";

// Same allowlist as scripts/ui_browser.ts.
const ALLOWED = [
  "PATH",
  "HOME",
  "USER",
  "LOGNAME",
  "TMPDIR",
  "TMP",
  "TEMP",
  "SYSTEMROOT",
  "CI",
  "PLAYWRIGHT_BROWSERS_PATH",
];
const token = (bytes: number) => randomBytes(bytes).toString("base64url");

export function isolatedEnv(source: Record<string, string | undefined> = process.env) {
  const env: Record<string, string> = {};
  for (const key of ALLOWED) {
    const value = source[key];
    if (value !== undefined) env[key] = value;
  }
  return env;
}

/** Local bundle URLs of the console page; at least one script is required. */
export function consoleAssets(html: string): string[] {
  const assets = [...html.matchAll(/(?:src|href)="([^"\s]+\.(?:js|css))"/g)].map(
    (m) => m[1] as string,
  );
  for (const asset of assets) {
    require(asset.startsWith("/") && !asset.startsWith("//"), `Non-local bundle URL: ${asset}`);
  }
  require(assets.some((path) => path.endsWith(".js")), "No bundled script");
  return assets;
}

async function get(url: string): Promise<{ type: string; body: Uint8Array }> {
  const response = await fetch(url, { signal: AbortSignal.timeout(10_000) });
  const body = new Uint8Array(await response.arrayBuffer());
  require(response.ok, `${url}: HTTP ${response.status}`);
  return { type: response.headers.get("content-type") ?? "", body };
}

const same = (a: Uint8Array, b: Uint8Array) =>
  a.length === b.length && a.every((byte, at) => byte === b[at]);

async function consoleCheck(base: string) {
  const page = await get(`${base}/`);
  require(page.type.includes("text/html"), "Console is not HTML");
  const html = new TextDecoder().decode(page.body);
  require(html.includes("CogniGraph"), "Missing console HTML");
  for (const route of ["/collections", "/query", "/lua"]) {
    require(same((await get(base + route)).body, page.body), `Direct route failed: ${route}`);
  }
  for (const asset of consoleAssets(html)) {
    const file = await get(base + asset);
    require(!file.type.includes("text/html") &&
      file.body.length > 0, `Missing packaged asset: ${asset}`);
  }
}

export const startup = {
  rejected(options: string[], image: string): void {
    const probe = docker.output("docker", "create", ...options, image);
    try {
      docker.output("docker", "start", probe);
      const code = docker.command(["docker", "wait", probe], { timeout: 15_000 });
      const logs = docker.raw(["docker", "logs", probe]);
      require(code !== "0" &&
        logs.stderr.includes("Root startup requires"), "Unsafe root startup was not rejected");
    } finally {
      docker.output("docker", "rm", "--force", "--volumes", probe);
    }
  },

  async origin(container: string, port = 3000): Promise<string> {
    const base = origin(container, port);
    await ready(base);
    return base;
  },

  /** The image HEALTHCHECK status once it leaves `starting` (90 s at most). */
  async health(container: string): Promise<string> {
    let health = "starting";
    for (let attempt = 0; attempt < 90; attempt++) {
      health = docker.output("docker", "inspect", "-f", "{{.State.Health.Status}}", container);
      if (health !== "starting") break;
      await docker.sleep(1000);
    }
    return health;
  },

  /** A container serving on another COGNIGRAPH_PORT: the HEALTHCHECK must
   * follow it to that port. The container is always removed. */
  async healthyOnPort(
    create: string[],
    image: string,
    env: Record<string, string | undefined>,
    port: number,
  ): Promise<void> {
    const command = [
      ...create,
      "--publish",
      `127.0.0.1::${port}`,
      "--env",
      `COGNIGRAPH_PORT=${port}`,
      image,
    ];
    const container = docker.command(command, { env });
    try {
      docker.output("docker", "start", container);
      await startup.origin(container, port);
      const health = await startup.health(container);
      require(health === "healthy", `Image HEALTHCHECK on port ${port} reported ${health}`);
    } finally {
      docker.output("docker", "rm", "--force", "--volumes", container);
    }
  },

  async run(image: string, edition: string, browser: boolean): Promise<void> {
    // An empty root-owned volume reproduces the platform mount, including mode and UID.
    const volume = docker.output("docker", "volume", "create");
    let container: string | undefined;
    const env: Record<string, string | undefined> = {
      ...process.env,
      COGNIGRAPH_ADMIN_PASSWORD: token(24),
      COGNIGRAPH_HOST_ADMIN_PASSWORD: token(24),
      COGNIGRAPH_JWT_SECRET: token(48),
    };
    const common = [
      "--user=0",
      "--read-only",
      "--cap-drop=ALL",
      "--cap-add=CHOWN",
      "--cap-add=SETUID",
      "--cap-add=SETGID",
      "--security-opt=no-new-privileges",
      "--mount",
      `type=volume,source=${volume},target=/data,volume-nocopy`,
    ];
    const settings = [
      "--env",
      "RAILWAY_VOLUME_MOUNT_PATH=/data",
      "--env",
      "COGNIGRAPH_NATIVE_PATH=/data/native/cognigraph.redb",
    ];
    try {
      // Root without an explicit mount contract must never start the server.
      startup.rejected(common, image);
      // Secrets are passed by name; their values come from this process's environment.
      const create = [
        "docker",
        "create",
        ...common,
        ...settings,
        "--env",
        "COGNIGRAPH_AUTH_ENABLED=true",
        "--env",
        "COGNIGRAPH_ADMIN_PASSWORD",
        "--env",
        "COGNIGRAPH_JWT_SECRET",
        "--env",
        "COGNIGRAPH_EMBEDDING_PROVIDER=none",
      ];
      if (edition === "enterprise") create.push("--env", "COGNIGRAPH_HOST_ADMIN_PASSWORD");
      container = docker.command([...create, "--publish", "127.0.0.1::3000", image], { env });
      docker.output("docker", "start", container);
      let base = await startup.origin(container);
      const status = pid1Status(container);
      const all = "10001 10001 10001 10001";
      require(statusField(status, "Uid").join(" ") === all, "PID 1 did not drop root");
      require(statusField(status, "Gid").join(" ") === all, "PID 1 kept a root group id");
      require(statusField(status, "Groups").length === 0, "PID 1 kept supplementary groups");
      for (const capabilities of ["CapInh", "CapPrm", "CapEff", "CapAmb"]) {
        require(BigInt(`0x${statusField(status, capabilities)[0]}`) ===
          0n, `Server retained capabilities (${capabilities})`);
      }
      require(statusField(status, "NoNewPrivs").join(" ") ===
        "1", "Privilege escalation not disabled");
      require(docker.output(
        "docker",
        "run",
        "--rm",
        "--mount",
        `type=volume,source=${volume},target=/data`,
        HELPER,
        "stat",
        "-c",
        "%u:%g:%a",
        "/data/native",
      ) === "10001:10001:700", "Unexpected data directory permissions");
      await consoleCheck(base);
      // The image HEALTHCHECK runs the bundled CLI (no curl ships); it must pass.
      const health = await startup.health(container);
      require(health === "healthy", `Image HEALTHCHECK reported ${health}`);
      await http(
        base,
        "/api/documents?collection=deployment_probe",
        undefined,
        undefined,
        undefined,
        401,
      );
      const { token: session } = await http(base, "/api/auth/login", {
        username: "admin",
        password: env.COGNIGRAPH_ADMIN_PASSWORD,
      });
      await http(
        base,
        "/api/documents",
        { collection: "deployment_probe", _key: "one", text: "synthetic persistent volume probe" },
        session,
      );
      docker.output("docker", "restart", "--timeout", "30", container);
      base = await startup.origin(container);
      const rows = (
        await http(
          base,
          "/api/search/query",
          { query: "FOR d IN deployment_probe RETURN d.text" },
          session,
        )
      ).results;
      require(JSON.stringify(rows) ===
        JSON.stringify(["synthetic persistent volume probe"]), "Volume restart lost data");
      if (browser) {
        docker.command(["bun", "--no-env-file", "--bun", "run", "test:browser"], {
          cwd: join(ROOT, "ui"),
          env: {
            ...isolatedEnv(),
            CG_UI_TEST_ORIGIN: base,
            CG_UI_TEST_EDITION: edition,
            CG_UI_TEST_PASSWORD: env.COGNIGRAPH_ADMIN_PASSWORD,
            CG_UI_TEST_HOST_PASSWORD: env.COGNIGRAPH_HOST_ADMIN_PASSWORD,
          },
          inherit: true,
        });
      }
      docker.output("docker", "stop", "--timeout", "30", container);
      require(docker.output("docker", "inspect", "--format", "{{.State.ExitCode}}", container) ===
        "0", "Server did not shut down cleanly");
      // The same volume served on another port: the HEALTHCHECK follows COGNIGRAPH_PORT.
      await startup.healthyOnPort(create, image, env, 8080);
      // A pre-existing symlink must fail before ownership changes or server startup.
      docker.output(
        "docker",
        "run",
        "--rm",
        "--user=0",
        "--mount",
        `type=volume,source=${volume},target=/data`,
        HELPER,
        "sh",
        "-c",
        "mv /data/native /data/saved; ln -s /data/saved /data/native",
      );
      startup.rejected([...common, ...settings], image);
      console.log(
        `PASS container [${edition}]: console/assets, root rejection, UID/capabilities, ` +
          `private volume, restart, shutdown, health check on another port, symlink rejection; ` +
          `browser=${browser}`,
      );
    } finally {
      if (container) docker.output("docker", "rm", "--force", "--volumes", container);
      docker.output("docker", "volume", "rm", volume);
    }
  },
};

if (import.meta.main) {
  try {
    const browser = Bun.argv.includes("--browser");
    for (const [edition, tag] of [
      ["community", "cognigraph:ci"],
      ["enterprise", "cognigraph:ci-enterprise"],
    ] as const) {
      const identity = JSON.parse(docker.output("docker", "image", "inspect", tag))[0].Id;
      await startup.run(identity, edition, browser);
    }
  } catch (error) {
    console.error((error as Error).message);
    process.exit(1);
  }
}
