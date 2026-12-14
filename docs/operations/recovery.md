# Recovery

Native supports hot application snapshots and cold database copies. For first
deployment, follow the [setup and readiness guide](first-deployment.md).

## Backend backup and restore

Two complementary mechanisms:

1. **Hot JSON snapshot (authenticated Admin; auth must be enabled), works on a
   live server:**

   ```sh
   curl -H "Authorization: Bearer $TOKEN" :3000/api/admin/export > snapshot.json
   curl -H "Authorization: Bearer $TOKEN" -X POST :3000/api/admin/import \
        -H 'content-type: application/json' --data-binary @snapshot.json
   ```

   The export is streamed from one store read transaction: it is the store
   as of the moment the export starts, writers do not wait for it, and the
   server holds about one 64 KiB chunk of it at a time. A failure part-way
   ends the response early, so check the snapshot is complete before keeping
   it; `cognigraph export --out FILE` does this and never publishes an
   incomplete file.

   This is the Native application snapshot surface. Import is additive: it creates collections and overwrites matching keys,
   and clears the query cache. It does not delete documents absent from the
   snapshot. A document's identity is its place in the snapshot: its
   collection and its key in that collection's `documents` map. A document
   that leaves out `_key` or `_id` is imported with them; one that states
   either differently, or is not a JSON object, refuses the whole request
   with 400 naming the document, and nothing is written.
   An exact copy requires a fresh Native instance and removal of its
   newly generated bootstrap account as described below. The snapshot is a
   trusted-root operator input and has no built-in signature verification;
   authenticate/sign the backup in the surrounding storage workflow.

   One import request carries at most 1 GiB (1,073,741,824 bytes); a larger
   body is refused with 413 and nothing is written. `cognigraph import FILE`
   restores a snapshot of any size by sending it in parts:

   ```sh
   cognigraph export --out snapshot.json
   cognigraph import snapshot.json                       # parts of 64 MiB
   cognigraph import snapshot.json --part-bytes 8388608  # parts of 8 MiB
   ```

   The CLI reads the file twice and never holds it whole (standard input is
   first copied to a private temporary file). The first pass checks that the
   file is a complete snapshot and that every part can be sent; a malformed
   file, a document that cannot fit one request, or control collections that
   together exceed the limit are refused before the first request. The
   second pass sends every collection except the control (`_`) ones in
   requests of at most `--part-bytes` (a single larger document goes alone),
   repeating each collection's type and index definitions; this includes
   managed and generated records such as `chunks`, `mentions` and `facts`,
   which may be any size. The control collections follow in one last
   request, because Enterprise validates the governance records they hold
   from that request, against each other and against everything the earlier
   requests imported. Restore into an empty tenant or into the store the
   snapshot came from: each earlier request is also validated against the
   governance records already in the target. The output reports
   `collections` and `requests`. If a request fails, the CLI stops and says
   how many were applied; since import is additive, running the same command
   again is safe.

   Enterprise: signed promotion and governance records in a snapshot are
   verified before anything is written. Unsigned M18 promotion evidence and
   decisions carry nothing to verify, so import refuses them with 403 unless
   the target store already holds the identical records. To restore a store
   with M18 promotion history into a fresh instance, start the server with
   `COGNIGRAPH_ALLOW_LEGACY_PROMOTION_IMPORT=true`, import, and restart
   without it. A head selected by an unsigned decision is reported with
   `unsigned_legacy: true`.

2. **Cold file copy:** stop the server, copy `cognigraph.redb`, start. The
   redb file is the single source of truth. Do NOT copy it while the server
   runs (writes are transactional but the file may be mid-commit).

Derivative files next to the redb file are rebuildable caches: `.vectors`
sidecars (int8 vectors), unfinished `.vectors.tmp` builds, `.tantivy`
directories (saved copies of the text indexes, for warm starts) and unfinished
`.tantivy.tmp` copies, each named `<database file>.<hash>.<kind>`, for
example `cognigraph.redb.3f…a9.vectors`. They are safe to exclude from backups
and safe to delete; they regenerate on demand (first query pays the rebuild).
A clean shutdown waits for text index copies still being saved; a `.tantivy.tmp`
left by a crash is removed when the store next opens.

Neither Native mechanism includes the M21-M24 external artifact CAS; pair it
with the matching M24 bundle and separately retained configuration, trust
anchor, and secrets. The CAS bundle and Native database backup must belong to
the same recovery plan. Bundles are per evidence record; to re-evaluate
several evidence records of one tenant incarnation, restore each of their
bundles into the same CAS root. A restore into an existing scope adds only
the blobs it lacks, after rereading and hashing the ones it already holds,
and never replaces or deletes a file: a present blob that does not match its
digest stops the restore with nothing changed. The restore receipt lists the
added and the already present blobs separately. See
[artifact custody](governance/artifact-custody.md#m24-artifact-custody-and-verified-restoration).

## Exact authenticated restore

A fresh authenticated target creates its own Admin with a newly generated key.
Importing a snapshot containing the source Admin does not remove that target
account. A plain import therefore does not produce an exact copy even when the
target has no user collections. The CLI import delegates to authenticated HTTP;
there is no separate offline CLI restore path.

The following procedure was executed for Community v2.7.7
on a disposable target isolated from users and other writers:

1. Start a fresh authenticated Native instance with independently retained
   target bootstrap/JWT secrets. Verify it contains only the expected bootstrap
   Admin and no user data. Retain the source Admin credential separately from
   the snapshot; password hashes in a backup cannot recover that credential.
2. Create a temporary Admin with a unique username and generated password.
   Record the exact keys of this account and the target bootstrap Admin.
3. Log in as the temporary Admin, then delete only the target bootstrap Admin
   by its captured key. Do not delete source accounts or work against an existing
   workload. The temporary account preserves authenticated import access.
4. Import the complete source snapshot using the temporary Admin. Log in as the
   restored source Admin, then delete only the temporary account by its key.
5. Export again and compare the entire parsed snapshot with the source, including
   internal collections. Restart the target, authenticate again and repeat the
   comparison before accepting recovery or directing traffic to it. The
   comparison excludes host-level rows, which a snapshot never carries.

A snapshot leaves out host-level rows: host-admin users, their tokens, tenant
records and tenant work markers. The restored server's host-admin comes from
`COGNIGRAPH_HOST_ADMIN_PASSWORD`, as on any first start. Import refuses a
snapshot that holds a host-level row, so a snapshot exported by an earlier
version that still has one needs that row removed before it is imported. To
copy the host level as well, stop the server and copy the store file.

Keep all snapshots private: they contain user password hashes and may contain
other sensitive records. Retain secrets/configuration separately and remove
temporary restore credentials and disposable targets after the drill. This
Community result does not qualify Enterprise tenant or external-CAS recovery.

## Unreadable document row

A store written before the document depth limit existed can hold a row that
the JSON parser cannot read. Such a store fails closed: a resident store does
not open, a paged store fails every scan of that collection, and the error
names the row, for example "stored document `deep/d` cannot be read:
recursion limit exceeded". Stop the server, then repair the store offline
with the CLI. No server, URL or token is needed:

```sh
cognigraph store check ./data.redb
cognigraph store export-row ./data.redb deep d --out ./deep-d.json
cognigraph store remove-row ./data.redb deep d --output ./data-repaired.redb
```

- `store check` prints one line per unreadable row (`collection/key`, its
  size and the parser's error, separated by tabs). It also lists rows that
  share a value under a unique index; see
  [below](#rows-that-share-a-unique-value). Names in these lines are
  [escaped](#names-in-store-check-output). It exits 3 when any row cannot be
  read (whether or not others share a value), 4 when every row can be read
  but some share a value, and 0 when it finds neither.
- `store export-row` writes the row's stored text, as it is, to a new
  owner-only file, so it can be kept or rewritten by hand.
- `store remove-row` writes a new store without that row and without the
  unique-index entries that name it. Every other row, index and collection is
  copied unchanged. It refuses a row that can be read (remove that one through
  the API) and a row that does not exist. The new store gets the source
  store's file mode; its text indexes and vector sidecars rebuild when the
  server first opens it.

No row of the source store is written. A store that was closed cleanly is
opened read-only and its file is not written at all. A store whose server was
killed while it held the file needs recovery first: the command recovers it
in place, as the server itself would on its next start, says so, and then
only reads it. A store that a running server holds open is refused, and while
a command runs no server can open the store. Neither command replaces an existing file. Point
`COGNIGRAPH_NATIVE_PATH` at the new store once `store check` reports it
clean, and keep the old one until the server has started on the new one.

## Rows that share a unique value

A store written by a version that built a unique index over `embedding`
without the vectors already stored could take rows that hold the same value
under that index. A server opens such a store, logs a warning that names
the collection, the index and the keys, and keeps the value reserved for
those rows until the last of them leaves: any of them can be changed,
rewritten with the same value or removed, by a single write or inside a
batch, and every write that would give the value to another row is refused.
It cannot choose which row should keep the value, so the rows stay until
they are resolved. `store check` lists them offline, for every unique index of
the store:

```sh
cognigraph store check ./data.redb
```

- Each set of rows that hold one value is a line
  `shared<TAB>collection<TAB>index<TAB>key<TAB>key…`, keys in order, each
  name [escaped](#names-in-store-check-output). The value itself is not
  printed (it can be a whole embedding).
- A row the parser cannot read is listed as an unreadable row and left out
  of these sets; a sparse index leaves out the rows it exempts.
- The exit status is 4 when every row can be read but some share a value,
  3 when any row cannot be read (whether or not others share a value), and
  0 when neither is found.

To resolve a set, start the server, decide which row keeps the value, and
change that value in the others or remove them through the API, in any
order. The server keeps refusing a new duplicate throughout, and takes one
again once no row holds the value. Run `store check` again, with the
server stopped, until it exits 0.

### Names in store check output

A collection, index or key may hold a tab, a line break or a backslash, so
`store check` escapes every name it prints (and the parser's error), and
each record stays one line with its fields separated by single tabs:

| Stored character | Printed as |
|---|---|
| backslash | `\\` |
| tab, line feed, carriage return | `\t`, `\n`, `\r` |
| any other control character, U+2028, U+2029 | `\u{hex}`, for example `\u{1}` |
| `/` in the collection of an unreadable row | `\/`, so the first bare `/` ends the collection |
| anything else | itself |

An ordinary name is printed as it is. To use a printed name, for example as
the key of `store export-row` or `store remove-row`, decode it first: split
the line at tabs, then replace each escape with its character.
