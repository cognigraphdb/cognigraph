# cognigraph Helm chart

Deploys one CogniGraph server (Native backend) as a StatefulSet with a
persistent volume. This is the Community tier: single node, single tenant,
under the [Functional Source License](../../../LICENSE). The default image
excludes Enterprise Components. `replicaCount`
other than 1 is refused at render time; this chart does not run read
replicas or a cluster.

## Install

Install from `main`, which holds the released version: the chart's default
image is the one published for its `appVersion` (see [Image](#image)). The
repository opens on `develop`, whose version is usually not published yet.

```sh
git clone --branch main https://github.com/cognigraphdb/cognigraph.git
cd cognigraph
helm install cognigraph ./deploy/helm/cognigraph \
  --namespace cognigraph --create-namespace \
  --set auth.adminPassword="$(openssl rand -hex 16)" \
  --set auth.hostAdminPassword="$(openssl rand -hex 16)" \
  --set auth.jwtSecret="$(openssl rand -hex 32)" \
  --set persistence.size=50Gi
```

Or reference a Secret you manage:

```sh
kubectl -n cognigraph create secret generic cognigraph-auth \
  --from-literal=admin-password=... \
  --from-literal=host-admin-password=... \
  --from-literal=jwt-secret=...
helm install cognigraph ./deploy/helm/cognigraph -n cognigraph \
  --set auth.existingSecret=cognigraph-auth
```

## What you get

| Object | Purpose |
|---|---|
| StatefulSet (1 replica) | `cognigraph-server`, non-root, read-only root FS, `/data` on the PVC |
| Service + headless Service | ClusterIP on 3000; stable DNS for the pod |
| Secret (optional) | `admin-password`, `host-admin-password`, `jwt-secret` |
| Ingress, ServiceMonitor, NetworkPolicy (optional) | Off by default |

Probes: liveness `GET /health`, readiness `GET /health/database` (503 until the
store is open), startup probe allows five minutes for a large resident store.
While a new version moves the store to a new format, `/health` answers 200 with
`"status": "upgrading"`, so the pod is not restarted however long that takes,
and it is not ready until the end. The volume needs room for a second copy of
`cognigraph.redb` meanwhile.

## Sizing

`storage.mode=resident` keeps everything in RAM — fastest, and the default.
For datasets larger than memory set `storage.mode=paged` and
`storage.vectorMode=sidecar`, then size `storage.cacheBytes` and
`resources.limits.memory` together. The volume holds `cognigraph.redb` plus
rebuildable derivatives next to it: `.vectors` sidecars, unfinished
`.vectors.tmp` builds, `.tantivy` directories and unfinished `.tantivy.tmp`
copies, each named
`cognigraph.redb.<hash>.<kind>`. Budget roughly 2× the raw JSON size.

`server.cgql.maxConcurrentQueries` and `server.cgql.maxMemoryBytes` decide how
much queries and Lua scripts may hold: 4 at once with 128 MiB each. At their
worst they take three times the product, 1.5 GiB, with the answers that clients
have yet to take. The page cache takes up to 1 GiB
(`COGNIGRAPH_PAGE_CACHE_BYTES`, through `extraEnv`), so the default
`resources.limits.memory` of 4 GiB leaves about 1.5 GiB for the data. Raise
the limit with the data, and with either number, or the pod is ended when large
queries meet. A query that needs more than its share is refused with
`query_budget_exceeded`. Without the chart the server
allows as many queries as the node has CPUs, with 1 GiB each
([capacity notes](../../../docs/operations/running.md#capacity-notes)).

## Values the server reads

The server refuses a setting it cannot read
([configuration guide](../../../docs/operations/configuration.md#how-values-are-read)).
The chart refuses the numbers, switches and combinations below at render
time; a value from a fixed list (`server.logFormat`, `storage.mode`,
`storage.vectorMode`, `server.queryCache.backend`, `embeddings.provider`) is
passed as written and checked by the server at start. Numbers such as
`server.cgql.maxSourceRows` and `storage.cacheBytes` must be non-negative
whole numbers; they are rendered in plain digits, never as `1e+06`, and
`0` is passed on as `0` (for `storage.cacheBytes` it disables the paged
document cache). The
switches `auth.enabled`, `server.cgql.mutationsEnabled` and
`server.queryCache.enabled` must be YAML booleans: with `--set-string`, or
quoted in a values file, the render fails. The server also refuses a
setting that cannot take effect, and so does the chart: `storage.cacheBytes`
without `storage.mode=paged`, and `server.queryCache.backend=persistent`
with `enterprise.multiTenant` (each tenant's query cache is kept in memory).
In multi-tenant mode the chart clears the image's single-store path,
because the server refuses both storage roots together. Variables passed
through `extraEnv` are not checked by the chart; the server checks them at
startup, including their names: a misspelt `COGNIGRAPH_*` name stops it.

## Upgrades

`helm upgrade` performs a rolling restart of the single pod; expect the
readiness window to equal the store's load time. The data volume is retained
across upgrades and uninstalls (`helm uninstall` does not delete the PVC).

## Enterprise values

`enterprise.multiTenant`, `enterprise.governanceRootPublicKey` and
`enterprise.artifactCas` require `edition: enterprise`; Community values with
these settings fail rendering. Production use requires the
[Enterprise License](../../../LICENSE-COMMERCIAL). See
[LICENSING.md](../../../LICENSING.md).

## Image

`edition` defaults to `community` and selects the published repository:
`cognigraph/cognigraph` for Community, `cognigraph/cognigraph-enterprise` for
Enterprise. Both use plain `x.y.z` version tags. The default tag is the
chart's `appVersion`, which is always the version of the code beside it.
Images are published only for released versions, from `main`, so on `main`
the default is the published image of that version. On `develop` and other
branches the version is usually ahead of the newest published image and the
pull fails: set `image.tag` to a published version, or build the image
yourself. The published tags are listed on
[Docker Hub](https://hub.docker.com/r/cognigraph/cognigraph/tags).

- `image.repository` replaces the published repository, for a mirror or a
  local build; the image must match `edition` (an Enterprise build uses
  `--build-arg COGNIGRAPH_EDITION=enterprise`).
- `image.tag` selects another version.
- `image.digest` (`sha256:` and 64 hexadecimal digits) pins the image as
  `repository@digest`, which is the recommended way to deploy a recorded
  release; the tag then only names the `app.kubernetes.io/version` label.

The chart selects an image; it does not compile or publish one. `/health`
reports the running edition. Both editions remain single-writer deployments.

The image serves the web console on the database port. `server.serveConsole`
defaults to `false`, which clears the image's console path so the pod answers
only the API; set it to `true` to serve the console from
`server.consolePath` (`/ui` in the published images).

## Values

See [values.yaml](values.yaml). The CogniGraph settings are commented there;
the Kubernetes keys (service, ingress, resources, probes, security contexts,
scheduling) follow the usual chart conventions.

## Backups

The chart runs no backup job. The CogniGraph image includes the `cognigraph`
CLI, whose `export` writes a hot JSON snapshot; with `--out FILE` the file is
private and never replaces an existing one. Run it on a schedule you control
with an admin token, for example from outside the cluster:

```sh
printf '%s\n' "$TOKEN" | kubectl exec -i -n cognigraph cognigraph-0 -- cognigraph --token-file - export > snapshot.json
```

or snapshot the data volume with your storage tooling. With Enterprise
multi-tenancy, `export` covers the store of the token user's tenant, so export
each tenant under one of its own users; a volume snapshot holds every tenant
(one store file each) and the control store. External artifact CAS
and rebuildable indexes are not in the snapshot; follow the
[recovery guide](../../../docs/operations/recovery.md). Values that still set
`backup.enabled=true` are refused, so an upgrade cannot drop a backup silently.

## Labels and verification

Custom `podLabels` apply to the server pod
and cannot replace chart identity labels. The ServiceMonitor scrapes the main
Service only, so each pod is scraped once. With `auth.enabled`, `/metrics`
answers only an Admin credential (the host administrator's in multi-tenant
mode): create a Secret holding that account's API token and name it in `metrics.serviceMonitor.bearerTokenSecret` (`name`, `key`);
the chart refuses to render a ServiceMonitor without it.

From the repository root, with Task, Helm, Bun and Docker installed:

```sh
task helm     # render and check both editions
task docker   # build both images, then the live checks against them
```

The live check starts an isolated container with the rendered environment and
security settings, seeds a synthetic document and exports it with the bundled
CLI.
It removes its containers, network and temporary files. This is Docker/HTTP
verification, not a Kubernetes cluster deployment or restore drill.
