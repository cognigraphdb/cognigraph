# Authentication

## Auth bootstrap

With auth enabled, `COGNIGRAPH_ADMIN_PASSWORD` bootstraps the default tenant's
`admin` identity and the separate `COGNIGRAPH_HOST_ADMIN_PASSWORD` bootstraps
the control-plane-only `host-admin` identity. Either bootstrap password also
requires `COGNIGRAPH_JWT_SECRET` at startup. Never reuse those passwords.
The server refuses to start with a session secret shorter than 32 bytes, or
with any of these three set to a value `.env.example` once shipped as a
placeholder; the refusal names the setting, never its value.
Issue API tokens (the secret is shown once; only its hash is stored) or use JWT
sessions. For this example export `COGNIGRAPH_ADMIN_PASSWORD` in the shell
and use a server with a `docs` collection.

```sh
BASE_URL=http://127.0.0.1:3000
TOKEN=$(jq -n -e '{username:"admin", password:env.COGNIGRAPH_ADMIN_PASSWORD}' |
  curl -fsS "$BASE_URL/api/auth/login" -H 'content-type: application/json' --data-binary @- |
  jq -er '.token | select(type == "string" and length > 0)') &&
curl -fsS -H "Authorization: Bearer $TOKEN" "$BASE_URL/api/documents?collection=docs"
```

### Usernames and tenants

A username is unique within its tenant; two tenants may each have an `ann`.
The login body takes an optional `tenant` (`{"username":"ann","password":"...","tenant":"acme"}`).
Without it, the server signs in to the one account of that name whose password
matches. If the same password opens accounts in more than one tenant, the
answer is 401 with the code `tenant_required`, asking for `tenant`; a wrong
password is always reported as invalid credentials, without a code, so
sign-in does not reveal which tenants hold a name.

The clients send the tenant too: the console's login form has a **Tenant**
field (shown on Enterprise, and on any server that asks for it),
`cognigraph login USERNAME --tenant acme` and the TypeScript client's
`login(username, password, { tenant: "acme" })`.

The bootstrap names are reserved: `host-admin` belongs only to the bootstrap
HostAdmin, in every tenant, and in the default tenant `admin` may only be an
Admin. Creating a user with a reserved name answers 409 whether or not the
account exists. Other tenants may name their own users `admin`.

### Passwords and sessions

Sign-in failures are throttled per username and client address
(`COGNIGRAPH_LOGIN_FAILURE_LIMIT`, default 5 in 15 minutes; see the
[configuration reference](configuration.md)): a throttled sign-in answers
429 with a `Retry-After`. A username that has no account takes as long to
refuse as a wrong password for one that has, and password hashing runs off
the threads that serve other requests, a few at a time.

A JWT session is checked against the stored user on every request. Each user
has a session epoch that every session carries; changing the password or
revoking sessions moves the epoch on, and sessions issued before that are
refused with 401. API tokens are separate credentials: a password change or a
session revoke leaves them working, and they are revoked one by one.

In the console, a change of your own password or a sign out everywhere ends
the console's session too, so it asks you to sign in again. A wrong current
password (401) keeps you signed in. An Admin's user page resets other users'
passwords and ends their sessions; for the Admin's own account it points to
the account menu, which asks for the current password.

| Who | Change | How |
|---|---|---|
| Any user | Own password | `POST /api/auth/password` with `current_password` and `new_password`, or the console's account menu (Change password) |
| Any user | Sign out everywhere | `DELETE /api/auth/sessions`, or the console's account menu (Sign out everywhere) |
| Tenant Admin | Reset a user's password in the tenant | `POST /api/users/{key}/password` with `password`, or `cognigraph user password KEY` (password from `COGNIGRAPH_PASSWORD` or stdin), or Reset password on the user's console page |
| Tenant Admin | End a user's sessions | `DELETE /api/users/{key}/sessions`, or `cognigraph user revoke-sessions KEY`, or End sessions on the user's console page |
| Operator | `admin` or `host-admin` password | Change `COGNIGRAPH_ADMIN_PASSWORD` or `COGNIGRAPH_HOST_ADMIN_PASSWORD` and restart |

While a bootstrap variable is set it owns that account's password. At start-up
a value that no longer matches the stored password is applied, the account's
sessions are revoked and the log says so, naming the variable. The API refuses
to change that password with 403 and names the variable to change instead.
Unset the variable to manage the account's password through the API; the last
applied password stays. Changing `COGNIGRAPH_HOST_ADMIN_PASSWORD` and
restarting is the host-level reset for a lost `host-admin` password. Each
bootstrap looks only at the default tenant. If its name is held there by an
account of another role (only a store written by an older version can hold
one), the server does not start: it exits with the configuration-error code
and names the user, its role and the variable, so the user can be renamed or
deleted, or the variable unset.

`GET /api/auth/session` reports the verified user, granted scopes (kebab-case
wire names), server edition and `auth_enabled`. Every valid role can inspect
its own identity without obtaining data or tenant-admin authority. The endpoint
uses the normal bearer, active-tenant and isolated-store admission checks and
returns `Cache-Control: no-store`. Revoked, expired or stale identities return
401; inactive tenant access is refused. With auth disabled, it returns
`user: null` and an empty scope list, not an Admin principal.

Roles: `admin` (tenant data/operations, governance trust bootstrap and
recovery, but no policy author/approve/promote/artifact-attest authority), `editor`
(read/write data), `viewer` (read), `script-runner` (read-only Lua),
`policy-author` (signed promotion-policy or Semantic Repair revision),
`policy-approver` (independent signed policy or Semantic Repair review),
`promoter` (evidence, signed selection, M26 generation build, and signed
deployment decisions),
`artifact-attestor` (signed external artifact manifests only), and `host-admin`
(tenant lifecycle only). Route groups declare read/write scope pairs;
GET/HEAD normally select the read scope and other methods the write scope.
Lua typed CRUD, edge, and batch mutations require `documents:write`. All public
query text is parsed CGQL, regardless of role.
`/api/search/query` always parses read-only CGQL; a non-`cgql` language request
is forbidden even for Admin. Lua `graph.query()` is
available to callers with `lua:execute`: it is read-only unless the caller also
has `documents:write`, which enables permission-gated CGQL mutations. Auth-disabled Lua
stays read-only, so disabling RBAC does not silently enable a scripting
mutation surface; a refused write answers 403 with
"<binding> is refused: Lua is read-only when authentication is disabled".
Use typed APIs or explicit CGQL.

Lua scripts cannot access `jit`, `loadstring`, or the other disabled loaders.
JIT disabling and hook installation fail closed. Instruction checks run every
1,000 Lua instructions; `pcall`, `xpcall`, and coroutines cannot suppress
resource termination. The configured CGQL time allowance starts once per
script, including parsing and typed graph callbacks, and is not renewed by
another query. Dropping or timing out a request signals the Lua worker and
cancels pending backend futures. Cleanup waits for worker completion and
invalidates the caller's result cache if the script tried to write, also after
partial writes. Synchronous
backend work must yield or return before cancellation can take effect; it is
not forcibly killed, and already committed writes remain committed. A script
stopped by the instruction limit, the time budget, the memory ceiling or the
limit on nested library calls, also while its result is written out as JSON,
answers 422 with `code: "lua_limit_exceeded"`
([Lua script errors](../reference/http-api.md#lua-script-errors)); the outer request timeout returns 408.

Governed construction ingestion requires atomic batches. Native provides the
all-or-nothing replacement used by construction and M26 materialization.
Capability checks reject unsupported test or embedding implementations before
preparatory writes; they do not grant access to protected collections.

When moving
an older store to the occurrence model, legacy chunk rows without raw
`chunk_id` must be rebuilt with their derived `mentions` and `facts` rather
than overwritten ambiguously.

### Console tenant onboarding

On an Enterprise multi-tenant server, sign in as `host-admin` and open **Tenants**.
Create a tenant, then complete **Set up first administrator** with a username
(unique within that tenant) and a password. If you close this step, the tenant remains;
use **Set up admin** on its active tenant row to resume. The server refuses setup
if any Admin already exists in that tenant. This is an initial bootstrap step,
not a password-reset or additional-user endpoint.

After success, sign out, sign in as the new tenant administrator and open
**Users**. The form shows the authenticated tenant and cannot select another
tenant or create a host-admin. Community offers Admin, Editor, Viewer and
Script runner; Enterprise also offers Policy author, Policy approver, Promoter
and Artifact attestor. These governance roles have their declared governance
scopes and no tenant data access. Account roles cannot be edited through this
console. Governance accounts can sign in to an identity/service overview; signed
governance workflows still use the API. Creating a governance account does not
provide a complete governance UI.

Onboarding leaves the host-admin session unchanged and does not retain the new
password after completion. The tenant form uses server-default quotas;
`max_active_jobs` is enforced.

A tenant whose deletion started but did not finish (see **Delete** below) is
listed as **Deleting**, not Suspended. Its row offers only **Finish deletion**,
which repeats the deletion; it cannot be resumed or given an administrator.
Creating a tenant whose store files are already in the data directory is
refused, and the dialog says so: the console never attaches existing files.
Adopt them with `cognigraph tenant create NAME --adopt`, or have an operator
move them away first.

### Console capability policy

The console verifies `/api/auth/session` before mounting pages and periodically
rechecks the identity. Saved browser metadata does not grant capabilities.
Navigation and direct URLs use the same policy: unsupported editions and roles
receive an explanation before the page starts data requests. Revoked identities
return to login; temporary background transport failures retain the last verified
context while the normal health indicator reports availability. API authorization
still governs every request.

Readers can browse documents and run read queries. Enterprise readers can also
inspect neurons and run construction evaluation and gate advice, which call no
model, while graph-writing roles can propose/review neurons, run mutation
stages and run answer evaluation, which spends completion calls. The current Graph
explorer calls POST `/api/graph/traverse`, which requires GraphWrite under the
server's existing method-based route policy. Read-only users can use Query.
Host-admin can manage Enterprise tenants without acquiring tenant data access.

Authentication-disabled development permits existing direct data operations,
read-only Lua, cache operations and Enterprise neuron/construction operations.
The console labels this mode and hides user/tenant administration; snapshot
export and signed governance require authenticated identities. It clears saved
identity/token metadata when the server explicitly reports disabled auth.

### Token hygiene

Tokens are non-expiring by default; set `COGNIGRAPH_TOKEN_TTL_SECS` (e.g.
`7776000` = 90 days) to give every new token an expiry, or pass
`expires_in_secs` per token (`0` = explicitly non-expiring, either way).
Expired tokens fail exactly like revoked ones but stay visible in
`GET /api/users/{key}/tokens` with `"expired": true` for audit; revoke them to
remove the records. Rotate instead of revoke+recreate when a credential
may be exposed or on a schedule: `POST
/api/users/{key}/tokens/{token_key}/rotate` keeps the record and key, issues a
fresh secret and expiry window, and kills the old secret immediately.
Recommended production policy: `COGNIGRAPH_TOKEN_TTL_SECS=7776000` and
rotation on personnel change or suspected exposure.

## Multi-tenancy

**Edition:** Enterprise

One backend store per tenant — isolation is structural, not a filter:
a request's tenant is resolved in the auth middleware and every backend
call routes to that tenant's store; there is no cross-tenant read path
for any role. Setup:

```sh
COGNIGRAPH_DATA_DIR=/var/lib/cognigraph \
COGNIGRAPH_AUTH_ENABLED=true \
COGNIGRAPH_ADMIN_PASSWORD=... \
COGNIGRAPH_HOST_ADMIN_PASSWORD=... \
COGNIGRAPH_JWT_SECRET=... \
cognigraph-server
```

A tenant or user record that this version cannot read (one written by a
newer version, or restored or edited outside the server) is never treated as
absent. Requests that depend on it answer 503 naming the record: every
request of that tenant, the default tenant included, and listing users. The
start stops at tenant recovery, naming it. Repair the record by running the
version that wrote it or by restoring the control store.

- **Tenant lifecycle** (host-admin role, `TenantAdmin` scope — manages
  tenants, never reads their data): `cognigraph tenant list | create
  NAME | suspend NAME | activate NAME | delete NAME`.
  - **Suspend/resume** refuses the tenant's users at middleware (including
    login), checkpoints current durable work, and parks its queue while keeping
    the store and files untouched. Nonterminal jobs still consume global queue
    capacity. Activation reconciles catalog/archive state, rebuilds active
    accounting, and only then removes the admission fence and reschedules work.
    Suspension does not free resident-mode memory. Already-admitted ordinary
    data requests may finish against their captured store and cache; suspension
    closes admission and is not cancellation of every synchronous request.
  - **Delete** removes the tenant record
    AND its users and tokens, evicts the open store handle, and
    quarantines `{name}.redb`, matching `.tantivy` directories and unfinished
    `.tantivy.tmp` copies, `.vectors` sidecars, and unfinished `.vectors.tmp`
    builds, including legacy names.
    They are renamed to `<entry>.deleted-{millis}` in `COGNIGRAPH_DATA_DIR`. Recreating the
    name starts empty — it never reattaches to quarantined data. The
    default tenant cannot be deleted (suspend it instead).
    The steps run in a fixed order: the record is suspended and marked with
    `deleting_since`, the files move (the database last), and only then do
    the record, users and tokens go. While waiting for running work to
    finish, DELETE keeps the original tenant identity and deletion marker.
    If another request finishes first, the delayed request reports
    `deleted: false` and moves no files. If the name now belongs to another
    tenant or the marker has changed, it returns 409 and leaves the current
    tenant untouched. Check the tenant identity and `deleting_since` before
    retrying. A new DELETE targets the current owner of the name.
    If a step fails (the data directory is
    not writable, an I/O error) DELETE answers 500 and the tenant stays
    suspended and marked: it cannot be reactivated or recreated, and
    repeating DELETE finishes it. A deletion interrupted by a stop is
    finished at the next start, before job recovery; one that still fails
    there is logged and stays suspended. Admitted requests are
    pinned to the original incarnation/store/cache, so a delayed provider or
    Lua result cannot write into a replacement tenant or reopen an absent name.
    Such requests may still write the quarantined database until they drain;
    wait for outstanding requests/workers to finish, or stop the server cleanly,
    before recovering or purging those files. User/token administration holds
    the lifecycle lock through its control-store operation and rechecks the
    administrator after any lifecycle wait.
  - **Recover a deleted tenant**: before recreating the name, rename
    the quarantined files back (`mv acme.redb.deleted-1752… acme.redb`)
    and `cognigraph tenant create acme --adopt` (HTTP:
    `"adopt_existing_store": true`) — users must be recreated. Without the
    flag, creation refuses a name whose store files are already in the data
    directory, so leftover files are never attached by accident; with it,
    creation refuses when there is no `{name}.redb` to adopt. Files that an
    older version quarantined can have an earlier format: creation refuses them with
    503 until `cognigraph store upgrade acme.redb` or the next start has
    [moved them](recovery.md#upgrading-to-2190-the-store-is-rewritten).
    **Purge** (actual data removal) is deliberately manual: inspect the
    quarantined entries and remove the selected files and directories under
    your retention policy. Tantivy quarantines are directories.
- **Users**: `cognigraph user create alice editor --tenant acme` —
  roles keep their meanings within the tenant. Legacy users (no tenant
  field) are the implicit `default` tenant.
- **Backup/restore per tenant**: `cognigraph export/import` under a
  tenant user operates on that tenant's store by construction (the
  facade routes it). File-level: each tenant is one redb file.
- **Native schema upgrade**: a newer binary moves the databases of all tenants
  to its format before it takes requests, and older binaries then refuse these
  files; see
  [upgrading](recovery.md#upgrading-to-2190-the-store-is-rewritten) and
  [what an upgrade keeps](../architecture/native-storage.md#schema-upgrade-and-rollback).
  Retain a pre-upgrade backup of every tenant file for binary rollback, or use
  JSON export/import into a separate older database. Normal restarts retain
  identity. Restoring a physical backup preserves its UUIDs, and new commits
  get new revisions so divergent restores cannot reuse obsolete indexes.
- **Caches** are per-tenant in-memory (a shared cache would be a
  cross-tenant side channel); the persistent query cache is not yet
  supported in multi-tenant mode.
- **Migration of an existing single-store deployment**: stop the
  server, `mv store.redb $DATA_DIR/mytenant.redb`, start with
  `COGNIGRAPH_DATA_DIR`, `cognigraph tenant create mytenant --adopt`, and
  point its users at the tenant (`--tenant mytenant` on creation, or
  patch the user documents). Reversible by moving the file back.
- **Overhead** (measured): ~30 ms one-time lazy open per tenant store;
  100 open stores verified in-test.

Single-tenant deployments: do nothing — without `COGNIGRAPH_DATA_DIR`
nothing changes, byte for byte.
