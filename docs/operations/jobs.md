# Jobs

**Edition:** Enterprise

## Durable governed jobs (M16-M17)

Durable jobs cover four kinds. Every generic submission is `{kind,input}`;
unknown envelope/input fields are rejected. The accepted input shapes differ:

| Kind | Input and submission bounds | Frozen execution data and behavior |
|---|---|---|
| `construct.ingest` | `space_type`, 1–100,000 `chunks` | Resolved space and accepted neurons plus supplied chunks; atomic per-checkpoint reconciliation. Needs an existing space and Native atomic batches. |
| `construct.evaluate` | `space_type`, optional `eval`, optional `promotion_context` | Resolved EvalSpec/context; `eval.space_id` must match. Omitted/null eval uses the stored spec. Ordinary evaluation reads graph facts during execution; M21–M23 verify and freeze their artifact-derived inputs under the separate governance contract. |
| `construct.draft` | New `space_type`, nonempty `chunks`, optional `sample_cap` (40) | Chunks grouped by trimmed title, at most 2,000 groups; untitled chunks share one group. Always per-document, two main-provider completion calls per group. The accumulator is inert and cannot be accepted while `drafting`. Each pass re-checks that the space is still new; a resumed pass continues only the accumulator its own job wrote (`drafting_job`) and fails, writing nothing, when that draft was deleted, replaced or accepted meanwhile (retry with `--mode restart` to draft from the first document). A first pass does not replace an accumulator another queued or running job writes, and a pass writes nothing when the stored draft changed while its completions ran. |
| `sideviews.generate` | Ordinary `collection`, optional `text_field` (`text`), `count` (12), `regenerate` (false) | At most 10,000 exact source keys; text and configured providers are read when work executes. Requires side-view completion, embedding, and Native atomic batches. |

All jobs cap canonical submitted input at 16 MiB; `/api/jobs`,
`/api/sideviews/generate`, and `/api/construct/draft` allow a 16 MiB + 64 KiB
HTTP body for the envelope. Other construction routes use the normal 2 MiB
body limit. HTTP size failures return 413; invalid typed JSON is 422 and
semantic job-input validation is 400. Capacity failures return 429.

Submission requires graph-write authority and a 1–128 character printable-ASCII
`Idempotency-Key`. The same key plus the same canonical submitted `{kind,input}`
returns the existing live or archived job (200, `replayed: true`); changed reuse
returns 409. New work returns 202 and `Location: /api/jobs/{id}`. Idempotency is
scoped to the tenant incarnation across all four kinds and convenience routes.
It does not treat omitted defaults as identical to explicit defaults. Listing
and status require graph-read authority. Cancel and retry require graph-write
authority and either original ownership or Admin. Persistent storage is required
for restart recovery; completed work is not rolled back by cancellation.

The tenant-scoped lifecycle and Admin operations are:

```text
POST /api/jobs                       submit {kind, input}
GET  /api/jobs                       bounded cursor summaries (default)
GET  /api/jobs/{id}                  detail, result/error, and audit events
POST /api/jobs/{id}/cancel           cooperatively cancel live work
POST /api/jobs/{id}/retry            resume or restart eligible live work
GET  /api/admin/jobs/status          tenant queue, limits, and catalog state
POST /api/admin/jobs/recover         finish jobs stranded with no worker
POST /api/admin/jobs/reconcile       inspect or repair catalog/archive drift
POST /api/admin/jobs/archive         copy terminal records out of the hot queue
POST /api/tenants/{name}/admin       HostAdmin provisions the first tenant Admin
POST /api/tenants/{name}/quotas      HostAdmin quota update
```

### Directed construction and asynchronous drafting

`POST /api/construct/directed` is synchronous, with a required `space_type`,
nonempty `taxonomy`, and 1–32 chunks per request. Each taxonomy entry supplies
`relation`, `description`, and nonempty `require_in_sentence` vocabulary.
Relations must be nonblank and unique after trimming; vocabulary must include
at least one nonblank phrase. Unknown top-level fields fail. It needs graph-write
scope and the main completion provider, and sends one completion request over
all chunks. It uses the normal 2 MiB body ceiling and
`COGNIGRAPH_REQUEST_TIMEOUT_SECS` (30 seconds by default); split larger corpora
into consecutive requests. There is no `construct.directed` job kind.

A missing space is created as an accepted, rule-less space once the model has
answered, so a failed completion creates nothing. Facts pass taxonomy, quote,
endpoint, and affirmative-restraint gates. Text is NFC before hashes and spans;
quote matching also tolerates ASCII case and whitespace runs. For each supplied
chunk, a valid result atomically replaces **the directed facts of the requested
relations**, even if no proposal survives or the model returns
`{"facts":[]}`. Rule-grounded facts and directed facts of other relations stay
while the chunk's text is unchanged; changed text removes every earlier
occurrence of the chunk. Other chunks keep their evidence. Malformed/failed
completions do not replace occurrences.
Model output may vary between calls, so request replay is not a frozen result.
Active governed deployments fence this legacy writer before provider calls;
use the governed workflow for deployed generations. See the
[construction examples](../examples/construction/README.md).

`POST /api/construct/draft` defaults to synchronous drafting; `per_document: true`
groups by trimmed title. `async: true` requires `Idempotency-Key`, always groups
per document, and returns a `construct.draft` job envelope (202 new, 200 replay).
The generic job input accepts neither `async` nor `per_document`: the wrapper
removes those controls. `sample_cap` omitted/null defaults to 40; zero samples
one chunk, while checks still use the full corpus. Async mode bounds groups at
2,000 and checkpoints into `space_type_drafts/{space_type}`. Its status remains
`drafting` until the final `draft` result can be reviewed and explicitly accepted.
Provider/model configuration is not pinned by a job: restarting with changed
settings can change later attempts. Settings are resolved at startup, with no
environment-based hot reload. Use durable drafting for multi-document
corpora that can exceed the HTTP deadline.

### Side-view generation and configuration

`POST /api/sideviews/generate` is a convenience submission for
`sideviews.generate`, with the identical input and idempotency namespace as
`POST /api/jobs`. The source collection must be ordinary; system, governed,
generated, and slash-containing collection names are ineligible. Source
collection names, keys, and parent handles preserve exact Unicode identity.
Missing/deleted parents and absent, non-string, or blank text are skipped.
`text_field` selects a top-level field; omitted/null/blank selects `text`.
`count` omitted/null defaults to 12; nonnegative integers are accepted and
clamped to 1–50. It is a requested count, not a guarantee of that many model
pairs. Negative/fractional counts fail input validation.

Existing rows cause a parent to be skipped unless `regenerate: true`. Regeneration
atomically replaces a parent's rows after successful completion/embedding;
provider failure preserves its earlier rows, and so does a completion that
returns no pairs (nothing is published for that parent).
`side_views_written` counts rows inserted by batches that reached a
checkpoint: after a failed job is resumed, parents published before the
failure in its unfinished batch are skipped as already done (unless
`regenerate`) and not counted again. Only source keys are frozen, not
text, completion model, or embedding model. Newly added documents are outside
that job. Deletes cascade through the shared lifecycle; deleting/recreating a
source during a provider call rejects stale publication, and retry uses the
current source. `side_views` carries a non-unique index on `document_id`
(`side_views_document_id`), declared when side views are first written or, on
a store from an earlier version or a restored snapshot, on the first lookup;
a delete or a batch of deletes finds each parent's side views through it
instead of reading the whole collection. Submission reads only the source's
keys, at most one past the 10,000 cap. Ordinary updates require explicit regeneration. Recovery from
old malformed Unicode references follows the [reference-repair procedure](reference-repair.md).

Each lane's provider and model are chosen independently in the
[configuration reference](configuration.md#configuration-reference).
For example, set the main lane to OpenAI/Luna and the side-view lane to Gemini
with both provider keys configured. Merely setting `COGNIGRAPH_SIDEVIEWS_MODEL`
keeps the inherited provider. Dedicated review judges use the shared validated
OpenAI endpoint and their explicit models.
Their qualification rules remain separate. Side-views remain non-authoritative retrieval aids; hybrid
retrieval must explicitly set `include_side_views: true`.

### Listing and cursor compatibility

`GET /api/jobs` pages by cursor. The response has `pagination: "cursor"`, `total: null`, a
bounded `scanned` count, and `next_cursor`; feed that cursor into the next
request until it is null. Cursors are opaque, tenant-incarnation scoped, and
bound to the `kind`, `status`, and `archived` filters. Reusing one with changed
filters, another tenant, or a replaced tenant incarnation returns HTTP 400.
Status filtering is a live queue view, not a frozen snapshot, so a concurrent
transition can change which later page contains a job.
Cursors are versioned (`v2.`, storage position base64url encoded); any other
version is refused as stale.

The `archived` filter is `exclude` (default), `include` (hot and archived), or
`only`. The exact-total `offset` listing was removed: a request with `offset` is
refused with HTTP 400 naming `next_cursor`, and so is `cognigraph job list
--offset`.

The CLI mirrors these surfaces. Prefix a JSON file with `@`; without that
prefix the argument itself must be valid inline JSON:

```sh
cognigraph job submit construct.ingest @chunks.json --idempotency-key import-2026-07
cognigraph job submit construct.evaluate @eval.json --idempotency-key eval-2026-07
cognigraph job submit construct.draft @draft-input.json --idempotency-key draft-1
cognigraph job submit sideviews.generate @sideviews-input.json --idempotency-key sideviews-1
cognigraph job list --status queued --archived exclude --limit 1
cognigraph job list --status queued --archived exclude --limit 1 --cursor NEXT_CURSOR
cognigraph job status JOB_ID
cognigraph job cancel JOB_ID --reason 'superseded source snapshot'
cognigraph job retry JOB_ID --mode resume --idempotency-key retry-1
cognigraph job queue-status
cognigraph job reconcile --dry-run --limit 1
cognigraph job reconcile --dry-run --limit 1 --cursor NEXT_CURSOR
# Start apply from the beginning. Continue only with a cursor from apply.
cognigraph job reconcile --limit 1
cognigraph job reconcile --limit 1 --cursor APPLY_CURSOR
cognigraph job archive --before-ms 1780000000000 --dry-run --limit 100
cognigraph job archive --before-ms 1780000000000 --dry-run --limit 100 --cursor NEXT_CURSOR
```

Use the previous reply's `next_cursor` only with the same filters and
mode. Stop when there is no cursor. Listing scans current rows after the
position in the cursor. A job changing state does not expire the cursor.
Rows can enter or leave the filter between pages. To see the latest list
from the beginning, request a fresh first page without a cursor.

The equivalent Admin requests expose the same bounded controls and return a
`next_cursor` when another slice remains:

```sh
curl -H "Authorization: Bearer $ADMIN_TOKEN" \
  http://127.0.0.1:3000/api/admin/jobs/status
curl -H "Authorization: Bearer $ADMIN_TOKEN" \
  -H 'content-type: application/json' -X POST \
  http://127.0.0.1:3000/api/admin/jobs/reconcile -d '{"dry_run":true,"limit":100}'
curl -H "Authorization: Bearer $ADMIN_TOKEN" \
  -H 'content-type: application/json' -X POST \
  http://127.0.0.1:3000/api/admin/jobs/archive \
  -d '{"before_ms":1780000000000,"dry_run":true,"limit":100,"reason":"retention review"}'
```

`job queue-status`, `job recover`, `job reconcile`, and `job archive` call tenant-local Admin
endpoints. A HostAdmin deliberately cannot inspect tenant jobs; it can manage
admission policy through the separate TenantAdmin endpoint. For example:

```sh
curl -H "Authorization: Bearer $HOST_ADMIN_TOKEN" \
  -H 'content-type: application/json' -X POST \
  http://127.0.0.1:3000/api/tenants/acme/admin \
  -d '{"username":"acme-admin","password":"use-a-separate-secret"}'
curl -H "Authorization: Bearer $HOST_ADMIN_TOKEN" \
  -H 'content-type: application/json' -X POST \
  http://127.0.0.1:3000/api/tenants/acme/quotas -d '{"max_active_jobs":25}'
```

`POST /api/tenants/{name}/admin` is a narrow bootstrap/recovery operation: it
creates only an `admin` in the named active tenant and returns `409` once that
tenant already has one. After bootstrap, that tenant Admin provisions its
editor/viewer, M19 policy-author/policy-approver/promoter identities, and M20
artifact-attestor identity through `/api/users`; HostAdmin never gains tenant
data or governance scopes.
The CLI equivalent is `cognigraph tenant bootstrap-admin acme acme-admin`
(password from `COGNIGRAPH_PASSWORD` or stdin).

The process exposes one `cognigraph_jobs_active` count per status. A locally
requested cancellation stays in `cancel_requested` until the terminal record
is saved or the tenant is retired. This also covers a cancellation requested
after startup recovery failed, before the process reconstructed its capacity
slot. Other slots count as `running` during execution and `queued` otherwise.

`max_active_jobs` counts `queued`, `running`, and `cancel_requested` jobs in the
tenant incarnation. It may be any non-negative integer up to
`COGNIGRAPH_JOB_MAX_ACTIVE_PER_TENANT`; zero blocks new admission. Sending null
removes the override. Lowering a quota below current usage never cancels or
drops accepted work—it blocks new submissions and retries until the queue
drains. The process-wide `COGNIGRAPH_JOB_MAX_ACTIVE_TOTAL` limit applies in
addition. A capacity rejection is HTTP 429 with `Retry-After: 1`; replaying an
accepted submission or an already applied retry on a live job remains allowed
while the job quota is full.

When startup cannot open a store that may contain unfinished work, the
global count is incomplete. Until recovery can count that work, new
submissions and retries in any tenant receive 429. This includes work in
suspended tenants. Already accepted requests can still be replayed during counting.
Tenants known to have no pending work do not delay admission.

A replay still needs an open tenant store. If all slots are in use and
the requested store is closed, the server can return 429 with
`Retry-After: 1` before checking the idempotency key, even after recovery
has finished. Retry the same request with the same key once a slot is
available. A full store pool does not consume another job slot.

Quota merge/write and final job-slot reservation share one transition barrier.
If a lowering request succeeds first, an in-flight candidate must observe the
new limit; if the job reservation succeeds first, that already accepted job is
allowed to drain under the lower quota.

### Fair scheduling and recovery

One process-local dispatcher runs exactly one operation step at a time. Jobs
are FIFO within each tenant. Ready tenants rotate round-robin after each durable
checkpoint, so one large job yields the singleton writer after every batch.
An ingest batch is `COGNIGRAPH_JOB_INGEST_BATCH_SIZE` chunks (25). The
model-bound kinds, `construct.draft` and `sideviews.generate`, checkpoint
every `COGNIGRAPH_JOB_MODEL_BATCH_SIZE` documents (1), frozen into the job at
submission: a draft document costs up to two completions and a side-view
document one completion and one embedding call, each bounded by the provider
timeout. Cancellation, pause, suspension and shutdown are observed and other
tenants' jobs get their turn at these boundaries, so with the default a
model-bound job stops, and yields, within one document's model calls, and a
crash loses at most that document's calls. Evaluation has no intermediate
checkpoint and yields when that evaluation finishes. This is process-local
fairness, not a distributed scheduler.

Tenant suspension and deletion take the lock that every authenticated
request's admission takes only to record the change and fence the tenant;
they wait for its running step after releasing it, for at most
`COGNIGRAPH_TENANT_DRAIN_TIMEOUT_SECS` (30). A suspension returns after that
wait either way (the step still stops at its next checkpoint); a deletion
whose step is still running at the drain deadline answers 409. If the
outer request deadline (`COGNIGRAPH_REQUEST_TIMEOUT_SECS`) expires first,
the client may receive 408 even after the deletion intent was recorded.
After either response, list tenants and compare the incarnation and
`deleting_since` with the original operation. A missing record may mean
deletion finished. Never retry against a replacement. For the same suspended
incarnation with the same pending intent, let the step finish before retrying
DELETE. Startup also resumes pending deletions. Activating a tenant while a step
from before its suspension is still finishing is refused with 409.

Ingest recovers **at least once**: a forced stop can replay the last uncertain
batch, whose occurrence-replacement effects are idempotent. Cancellation takes
effect at an ingest batch boundary and does not undo committed construction;
evaluation cancellation is observed before its terminal result checkpoint.
A tenant suspension or shutdown parks a batched job (ingest, draft, side
views) at a batch boundary only while work remains. A job whose final batch
commits during the suspension or shutdown finishes there. A cancellation that
arrived during that batch is kept on the success event as "cancellation
arrived after the final operation committed".

An accepted retry during worker cleanup keeps its place in the scheduler.
When all tenant stores are in use, the worker waits between attempts to
acquire one. This does not start another job attempt or block ready tenants.
Suspension and shutdown still park pending work.

Restart recovery rebuilds active counts and schedules existing durable work
without discarding it merely because a quota was later lowered. Suspended
tenants are also rebuilt into the global active count but remain fenced and
unscheduled. In multi-tenant mode the control store records which tenants have
durable work that is not finished, a submission or a retry recording it
before the job is queued (a retry whose record cannot be written is refused
and changes nothing); startup opens and recovers only those tenants, and any
other tenant is checked when its first request arrives. The
first start after an upgrade, before that record exists, recovers every tenant
once. Startup aborts before binding HTTP only if the tenant list cannot be
read. A tenant whose records cannot be recovered is fenced instead. When its
job records fail, its durable jobs are neither admitted nor run; when its
promotion records are refused, its promotion and governance changes are. Its
other requests are served, and so are the other tenants. A deferred tenant
whose recovery fails on its first request is fenced the same way and that
request is served. The health routes show that a tenant is fenced, not which
one: see [finding the fenced tenant](#finding-the-fenced-tenant).

A tenant is not fenced because every open tenant store was in use
(`COGNIGRAPH_MAX_OPEN_TENANT_STORES`) when its turn came: that says nothing
about its records. Startup logs `tenant recovery waits for a store`, finishes,
and recovers the tenant in the background as soon as a store can be closed,
without waiting for a request. A first request that meets a full pool answers
429 with `Retry-After`, and the next one recovers the tenant.

Two Admin routes run the whole recovery of a tenant fenced this way again,
jobs and promotion records, and lift the fences when it succeeds; so does a
restart. Either one writes records and resumes queued work. Only the jobs
route has a preview. Both apply routes can answer 409 if a worker is still
active when retrying recovery of a fenced tenant. Wait for that worker to
finish and retry. A busy response alone does not establish a conflict in
the stored authority. Both also answer 409 when the stored promotion records
contradict each other or their digests; the message says which check failed,
and a retry answers the same until the records are repaired.

| Request | CLI | Tenant fenced by a failed recovery | Any other tenant |
|---|---|---|---|
| `POST /api/admin/jobs/recover` with `{}` | `cognigraph job recover` | recovers it again | finishes stranded jobs |
| the same with `{"dry_run": true}` | `cognigraph job recover --dry-run` | refused with 409, nothing changes | lists stranded jobs, writes nothing ([first request](#the-first-request-after-a-start)) |
| `POST /api/admin/promotions/recover`, no body | `cognigraph promotion recover` | recovers it again | validates the promotion records and repairs their heads |

The preview of a fenced tenant is refused because only the retry could show
what recovery would do. `POST /api/admin/promotions/recover` always applies
and reads no body: a `dry_run` sent to it is ignored, not refused. To look at
a fenced tenant without changing it, read its two Admin status routes below.

A worker error or panic clears stale running/scheduler state and attempts a
durable failed transition; its slot is released only when that terminal write
succeeds. If that write panics too, only this job is affected: job health names
it until its tenant's jobs are recovered or the server restarts.

#### Finding the fenced tenant

`GET /health/jobs` and `GET /health/promotions` need no credential, so they
name no tenant and give no cause. The tenant and the error are in the server
log and, for that tenant's own Admin, in the two status routes:

| Where | Job records failed | Promotion records refused |
|---|---|---|
| `GET /health/jobs` | 503, `"jobs": "unavailable"` | 200 |
| `GET /health/promotions` | 200 | 503, `"promotions": "unavailable"` and the fixed text `promotion repository unavailable` |
| server log, when the recovery fails | `tenant recovery failed` with `tenant` and `error` | the same |
| server log, at each failing probe | `jobs readiness probe failed` with every affected tenant and its error | no tenant |
| `GET /api/admin/jobs/status`, `cognigraph job queue-status` | `paused: true`, the error in `pause_reason`, naming a record that does not parse | not reported |
| `GET /api/admin/promotions/status`, `cognigraph promotion status` | not reported | 503 naming the record that does not parse, or `healthy: false` with the cause in `health_error` |

Start with the log: search it for `tenant recovery failed`. When both parts of
a tenant's recovery failed, that line has both errors, the one of the jobs
first. `pause_reason` has the job error only, and the promotion status the
other. A record that does not parse, whichever part it belongs to, is named by
collection and key:

```text
durable job recovery failed for tenant `acme`: Stored record cannot be read: stored record `_cognigraph_jobs/4f1c…` does not parse: invalid type: string, expected u32
```

The part after "does not parse" says what is wrong with the record's shape and
does not quote the value found there. Recovery stops at the first such record
of each part, so after a repair the next attempt may name another one.

A store file that cannot be opened or read is logged the same way, and both
status routes answer 500 with the storage error. `GET /health/promotions` stays
at 200 then, because it reports refused records and not a store that failed to
answer; `GET /health/jobs` answers 503.

#### The first request after a start

A tenant that startup deferred is recovered when the first request of one of
its users is admitted, before the route reads the request. So the first
request can write to the tenant's store even when it is a read or has
`dry_run` set: missing or stale catalog rows are written, duplicate and orphan
ones removed, and promotion and deployment heads repaired. A recovery preview
sent first reports the state after those repairs. Its promise covers the
route's own work: it writes no record beyond that recovery, and a later
preview writes none at all. When a record cannot be recovered at that moment,
the tenant is fenced and that first preview is already refused with 409; a
store that cannot be opened answers with its own error (500), and later
previews with 409 until a recovery succeeds. When every open tenant store is
in use, nothing is recovered and nothing is fenced: the answer is 429.

To compare a store before and after a preview, send any other authenticated
request for the tenant first, for example `GET /api/admin/jobs/status`, and
take the first copy after it. To see what the recovery itself changes, copy
the stopped store before the start. A store that is not split by tenant, and
a tenant with unfinished durable work, are recovered at startup instead, with
the same repairs.

### Stranded jobs

When the store refuses the failed transition, the write is retried twice
(after 50 ms and 250 ms). If it still fails, what follows depends on whether
the worker had begun.

A job the store refused before the worker claimed it has done nothing, and its
record still says `Queued`. It stays scheduled and is tried again: the
tenant's queue waits 500 ms, twice as long after each further refusal of the
same job, and at most 30 seconds. The tenant's other jobs are tried in between,
and other tenants are not delayed. Each refusal is logged with the job and the
error. Nothing has to be done once the store accepts writes again.

A job that had begun is stranded, and so is one whose record does not parse.
The server logs an error naming the job and its stored status, and the record
keeps that status, usually `Running`, with its slot held, so capacity stays
conservatively occupied. `GET /api/admin/jobs/status`
counts these jobs as `stranded_jobs`. A failed requeue at a pause or shutdown
boundary is counted the same way.

Once the store accepts writes again, an Admin finishes them without a
restart:

```sh
cognigraph job recover --dry-run
cognigraph job recover
```

or `POST /api/admin/jobs/recover` with `{"dry_run": true}` to inspect and `{}`
to apply. Recovery considers only records of the current tenant incarnation
that are not finished while no worker holds or has scheduled them. A
remembered failure of a `Running` record is written as `Failed` (retryable as
usual), a pending cancellation is finished as `Canceled`, and any other
`Running` record is requeued and scheduled, as a restart would. A `Queued`
record is scheduled as it is, reported with `from` and `to` both `queued`;
while the tenant is suspended it is left alone, because activation schedules
it. Each job is listed with its `id`, `from` and `to`, and `count` is the
number listed.

Before a job is requeued or scheduled, its stored work is checked
[as resume and startup recovery check it](#catalog-reconciliation-and-archival).
A job that fails the check is listed with `from` and `to` equal
and a `refused` reason, stays stranded, and the other jobs are still
recovered. The command exits successfully in that case, so inspect the list.
If only the cursor or counters are wrong, cancel the job. Queued work
cancels immediately. For a pending cancellation run recovery again to
finish it. Retry with mode `restart` and a fresh retry key. Restart cannot
repair invalid frozen work or a mismatched total. Restore matching data
before retrying those jobs.

Preview reads the same job bodies as apply, including pending cancellations
and remembered failures. A missing or unreadable body ends either call
with 503 naming the affected record. Apply can already have changed earlier
jobs. A preview cannot predict a subsequent storage write failure.

If the store still refuses the write, the request
fails and the remaining jobs stay as they were. A dry run writes no
record, schedules nothing and lifts no fence; for a tenant fenced by a failed
recovery it answers 409 instead of a list. Recovery that the
[first request after a start](#the-first-request-after-a-start) triggers is
not part of the preview and does write. A restart requeues stranded
`Running` records as before; the remembered failure is held in memory only.

### Catalog reconciliation and archival

The authoritative live record and append-only transition history remain one
protected `_cognigraph_jobs` document, keeping each state/event transition
atomic. That document is the job's header: status, progress, events and
result. The submitted input and the frozen execution payload are stored once,
at admission, in protected `_cognigraph_job_bodies` under the job id, and are
shared by the hot and archived headers. A checkpoint rewrites only the header,
and the worker keeps the bodies of the few jobs it stepped last in memory, so
a long job reads its body once. Startup recovery, the idle check before a
snapshot import and reconciliation read headers in pages; only a job that is
still queued or running, or an evaluation, loads its body. Records written in
the earlier single-document form stay readable, and the next write of a live
one moves its body out. The protected `_cognigraph_job_catalog` is a lightweight, repairable
listing index. `POST /api/admin/jobs/reconcile` scans live records, archived
records, and catalog rows in bounded phases; use `dry_run: true` to inspect, and
follow `next_cursor` until null for a complete pass. Safe missing, stale, orphan,
and copy-first duplicate rows are repaired. Catalog schema, archive marker,
tenant scope, and canonical key are validated; malformed scoped aliases are
skipped by listing, degrade `/health/jobs`, and are removed by an applied full
reconciliation. Malformed authoritative records fail closed.
If a stored verified evaluation contradicts its promotion context, both
preview and applied reconciliation return 409 identifying the job. Repair
the record before completing an applied pass to clear the catalog error.

`POST /api/admin/jobs/archive` accepts only terminal records whose
`finished_at` is at or before `before_ms`. If the request omits `before_ms`
(or the CLI omits `--before-ms`), the server derives the cutoff from
`COGNIGRAPH_JOB_RETENTION_SECS` on the first page. Every response reports the
cutoff it used as `before_ms`, and its `next_cursor` carries that cutoff, so
later pages keep it without the client sending it again. A request that sends
both a cursor and a different `before_ms` is refused, as is a cursor from a dry
run used for a real run or the reverse. Omitted `limit` uses
`COGNIGRAPH_JOB_ARCHIVE_BATCH_SIZE`, and every request is capped at 1000. One
request scans at most 16 rows per requested job (at least 64), so a page can
report `eligible: 0` with a `next_cursor` when that window holds no eligible
record; follow `next_cursor` (HTTP `cursor`, CLI `--cursor`) until it is null.
Repeat `dry_run: true` on every preview page. Omitting it selects apply mode.
To apply, start a fresh first page without a cursor. Follow only the cursors
returned by that apply run.

Archival is copy-first: it writes the terminal header and an attributed
`archived` event to protected `_cognigraph_job_archive`, updates the catalog,
then removes the hot copy. The body stays where it is and serves both. Detail lookup, audit history, and idempotency replay
continue to work. Archived records are immutable, so cancel or retry returns
HTTP 409. Retention is an eligibility cutoff, not an automatic deletion timer,
and M17 performs **no purge**; any destructive archive-retention policy is a
separate operator decision.

`_cognigraph_jobs` is the reserved collection for durable jobs. Persistent
Native stores include the live records, bodies, catalog, and archive in
snapshots and cold backups. A snapshot import validates each job with its
body. The input and execution data must agree across all inline and detached
copies of a job, including records from earlier requests. Object field order
is immaterial. Numeric representations that affect replay, including the sign
of floating zero, must agree even in nested metadata. Supplying a header
does not permit replacing a frozen body. On a conflict, compare the export
with the intended backup and restore a consistent history to a clean target.

The exception is a stored body that is missing or does not parse, which makes
the job's details unreadable. When recovery needs that body, the recovery API
returns 503 and names the collection and key. Restore the matching backup before
retrying recovery. If unfinished work prevents hot import, restore the stopped
store from a matching backup. A refused store write instead returns 500.

Import checks the submitted input against the execution before storing a
complete job, whether inline or split, hot or archived. A body arriving alone
must also have the input shape accepted by its execution kind. An execution
that contradicts an explicit input returns 400 for an incoming body or 409
for a body already stored when its header arrives. Neither writes any part
of the snapshot. Explicit evaluation facts retain the exact strings used
for scoring. A compatible input shape alone does not establish a job's
kind. The header must still match when it arrives.

You can restore a body before its header. If the body carries a promotion
context, import requires an evaluation execution and checks its questions
against that context and the submitted input before writing any part of
the backup. An omitted or null `eval` uses the resolved execution from the
backup. Invalid incoming evaluations return 400. A header-only import
that encounters invalid questions in a stored verified evaluation returns
409 and identifies the job.

To repair a missing or unreadable body, import a matching backup with or
without the header. Import checks the proposed execution against the retained
header and any archive counterpart. A different input, or an execution of
another kind or schema generation than the header's, returns 409. Complete
restores and repairs both compare the values copied at admission.

Every submitted input must fit the 16 MiB admission limit after JSON serialization.

- Ingest checks the submitted chunks and the 100,000-chunk limit.
- Draft checks the space, any explicit sample cap and the frozen copies of
  the submitted chunks. It groups by trimmed title in first-seen order and
  preserves the order and multiplicity of chunks within each group. The
  2,000-document limit applies to groups.
- Side-view generation checks the source collection, text field, count and
  regenerate flag, applying the admission defaults to omitted options.
  The frozen list may contain up to 10,000 distinct source keys. Comparison
  preserves case, whitespace and Unicode spelling. A genuine empty list is
  valid. Even a body imported on its own must name a valid source. A slash
  in the collection name, a control or governed collection, `side_views`
  and `fact_semantics` are refused. Import does not enumerate the current
  source collection or require it to still exist.
- Evaluation checks the space, any inline questions and, for verified jobs,
  the promotion context.

When a proposed repair contradicts these values, import returns 400 and
writes nothing. The matching backup can still repair the job.

For ingest, drafting and side-view jobs, the progress total must match
the frozen chunk, document group or key count. The batch size frozen at
submission must be positive, even on a detached body. A checkpoint is at
zero, a whole batch boundary or the exact end of the list. The last batch
can be short. No work can have completed before the first attempt, and
zero completed work cannot carry grounded facts or side-view writes.
A final checkpoint can precede a failure. Only ingestion can have a nonzero
`facts_grounded` counter, and only side-view generation can have a nonzero
`side_views_written` counter. Older records can omit these counters.

Before continuing a draft from a positive checkpoint, the worker checks
that the draft belongs to this job and space, covers the same total and
has the expected status and document count. The sample count must cover
the completed document groups. A write can be one batch ahead if the
process stopped before recording progress. In that case the
worker records the completed batch without repeating its model calls.
Even at the final checkpoint the draft must be complete. A mismatched
draft fails the job before more work runs. Restore the matching draft or
retry with mode `restart` to begin from zero on an unaccepted space.

Successful jobs must have completed the list. If reported, ingest chunk
and accepted neuron counts must match the frozen lists, and the grounded
fact count must match progress. Draft and side-view document counts must
match the groups or keys examined. Side-view writes must agree with the
checkpoint, even when they differ from the document count. Older results
can omit these fields. A contradictory successful result also prevents
idempotent replay of that success.

An invalid incoming batch size returns 400. A checkpoint or counter
conflict returns 409. The checks apply to live and archived jobs, including
a header restored over a previously imported body and a body repaired
under a retained header. Refusal leaves earlier imports in place. If you
already restored the wrong body, use the matching backup on a clean target.

Recovery and resume validate stored work before scheduling it. If an
older import left an impossible cursor, an explicit restart discards the
cursor and counters and starts from zero. It still requires a valid body
and matching total. These checks do not establish that all previously
written data is still present. Restore the corresponding data as well.

Operator recovery (`POST /api/admin/jobs/recover`) lists a job whose
stored work it refuses with `from` and `to` equal and a `refused` reason,
in the preview and on apply alike, leaves that job as it is and goes on to
the other jobs. A restart can clear a bad cursor or counters after
cancellation. Invalid frozen work or a mismatched total needs matching
data. A pending cancellation finishes at startup and in operator recovery
whatever its checkpoint says, because it schedules no work. A queued
or running job with refused work still stops its tenant's recovery at
startup, like any other record recovery cannot use.

For both live and archived jobs, the header ID must be the submission ID
for that tenant, its incarnation and the stored idempotency key hash.
Import rejects a mismatch with 409. The key hash is 64 lowercase hexadecimal
digits. Import does not reassign an ID or repair earlier misidentified jobs.
A job that an earlier import stored under another key's ID is not replayed:
a submission whose key leads to it answers 409 and creates nothing. Use
another idempotency key, or restore the matching backup on a clean target.

Import refuses a job whose header's input digest is not the digest of its
kind and input, whatever its kind and status, and writes nothing (409). A
replay of the original request compares that digest, so such a job would
answer the replay with 409 after the restore. Reconciliation makes the same
check for every job it reads whole: unfinished jobs and evaluations. The
digest can be bare hexadecimal or prefixed with `sha256:`. Restore the
matching header and body, then run reconciliation to clear the job health
error if reconciliation found the mismatch.

On upgrade, a store that already holds such a job, or a body of another
kind than its header, reports it where an earlier version did not: an
unfinished one stops recovery of its tenant with a 409 that names the job,
and a finished evaluation is reported by reconciliation as a job health
error. Restore that job's matching header and body from a backup.

The job header has no separate digest for the execution data. Use a trusted
backup. If promotion evidence refers to a job with a damaged body, import
refuses the repair. Restore that store from a backup.

In-memory mode executes the API but cannot provide restart recovery.

`GET /health/jobs` answers 503 while a collection, data, catalog or
tenant-recovery error is latched by startup recovery or
queue/list/archive/reconciliation operations. A tenant store that could not be
opened because all were in use is not such an error. The errors go to the
server log, not into the answer. It is not a full catalog scan on every health
request. `GET /metrics`
exposes fixed-label lifecycle, backpressure, scheduler, archive, and
reconciliation counters and gauges. Tenant, user, job, idempotency-key, space,
cursor, and error values stay out of labels; use `job queue-status` and the
tenant-scoped event history for detailed diagnosis.

Hot snapshot import atomically fences an idle target tenant. It refuses the
import before writing if a job is still active or a worker is finishing cleanup,
even if that job already shows a terminal status. Retry after cleanup finishes.
It also rejects nonterminal live or archive records (409). A job record or body that
does not parse is refused with 400, which names its collection and key and does
not quote its values. Complete or cancel active work first. When an import is refused or fails, the fence is lifted
again unless the importing tenant's own promotion authority is degraded (the
health of other tenants plays no part). Then the tenant keeps a job fence of
its own: `GET /api/admin/jobs/status` reports `paused: true` with a
`pause_reason` naming the import error and the degraded authority, and a
successful `POST /api/admin/promotions/recover` lifts it. A later successful
import or a suspend and activate cycle lifts it too. A successful import also
ends a failed job recovery, because it rebuilds the job queue; a degraded
promotion authority stays reported until it is recovered. Tenant suspension checkpoints active work and parks queued
work; activation reconciles and reschedules it. Tenant deletion suspends and
drains the worker before quarantining the entire tenant store.

A stopped singleton makes no progress until it restarts. Multiple processes
over one redb file, shared-volume replicas, distributed leases, and HA remain
unsupported.
