// Render the Helm chart's variants and refuse invalid values. With --live, run the
// rendered server container from the CI image (cognigraph:ci, or
// cognigraph:ci-enterprise with --enterprise), seed a synthetic document and export
// it with the CLI bundled in the image, the chart's documented backup route.
//
// Requires Helm and Bun; --live also requires Docker and the CI image. Uses one
// disposable container, network and temporary folder, all removed afterwards.
import { mkdtempSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { IMAGES } from "./docker_images";

const root = resolve(import.meta.dir, "..");
const chart = join(root, "deploy/helm/cognigraph");
const live = Bun.argv.includes("--live");
const enterprise = Bun.argv.includes("--enterprise");

type Manifest = {
  kind: string;
  metadata: { name: string; labels?: Record<string, string> };
  // eslint-disable-next-line @typescript-eslint/no-explicit-any -- rendered Kubernetes manifests are untyped YAML.
} & Record<string, any>;
type EnvVar = {
  name: string;
  value?: string;
  valueFrom?: { secretKeyRef: { name: string; key: string } };
};

function fail(message: string): never {
  throw new Error(message);
}

function check(condition: unknown, message: string): asserts condition {
  if (!condition) fail(message);
}

function run(command: string[], options: { stdin?: string; env?: Record<string, string> } = {}) {
  const result = Bun.spawnSync(command, {
    stdin: options.stdin === undefined ? "ignore" : Buffer.from(options.stdin),
    env: options.env ?? process.env,
  });
  return {
    code: result.exitCode,
    stdout: result.stdout.toString(),
    stderr: result.stderr.toString(),
  };
}

function output(command: string[], options: { env?: Record<string, string> } = {}) {
  const result = run(command, options);
  check(result.code === 0, `${command.slice(0, 3).join(" ")} failed: ${result.stderr.trim()}`);
  return result.stdout.trim();
}

/** The chart's objects for these values, or null when Helm refuses them. */
function tryRender(values: object): Manifest[] | null {
  const result = run(["helm", "template", "qa", chart, "-f", "-"], {
    stdin: JSON.stringify(values),
  });
  if (result.code !== 0) return null;
  return result.stdout
    .split(/^---$/m)
    .filter((document) => document.trim())
    .map((document) => Bun.YAML.parse(document) as Manifest)
    .filter(Boolean);
}

function render(values: object): Manifest[] {
  return tryRender(values) ?? fail(`Helm refused valid values: ${JSON.stringify(values)}`);
}

const only = (objects: Manifest[], kind: string) =>
  objects.find((o) => o.kind === kind) ?? fail(`no ${kind} rendered`);
const serverContainer = (objects: Manifest[]) =>
  only(objects, "StatefulSet").spec.template.spec.containers[0];

const password = 'qa-quote"-slash\\-newline\n-π';
const auth = {
  enabled: true,
  adminPassword: password,
  hostAdminPassword: "synthetic-host-password",
  jwtSecret: "synthetic-jwt-key-for-isolated-chart-verification",
};
const edition = enterprise ? "enterprise" : "community";
const SCRAPE_TOKEN = { name: "cognigraph-scrape", key: "token" };
const values = {
  auth,
  edition,
  // The local CI images; the chart's defaults name the published ones.
  image: { repository: "cognigraph", tag: enterprise ? "ci-enterprise" : "ci" },
  ingress: { enabled: true },
  metrics: { serviceMonitor: { enabled: true, bearerTokenSecret: SCRAPE_TOKEN } },
  networkPolicy: { enabled: true },
};

// Every optional object, and the server pod is what every selector selects.
const objects = render(values);
const kinds = objects.map((o) => o.kind).sort();
const expectedKinds = [
  "Ingress",
  "NetworkPolicy",
  "Secret",
  "Service",
  "Service",
  "ServiceAccount",
];
expectedKinds.push("ServiceMonitor", "StatefulSet");
check(
  JSON.stringify(kinds) === JSON.stringify(expectedKinds.sort()),
  `unexpected objects: ${kinds.join(", ")}`,
);
const state = only(objects, "StatefulSet");
const serverLabels: Record<string, string> = state.spec.template.metadata.labels;
const selectors: Record<string, string>[] = [
  ...objects.filter((o) => o.kind === "Service").map((o) => o.spec.selector),
  state.spec.selector.matchLabels,
];
for (const selector of selectors) {
  for (const [key, value] of Object.entries(selector)) {
    check(serverLabels[key] === value, `selector ${key}=${value} does not select the server pod`);
  }
}

const variants: object[] = [
  {},
  { auth: { enabled: false } },
  { auth: { existingSecret: "qa-existing" } },
  { storage: { mode: "paged", vectorMode: "sidecar" } },
  // A null value unsets the key, like "": the server default applies.
  { storage: { mode: "paged", vectorMode: "sidecar", cacheBytes: null } },
  { persistence: { enabled: false } },
  { persistence: { existingClaim: "qa-data" } },
  {
    edition: "enterprise",
    enterprise: { multiTenant: true, artifactCas: { existingClaim: "qa-cas" } },
  },
];
for (const extra of variants) render({ auth, ...extra });

const rejected: object[] = [
  { replicaCount: 2 },
  { replicaCount: 1.5 },
  { auth: { enabled: true } },
  { storage: { mode: "paged" } },
  // An upgrade that still asks for the removed backup job must not lose it silently.
  { backup: { enabled: true } },
  { podLabels: { "app.kubernetes.io/component": "other" } },
  { edition: "invalid" },
  { enterprise: { multiTenant: true } },
  { enterprise: { governanceRootPublicKey: "qa" } },
  { enterprise: { artifactCas: { existingClaim: "qa-cas" } } },
  // The server refuses what it cannot read; the chart must not round, default or
  // re-spell such a value on the way there.
  { server: { cgql: { maxSourceRows: 1.5 } } },
  { server: { cgql: { maxConcurrentQueries: "all" } } },
  { server: { cgql: { maxMemoryBytes: "256MiB" } } },
  { server: { rateLimitPerMinute: -1 } },
  { server: { requestTimeoutSecs: "30s" } },
  { storage: { mode: "paged", vectorMode: "sidecar", cacheBytes: "256MiB" } },
  // Settings the server refuses because they cannot take effect.
  { storage: { cacheBytes: 268435456 } },
  // Zero is a value, not an absent one: it reaches the same refusal.
  { storage: { cacheBytes: 0 } },
  { storage: { cacheBytes: "0" } },
  {
    edition: "enterprise",
    enterprise: { multiTenant: true },
    server: { queryCache: { backend: "persistent" } },
  },
  { server: { queryCache: { enabled: "false" } } },
  { auth: { ...auth, enabled: "True" } },
];
for (const extra of rejected) {
  check(
    tryRender({ auth, ...extra }) === null,
    `accepted invalid values: ${JSON.stringify(extra)}`,
  );
}

// The chart carries the workspace version and, by default, names the image of
// that version and edition, which is published when the version is released.
const workspaceVersion: string = (
  Bun.TOML.parse(await Bun.file(join(root, "Cargo.toml")).text()) as {
    workspace: { package: { version: string } };
  }
).workspace.package.version;
const appVersion = String(
  (Bun.YAML.parse(await Bun.file(join(chart, "Chart.yaml")).text()) as { appVersion: unknown })
    .appVersion,
);
check(
  appVersion === workspaceVersion,
  `Chart.yaml appVersion ${appVersion} differs from the workspace version ${workspaceVersion}`,
);
for (const choice of ["community", "enterprise"]) {
  const image: string = serverContainer(render({ auth, edition: choice })).image;
  const published = `${IMAGES[choice]?.[1]}:${workspaceVersion}`;
  check(image === published, `edition ${choice} renders ${image}, not ${published}`);
}

// Every label value must be one Kubernetes accepts, also when the image is
// pinned by digest (an "@" or ":" is not allowed in a label value).
const communityRepository = IMAGES.community?.[1] ?? fail("no Community image repository");
const LABEL_VALUE = /^(([A-Za-z0-9][-A-Za-z0-9_.]*)?[A-Za-z0-9])?$/;
function labelValues(object: unknown, found: string[] = []): string[] {
  if (Array.isArray(object)) {
    for (const item of object) labelValues(item, found);
  } else if (object && typeof object === "object") {
    for (const [key, value] of Object.entries(object)) {
      if ((key === "labels" || key === "matchLabels") && value && typeof value === "object") {
        found.push(...Object.values(value as Record<string, unknown>).map(String));
      } else {
        labelValues(value, found);
      }
    }
  }
  return found;
}
const digest = `sha256:${"0123456789abcdef".repeat(4)}`;
// [image values, rendered image, app.kubernetes.io/version label]
for (const [image, expected, version] of [
  [{ digest }, `${communityRepository}@${digest}`, workspaceVersion],
  [
    { tag: `${workspaceVersion}@${digest}` },
    `${communityRepository}:${workspaceVersion}@${digest}`,
    workspaceVersion,
  ],
  [
    { repository: "registry.example.test/db/cognigraph", tag: "2.7.0", digest },
    `registry.example.test/db/cognigraph@${digest}`,
    "2.7.0",
  ],
  // Docker tags may start with "_" and run to 128 characters; labels may not.
  [{ tag: "_nightly." }, `${communityRepository}:_nightly.`, "nightly"],
  [
    { tag: "99999999999999999999999999999999999999999999999999999999999999-build" },
    `${communityRepository}:99999999999999999999999999999999999999999999999999999999999999-build`,
    "9".repeat(62),
  ],
] as [object, string, string][]) {
  const pinned = render({
    auth,
    image,
    metrics: { serviceMonitor: { enabled: true, bearerTokenSecret: SCRAPE_TOKEN } },
  });
  check(
    serverContainer(pinned).image === expected,
    `${JSON.stringify(image)} renders ${serverContainer(pinned).image}`,
  );
  for (const value of labelValues(pinned)) {
    check(
      value.length <= 63 && LABEL_VALUE.test(value),
      `invalid label value ${JSON.stringify(value)} for ${JSON.stringify(image)}`,
    );
  }
  const label = only(pinned, "StatefulSet").metadata.labels?.["app.kubernetes.io/version"];
  check(label === version, `${JSON.stringify(image)} labels version ${JSON.stringify(label)}`);
}
check(
  tryRender({ auth, image: { digest: "latest" } }) === null,
  "accepted a digest that is not sha256",
);

// The image enables the console; the chart must turn it off when asked to.
for (const [serveConsole, expected] of [
  [false, ""],
  [true, "/ui"],
] as [boolean, string][]) {
  const env = serverContainer(render({ auth, server: { serveConsole } })).env as EnvVar[];
  const value = env.find((item) => item.name === "COGNIGRAPH_UI_DIST")?.value;
  check(
    value === expected,
    `serveConsole=${serveConsole} sets COGNIGRAPH_UI_DIST=${JSON.stringify(value)}`,
  );
}

// With auth on, /metrics needs an Admin token: the ServiceMonitor sends the
// named Secret as a bearer token, and is refused without one.
check(
  tryRender({ auth, metrics: { serviceMonitor: { enabled: true } } }) === null,
  "rendered an authenticated ServiceMonitor without a token Secret",
);
{
  const endpoint = only(render(values), "ServiceMonitor").spec.endpoints[0];
  check(
    endpoint.authorization?.type === "Bearer" &&
      endpoint.authorization?.credentials?.name === SCRAPE_TOKEN.name &&
      endpoint.authorization?.credentials?.key === SCRAPE_TOKEN.key,
    `the ServiceMonitor endpoint has authorization ${JSON.stringify(endpoint.authorization)}`,
  );
  const open = render({ auth: { enabled: false }, metrics: { serviceMonitor: { enabled: true } } });
  check(
    only(open, "ServiceMonitor").spec.endpoints[0].authorization === undefined,
    "an unauthenticated ServiceMonitor carries authorization",
  );
}

// Each pod is scraped once: the ServiceMonitor selects one Service.
{
  const monitored = render({
    auth,
    metrics: { serviceMonitor: { enabled: true, bearerTokenSecret: SCRAPE_TOKEN } },
  });
  const selector: Record<string, string> = only(monitored, "ServiceMonitor").spec.selector
    .matchLabels;
  const selected = monitored.filter(
    (o) =>
      o.kind === "Service" &&
      Object.entries(selector).every(([k, v]) => o.metadata.labels?.[k] === v),
  );
  check(selected.length === 1, `the ServiceMonitor selects ${selected.length} Services`);
  check(
    !selected[0]?.metadata.name.endsWith("-headless"),
    "the ServiceMonitor selects the headless Service",
  );
}

// Numbers arrive from a values file as floats, which Helm would print as 1e+06.
const WHOLE = [
  "COGNIGRAPH_PORT",
  "COGNIGRAPH_REQUEST_TIMEOUT_SECS",
  "COGNIGRAPH_RATE_LIMIT_PER_MINUTE",
  "COGNIGRAPH_CGQL_MAX_SOURCE_ROWS",
  "COGNIGRAPH_CGQL_TIME_BUDGET_MS",
  "COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES",
  "COGNIGRAPH_CGQL_MAX_MEMORY_BYTES",
  "COGNIGRAPH_LUA_INSTRUCTION_LIMIT",
  "COGNIGRAPH_JWT_TTL_SECS",
];
const FLAGS = [
  "COGNIGRAPH_AUTH_ENABLED",
  "COGNIGRAPH_CGQL_MUTATIONS_ENABLED",
  "COGNIGRAPH_QUERY_CACHE_ENABLED",
];
const large = {
  storage: { mode: "paged", vectorMode: "sidecar", cacheBytes: 268435456 },
  server: {
    cgql: {
      maxSourceRows: 5000000,
      timeBudgetMs: 120000,
      maxConcurrentQueries: 16,
      maxMemoryBytes: 1073741824,
    },
    lua: { instructionLimit: 10000000 },
  },
};
for (const [extra, expected] of [
  [
    {},
    {
      COGNIGRAPH_CGQL_MAX_SOURCE_ROWS: "1000000",
      COGNIGRAPH_LUA_INSTRUCTION_LIMIT: "1000000000",
    },
  ],
  // Zero disables the paged document cache; it must reach the server, not
  // fall back to the server default.
  [
    { storage: { mode: "paged", vectorMode: "sidecar", cacheBytes: 0 } },
    { COGNIGRAPH_CACHE_BYTES: "0" },
  ],
  [
    large,
    {
      COGNIGRAPH_CGQL_MAX_SOURCE_ROWS: "5000000",
      COGNIGRAPH_CACHE_BYTES: "268435456",
      COGNIGRAPH_CGQL_TIME_BUDGET_MS: "120000",
      COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES: "16",
      COGNIGRAPH_CGQL_MAX_MEMORY_BYTES: "1073741824",
      COGNIGRAPH_LUA_INSTRUCTION_LIMIT: "10000000",
    },
  ],
] as [object, Record<string, string>][]) {
  const env: Record<string, unknown> = Object.fromEntries(
    (serverContainer(render({ auth, ...extra })).env as EnvVar[])
      .filter((item) => "value" in item)
      .map((item) => [item.name, item.value]),
  );
  for (const name of [...WHOLE, ...Object.keys(expected)]) {
    check(typeof env[name] === "string" && /^[0-9]+$/.test(env[name]), `${name}=${env[name]}`);
  }
  for (const name of FLAGS)
    check(env[name] === "true" || env[name] === "false", `${name}=${env[name]}`);
  for (const [name, value] of Object.entries(expected))
    check(env[name] === value, `${name}=${env[name]}`);
}
// What queries and scripts can hold must fit the pod with everything else in
// it: the server's own defaults are one GiB for each CPU of the node. Scripts
// that return as much as they hold take twice slots times budget, beside once
// that for answers which clients have yet to take. The page cache takes up to
// 1 GiB, the document cache of a paged store 256 MiB, and a pod without room
// for data is of no use.
{
  const container = serverContainer(render({ auth }));
  const setting = (name: string) =>
    Number((container.env as EnvVar[]).find((item) => item.name === name)?.value);
  const gib = /^(\d+)Gi$/.exec(container.resources.limits.memory)?.[1];
  const queries =
    3 *
    setting("COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES") *
    setting("COGNIGRAPH_CGQL_MAX_MEMORY_BYTES");
  check(
    queries > 0 && queries + 2.25 * 2 ** 30 <= Number(gib) * 2 ** 30,
    `${queries} bytes of queries, the caches and 1 GiB of data do not fit ${gib} GiB`,
  );
}
// The image sets a single-store path, which the server refuses beside a data
// directory, so the multi-tenant variant must clear it.
{
  const env = serverContainer(
    render({ auth, edition: "enterprise", enterprise: { multiTenant: true } }),
  ).env as EnvVar[];
  const value = (name: string) => env.find((item) => item.name === name)?.value;
  check(value("COGNIGRAPH_DATA_DIR") === "/data", "multi-tenant data directory");
  check(value("COGNIGRAPH_NATIVE_PATH") === "", "multi-tenant must clear the image's store path");
}
console.log(
  `PASS: ${variants.length + 1} Helm variants, ${rejected.length} rejection cases, plain-digit and ` +
    "true/false environment values, published images per edition at appVersion, digest pins with " +
    "valid labels, console switch, one monitored Service with an authenticated scrape, server selectors",
);

if (live) await liveCheck();

/** The server container's environment, with Secret references resolved. */
function resolvedEnv(container: { env: EnvVar[] }): Record<string, string> {
  const secrets = new Map(
    objects.filter((o) => o.kind === "Secret").map((o) => [o.metadata.name, o]),
  );
  const env: Record<string, string> = {};
  for (const item of container.env) {
    if (item.value !== undefined) {
      env[item.name] = String(item.value);
      continue;
    }
    const reference =
      item.valueFrom?.secretKeyRef ?? fail(`unsupported env source for ${item.name}`);
    const secret = secrets.get(reference.name) ?? fail(`missing Secret ${reference.name}`);
    env[item.name] =
      secret.stringData?.[reference.key] ??
      Buffer.from(secret.data?.[reference.key] ?? "", "base64").toString();
  }
  return env;
}

type Reply = { edition?: string; token?: string };

async function http(base: string, path: string, body?: object, token?: string): Promise<Reply> {
  const headers: Record<string, string> = { "Content-Type": "application/json" };
  if (token) headers.Authorization = `Bearer ${token}`;
  const response = await fetch(base + path, {
    method: body === undefined ? "GET" : "POST",
    headers,
    body: body === undefined ? null : JSON.stringify(body),
    signal: AbortSignal.timeout(20000),
  });
  check(response.ok, `${path}: HTTP ${response.status}`);
  return (await response.json()) as Reply;
}

async function liveCheck() {
  const server = serverContainer(objects);
  const name = `cognigraph-helm-qa-${crypto.randomUUID().slice(0, 8)}`;
  const workspace = mkdtempSync(join(tmpdir(), "cognigraph-helm-"));
  let container = "";
  let network = false;
  let volume = false;
  try {
    output(["docker", "network", "create", name]);
    network = true;
    // A disposable named volume stands in for the chart's data PVC. It takes the
    // image's ownership of /data, and `docker cp` can read it (not a tmpfs).
    output(["docker", "volume", "create", name]);
    volume = true;
    const env = resolvedEnv(server);
    // Values reach Docker through the environment, never the command line.
    const args = ["docker", "run", "-d", "--name", name, "--network", name, "--read-only"];
    args.push("--user", "10001:10001", "--cap-drop=ALL", "--security-opt", "no-new-privileges");
    args.push("-v", `${name}:/data`, "--tmpfs", "/tmp:uid=10001,gid=10001");
    args.push("-p", "127.0.0.1::3000");
    for (const key of Object.keys(env)) args.push("-e", key);
    container = output([...args, server.image], { env: { ...process.env, ...env } } as {
      env: Record<string, string>;
    });
    const port = JSON.parse(output(["docker", "inspect", container]))[0].NetworkSettings.Ports[
      "3000/tcp"
    ][0].HostPort;
    const base = `http://127.0.0.1:${port}`;
    let ready = false;
    for (let attempt = 0; attempt < 60 && !ready; attempt++) {
      try {
        await http(base, "/health/database");
        ready = true;
      } catch {
        await Bun.sleep(500);
      }
    }
    check(ready, "server did not become ready");
    check((await http(base, "/health")).edition === edition, "server reports another edition");
    // serveConsole defaults to false: the image's console must not answer.
    const page = await fetch(`${base}/`, { signal: AbortSignal.timeout(20000) });
    const body = await page.text();
    check(
      !(page.ok && /<html/i.test(body)),
      `GET / served the console with serveConsole=false (HTTP ${page.status})`,
    );
    const token =
      (await http(base, "/api/auth/login", { username: "admin", password })).token ??
      fail("login returned no token");
    const text = "synthetic chart export evidence";
    await http(
      base,
      "/api/admin/import",
      { collections: { helm_qa: { type: "document", documents: { one: { _key: "one", text } } } } },
      token,
    );

    // The documented backup route: the CLI inside the image, to stdout and to a file.
    const cli = ["docker", "exec", container, "cognigraph", "--token", token, "export"];
    const exported = JSON.parse(output(cli));
    check(
      exported.collections?.helm_qa?.documents?.one?.text === text,
      "export lacks the seeded document",
    );
    output([...cli, "--out", "/data/snapshot.json"]);
    const again = run([...cli, "--out", "/data/snapshot.json"]);
    check(
      again.code !== 0 && again.stderr.includes("already exists; it will not be replaced"),
      `export did not refuse an existing snapshot: ${again.stderr.trim()}`,
    );
    output(["docker", "cp", `${container}:/data/snapshot.json`, workspace]);
    const copy = join(workspace, "snapshot.json");
    check((statSync(copy).mode & 0o777) === 0o600, "the exported snapshot is readable by others");
    const saved = await Bun.file(copy).json();
    check(
      saved.collections?.helm_qa?.documents?.one?.text === text,
      "saved snapshot lacks the document",
    );
    console.log(
      "PASS: rendered server env, probes, login, imported document, and a private, non-replacing " +
        "export through the bundled CLI in a hardened container",
    );
  } finally {
    if (container) run(["docker", "rm", "-f", container]);
    if (volume) run(["docker", "volume", "rm", name]);
    if (network) run(["docker", "network", "rm", name]);
    rmSync(workspace, { recursive: true, force: true });
  }
}
