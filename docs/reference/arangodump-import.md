# ArangoDB dump import contract

- Status: contract frozen 2026-09-23; implemented in
  v2.7.31 by `cognigraph import --from-arangodump`. Collection names were
  widened on 2026-12-23 to every name CGQL can quote.
- Executable form: [`scripts/arangodump_reader.ts`](../../scripts/arangodump_reader.ts),
  qualified against the [fixtures](../../fixtures/arangodump/README.md) by
  `bun scripts/check-arangodump-fixtures.ts`

This page states what an offline import from an `arangodump` directory into a
new Native store must do. Where this page and the reference reader disagree,
the reader and its fixtures win and this page is corrected.

## Supported input

| Input | Disposition |
|---|---|
| ArangoDB 3.11 and 3.12 single-database dumps, JSON lines | Supported |
| Plain `.data.json` and gzip `.data.json.gz` data files | Supported |
| 3.12 `--split-files` (`<name>_<md5>.<n>.data.json[.gz]`) | Supported; parts of one collection are read in part order as one collection |
| 3.11 `--envelope true` (`{"type":2300,"data":{…}}` per line) | Supported; any other marker type is `unsupported_marker` |
| `--include-system-collections true` | Supported; every `_`-prefixed collection is excluded and listed |
| `--dump-data false` | Imported as empty collections with the `no_documents` warning (3.11 writes empty data files, indistinguishable from empty collections; 3.12.11 ignores the option) |
| `--dump-vpack true` (`.data.vpack[.gz]` or `useVPack: true`) | `vpack_unsupported` |
| `--encryption.keyfile` (`ENCRYPTION` not `none`) | `encrypted_unsupported`; decrypt with ArangoDB first |
| `--all-databases true` (one subdirectory per database) | `multiple_databases`; point the importer at one database directory |

The qualified exporters are `arangodump` 3.11.14 (community image) and
3.12.11 (Enterprise image; no 3.12 community image is published). Other point
releases are expected to match but are not claimed until fixtures cover them.

## Command

```
cognigraph import --from-arangodump DUMP_DIR --output STORE [--dry-run] [--report REPORT.json]
                  [--max-record-bytes N] [--max-expanded-bytes N] [--max-files N]
```

- Offline: no server, `--url` or `--token`. Available in both editions.
- `STORE` is the Native redb path a server later opens as `COGNIGRAPH_NATIVE_PATH`.
  It must not exist. The importer never merges into or overwrites a store.
- `--dry-run` reads and validates everything and writes only the report. It
  stages beside `STORE` exactly as the import would, so it needs the same
  space and write access there, removes the staging when it ends and opens no
  network connection. `STORE` must still be an absent path in an existing
  directory. Both modes recheck the file fingerprints and directory layout
  after staging. Keep the dump unchanged until the command exits.
- Neither `STORE` nor `--report` may lie inside `DUMP_DIR`, and `--report`
  must name another file than `STORE`. Directories are compared by identity
  (device and inode), so a symbolic link or another spelling of the same
  directory counts as that directory, and two names in one directory are
  compared the way that directory's filesystem compares them, so `Store.redb`
  and `store.redb` are one file where the filesystem folds case. A collision
  is a usage error (exit 2) before anything is read or written. Any other
  name the directory can hold is accepted for the report, however long: the
  comparison and the report's temporary file use names of their own length.
- The existing `cognigraph import SNAPSHOT.json` (HTTP snapshot restore) is
  unchanged; the two forms cannot be combined.

| Exit | Meaning |
|---|---|
| 0 | Accepted (dry run) or published |
| 2 | Usage error, including an existing `STORE` |
| 3 | Rejected by this contract; nothing published |
| 4 | Failed before publication, including a changed dump (`source_changed`) or an I/O failure such as a closed report pipe during `--dry-run`. This run published no store. |
| 5 | The store is complete and published. Writing the requested report failed. |
| 6 | Published with durability unconfirmed. The destination directory could not be synced. |

## Limits

| Limit | Default | Error |
|---|---|---|
| One decompressed line | 16 MiB | `record_too_large` |
| All decompressed data | 64 GiB | `dump_too_large` |
| Files in the directory | 100 000 | `dump_too_large` |

Data files are streamed line by line. The importer never holds a whole
collection or dump as one JSON value.

Each gzip file must contain one or more complete, adjacent gzip members.
A line can span members. Padding, intervening bytes and invalid headers,
checksums or lengths give `corrupt_data_file`. The reader processes complete
lines before checking the member trailer. An earlier row error takes
precedence, and a final line without a newline requires a clean end of file.
When the compressed data itself is damaged, the importer first processes the
complete lines that the bytes before the damaged byte decode to, at any
compression level, and then gives `corrupt_data_file`. A row error among
those lines, such as `invalid_document` or `unique_violation`, takes
precedence. The preview and the import read the file the same way.

For dump metadata, structures and individual data lines, use UTF-8 JSON
without a byte-order mark. The parser accepts up to 127 nested objects and
arrays, including any envelope. It rejects unpaired surrogate escapes and
non-finite numbers. Integer literals in the range `-9223372036854775808`
through `18446744073709551615` are stored exactly. Outside that range an
integer literal is stored as the nearest double, and only when its digits name
that double without changing it: the double's exact value
(`18446744073709551616`), its shortest round-trip spelling
(`18446744073709552000`), or the digits ArangoDB's own dump writes for it
(`99999999999999990000000` for 1e23). Any other literal gives the error
below, for example `18446744073709551617` and `18446744073709551618`, which
would both silently become 2^64, and `-9223372036854775809`. Two spellings of
one double are the same value, so a unique index refuses the second. Write
arbitrary-precision identifiers as strings.
Numbers with a fraction or exponent use double precision. These checks also
apply to overwritten fields. The error is `corrupt_dump_metadata`,
`corrupt_structure_file` or `corrupt_data_file` according to the source.

Native accepts at most 100 levels in the stored document, counting its
root object as level one. Empty arrays
and objects count, and scalar values add no level. The envelope and the
discarded top-level `_rev` do not count toward this second limit.
A deeper document gives `document_too_deep` with the data file and line.

## Layout rules

The directory must contain `dump.json` (`missing_dump_metadata`, or
`corrupt_dump_metadata` if unparseable) and may contain `ENCRYPTION`, structure
files, data files and `<name>.view.json` files. Anything else is refused:

- a symbolic link: `unsafe_path`;
- a subdirectory: `multiple_databases` if it holds `dump.json`, else `unknown_layout`;
- any other file, or a data file without a structure file: `unknown_layout`;
- regular files starting with `.` (for example `.DS_Store` or `.catalog.view.json`) are
  listed as ignored before checking suffixes, even if the name resembles a data
  file. They still count toward the file limit. Path checks apply to every entry.

Every non-system collection needs a data file, except in a split dump, where
ArangoDB writes none for an empty collection (`missing_data_file`).

## Mapping

- **Collections.** Structure type must be a JSON number. A string such as "2"
  gives `corrupt_structure_file`. Type 2 is a document collection, 3 an edge
  collection; both are created, including empty ones. System collections
  (`_` prefix or `isSystem`) are excluded and listed. Only one non-system
  structure may declare a given `parameters.name`. A second declaration
  gives `duplicate_collection` with the collection name and the second
  structure file. Several numbered data parts under one structure are valid.
- **Names.** A collection keeps its name, whatever it is spelled with:
  `order-lines`, `filter` and extended Unicode names are imported, and CGQL
  reads them [between backticks](cgql.md#names). Two kinds of name are refused.
  A name nothing could address gives `incompatible_collection_name`: an empty
  one, one with a slash or NUL, or one that begins with `$sq`, `$edge_` or
  `$path_`, which CGQL keeps for its own variables. The name of a collection
  the server owns (`facts`, `entities`, `side_views`…, in that exact case)
  gives `reserved_collection_name`. The reader takes both lists from the server
  sources. The import does not rename. Give such a collection another name in
  ArangoDB before exporting it, also in the edges that point into it.
- **Documents.** `_key` must be a non-empty string without NUL. An invalid
  key gives `invalid_document` with the data file and line. Keys must be
  unique per collection (`duplicate_key`). `_id`, when present, must equal
  `<collection>/<_key>` (`identity_mismatch`); the stored `_id` is that same
  value. `_rev` is dropped and counted. Native reserves the top-level `_vector`
  field for a marker it derives on reads. A document or edge that supplies it,
  even as null, is refused with `reserved_document_field` before publication.
  Rename the source field before exporting. Nested fields named `_vector`
  are ordinary data. Every other field keeps its exact JSON
  value, including integers above 2^53, `1e+300`, empty objects, arrays and
  strings, and non-ASCII text. Imported documents are stored verbatim: no
  `created_at`/`updated_at` stamps and no edge `relation_type`/`confidence`
  defaults. Later writes through the API follow the ordinary stamping and
  edge-upsert rules.
- **Order.** Within a collection the first problem in file order is reported
  and the collection stops there. Its failing line counts toward the byte
  limit. For an oversized line the reader stops after the first byte over
  the line limit. Only earlier rows count toward dropped revisions. Other
  collections are still checked. Edge resolution, which runs once every
  collection has loaded, is the exception below.
- **Edges.** `_from` and `_to` must both be `<collection>/<key>` strings
  (`invalid_edge`) and resolve to an imported document (`unresolved_edge`).
  An edge collection is checked in key order (code-point order of `_key`, the
  order a store enumerates it), and its first 100 unresolved edges are
  listed; past that one `unresolved_edges_truncated` error carries the
  collection and the total `count`. Edges into a collection that itself
  failed, or whose name was refused, are not reported again.
- **Unique indexes.** A unique `persistent`, `hash` or `skiplist` index on
  plain field paths of a document collection becomes an enforced CogniGraph
  unique constraint with the same fields and `sparse` flag; the data is
  checked against it first (`unique_violation`). A dotted path descends
  through JSON objects only. A path through a scalar or array counts as
  missing, so a sparse constraint skips the row and a non-sparse constraint
  uses null for that field. Keys preserve numeric type and the sign of
  floating-point zero. Native reads `-0` as `-0.0`, distinct from both the
  integer `0` and the floating-point `0.0`. A constraint keeps the
  ArangoDB index name. An omitted name defaults to the fields joined with
  underscores followed by `_unique`. The resulting name must be a nonempty
  string other than `.` or `..` and contain neither slash nor NUL. Carried names
  must be distinct within each collection, including generated names. The
  reader checks uniqueness against the canonical `_id` even if it was omitted.
  Paths rooted at `_rev` or `_vector` cannot be enforced. An invalid name or
  unenforceable reserved path gives `corrupt_structure_file`.
  A unique index of these types with a missing, empty
  or non-array field list or a blank field name gives `corrupt_structure_file` even on an empty
  collection. Unique indexes on edge collections are reported
  `edge_unique_unsupported`.
- **Everything else is reported, never enforced:** non-unique indexes
  (`non_unique_index`), TTL, geo, fulltext, inverted, multi-dimensional and
  array-expansion (`[*]`) indexes (`unsupported_index_type`), collection
  schemas, computed values and non-traditional key generators, views and
  analyzers (`unsupported_metadata`). Named graph definitions live in the
  excluded `_graphs` collection; their edges import normally.
- **Out of scope.** Users, permissions, Foxx services, queues, jobs and AQL
  user functions are not migrated. Create CogniGraph credentials separately.

## Report

`--report` writes `cognigraph-arangodump-report-v1` JSON, also on rejection
and failure; the same document is printed to stdout. It holds `importer`
version, `mode` (`dry_run` or `import`), `status` (`accepted`, `rejected`,
`failed`, `published`), `destination` once published, source `database`, every read
file with bytes and SHA-256, per-collection type and counts, carried
`constraints`, `not_carried` items with collection, kind, detail and reason,
`excluded` system collections, `ignored` files, `warnings`, `dropped._rev`, and
`errors` with code and, where known, collection, key, file, line and count.
Collections report their type and document count. The report never contains
document bodies or credentials. The reference reader returns documents in
place of counts. It validates index names and reports the constraint fields
and flags. The CLI report also includes each carried index name.

Optional report labels use strings only. An absent or non-string source
database or name of a non-carried index gives `null` in the report. An absent or
non-string `keyOptions.type` is treated as the default generator and adds
no omission entry. Carried index names still follow the validation rules above.

## Publication

The importer checks the bytes used to interpret `dump.json` and any `ENCRYPTION`
marker against the first file hashes. A mismatch fails preview and publication
with `source_changed`. Keep the source stable throughout the run. The checks
compare reads at specific times and do not lock the dump directory.

The importer builds a paged staging store in `.cg-import-<uuid>/`
beside `STORE`, a directory only its owner can open (0700, with the store
file 0600 from the moment it is created), declares each collection's carried
constraints, streams its documents in bounded transactions, resolves every
edge against the staged store, re-hashes every source file and re-lists the
directory against the first read, closes the store, gives it the mode any new
file gets under the process umask, syncs it and hard-links it to `STORE`,
without replacing an existing file. Before that link succeeds, rejection,
source changes and I/O errors leave the destination untouched. The importer
cleans up its own staging directory on return.

After the link succeeds, the store is visible. If syncing the parent
directory fails, the importer preserves the store and exits 6. The report
has `status: "published"`, the destination and a `durability_unconfirmed`
warning. Every published report includes the destination, including
stdout-only reports. If a report file or stdout fails after publication,
stderr reports the failure and the exit code is 5. An unconfirmed directory
sync takes precedence with exit 6 even if the stdout reader has closed.
Check the published store before retrying. The directory
entry may be lost after a crash. Keep the dump, inspect the destination with
`cognigraph store check STORE` and resolve the filesystem error. A clean
check confirms readability but cannot confirm crash durability. To repeat
the import use a fresh path. An existing output is always refused.

A process killed mid-run can leave staging behind. Check whether the final
store was already linked before cleaning up that run's staging directory.

## Qualification

`bun scripts/check-arangodump-fixtures.ts` runs in the shared CI suite. It
checks every fixture byte against the manifest, the committed expected results
against the [dataset definitions](../../scripts/arangodump_dataset.ts), and
the reference reader against each fixture's recorded outcome. The Rust
importer is held to the same outcomes and additionally to the exact stored
documents and declared constraints by its fixture tests, and
[`arangodump-import-http.ts`](../verification/harnesses/arangodump-import-http.ts)
reads imported stores back through a real server in every persistent storage
mode, before and after a restart.
