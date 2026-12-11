# Artifact Custody

**Edition:** Enterprise

### M24 artifact custody and verified restoration

M24 preserves every M18-M23 authority generation. It derives a deterministic
recovery plan from one immutable M21-M23 evidence record and provides offline
bundle/restore tooling; it does not make backup state part of promotion.

Fetch or save the plan as a live tenant Admin:

```sh
cognigraph artifact custody plan EVIDENCE_ID --out custody-plan.json
```

The underlying route is
`GET /api/admin/artifact-custody/evidence/{evidence_id}`. It validates the
evidence, its exact candidate and baseline artifact sets, and the historically
valid M20 attestations. The timestamp-free plan contains only fixed authority
projections and a sorted deduplicated digest/length inventory. It never
dereferences an attested location or uses an artifact logical path as a host
path. A non-Admin, stale Admin identity, foreign tenant, pre-M21 evidence, or
altered authority fails closed.

On the storage host, create and independently verify a closed bundle:

```sh
cognigraph artifact custody create EVIDENCE_ID \
  --cas-root /var/lib/cognigraph/artifacts \
  --out /mnt/backup/cognigraph-evidence-EVIDENCE_ID

cognigraph artifact custody verify /mnt/backup/cognigraph-evidence-EVIDENCE_ID \
  --expected-plan-digest sha256:... \
  --tenant acme --incarnation INCARNATION
```

Pin the plan digest and scope outside the bundle, for example in the database
backup manifest. `create` streams exact source addresses into an absent
sibling staging directory, hashing each blob as it is copied, writes the
canonical plan and backup receipt, synchronizes the tree, checks the staged
tree's entries, plan and receipt, and publishes without replacing an existing
path. It then rereads and hashes every blob of the published bundle, so each
blob is hashed twice in all. `verify` rejects unknown entries,
symlinks, non-regular files, non-canonical metadata, wrong counts, lengths,
hashes, scope, or plan digest.

Stop the server before restoring the CAS. The target root and its normal
`tenants` directory must exist. The derived tenant-incarnation scope may be
absent or may already hold blobs restored from other bundles of the same
tenant incarnation:

```sh
cognigraph artifact custody restore /mnt/backup/cognigraph-evidence-EVIDENCE_ID \
  --cas-root /var/lib/cognigraph/artifacts-restored \
  --expected-plan-digest sha256:... \
  --tenant acme --incarnation INCARNATION \
  --receipt /var/lib/cognigraph/restore-EVIDENCE_ID.json
```

Restore checks the bundle's entries, plan, receipt and pinned identity before
copying. When the scope is absent, it hashes each blob as it builds a complete
sibling scope (a tampered blob stops the restore before anything is
published), checks the staged tree's entries and publishes it with
no-replace semantics. Either way it then rereads and hashes every blob of the
plan through the normal CAS path before emitting the receipt. Keep the receipt
outside the CAS and run a fresh M21-M23 evaluation after restart; also keep it
outside the source bundle so the closed bundle remains verifiable. That
evaluation remains the authoritative active-signature and end-to-end
consumption check.

Recovery plans and bundles are per evidence record, so one scope can serve
several evidence records: restore each record's bundle into the same CAS root
in turn. When the scope already exists, restore is additive and verified:

- The scope and its `sha256` directory must be normal non-symlink
  directories. Blobs of other evidence records in the scope are left alone;
  the scope does not have to match this plan.
- A plan blob whose path is occupied by anything other than a regular
  non-symlink file (a directory, a symlink) stops the restore.
- Before anything is written, every plan blob the scope already holds is
  reread and hashed. A blob whose length or bytes do not match stops the
  restore with nothing changed; the error names its digest and says the
  existing file was not changed. Inspect or remove that file yourself; restore
  never replaces it.
- Each missing blob is hashed as it is copied into a stage under `tenants/`,
  then moved into its shard with a per-file no-replace rename. A file that
  appears at that path meanwhile is kept and verified like any present blob.
- No existing file is replaced or deleted. Restoring the same bundle again
  adds nothing and rereads every blob.

The restore receipt (`cognigraph.artifact-restore-receipt.v2`) lists the plan's
blobs in two sorted fields: `added_blob_digests`, the blobs this restore
published, and `present_blob_digests`, the blobs the scope already held and
that were verified in place. Together they are exactly the plan's blobs, and
the receipt digest covers both. A restore into an absent scope lists every
blob as added.

Before publication, a failure removes the owned stage and leaves the requested
bundle or scope absent. An additive restore that is interrupted or fails after
it began publishing leaves only blobs that were hashed while staged, plus its
stage; the next restore of the same scope removes that stage, rereads the
blobs already added and adds the rest. If the stage itself cannot be removed, the error says
so and names it. A run that is killed or loses power leaves its stage behind:
`.cognigraph-backup-<hash>-<id>.partial` beside the bundle path, or
`tenants/.cognigraph-restore-<scope>-<id>.partial` inside the CAS. The next
`create` of the same bundle path, or the next `restore` of the same scope,
removes those stages before it starts. A stage that a running operation still
holds (Unix advisory lock) is left alone, and stages of other paths and scopes
are never touched. A stage that cannot be removed stops the run with an error
naming it. After publication, a parent-directory sync or final
reread failure reports that the exact final path exists but is not verified
durable. CogniGraph does not remove or replace that path: fix the storage
fault, inspect/verify the exact path, and do not retry by overwriting it.

Bundle and scope publication, and the per-file publication of an additive
restore, currently require the atomic no-replace rename implemented for
Linux/Android and Apple platforms. Windows and other unsupported targets fail
closed before publication.

The deterministic backup/restore receipts are unkeyed operation observations
and contain no trusted or server-observed timestamp. They do
not prove that the bundle is the newest, independently stored, continuously
available, replicated, encrypted, or still intact. CogniGraph does not
schedule or prune backups, transport them, manage keys, synchronize CAS roots,
promise RPO/RTO, or add quorum/HA.
