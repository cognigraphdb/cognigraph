# Command-line client

`cognigraph import` accepts CogniGraph JSON snapshots. See the
[recovery guide](recovery.md) for restore behavior and the
[external migration guide](../reference/aql-to-cgql.md) for format differences.
`cognigraph import --from-arangodump` turns an ArangoDB dump into a new store
offline; see [ArangoDB dump import](#arangodb-dump-import).

The default CLI is Community. Ordinary database, auth and snapshot commands work
in both builds; neuron, construction, jobs, tenant and governance commands need
`cargo build --release -p cognigraph-cli --features enterprise` and an Enterprise
server. `--help` follows the compiled edition. Community recognizes Enterprise
command syntax but rejects execution locally with `enterprise_feature_required`.
The examples below include both editions. See [build editions](running.md#build-editions).


## Administration CLI

`cognigraph` (built from `crates/cognigraph-cli`, also inside the Docker
image) wraps the HTTP API for scripting and operators:

```sh
export COGNIGRAPH_URL=http://127.0.0.1:3000
export COGNIGRAPH_TOKEN=$(COGNIGRAPH_PASSWORD=... cognigraph login admin | jq -r .token)
# where one name and password open accounts in several tenants: login ann --tenant acme

cognigraph health
cognigraph export --out snapshot.json        # hot backup
cognigraph import snapshot.json              # restore, target 64 MiB per request (--part-bytes N)
cognigraph query --bind min=3 'FOR d IN notes FILTER d.score >= @min RETURN d.title'
cognigraph query 'EXPLAIN FOR d IN notes RETURN d'    # plan + pushdown
cognigraph lua --param key=n1 report.lua     # run a script file; `-` reads standard input
cognigraph doc put notes '{"_key":"n1","title":"hello"}'
cognigraph index ensure notes slug           # unique constraint; index list/drop
cognigraph embed notes chunks.jsonl          # server-side embed and store, in bounded requests
cognigraph user create alice viewer          # password: COGNIGRAPH_PASSWORD or stdin
cognigraph user password alice              # reset; ends her sessions, keeps tokens
cognigraph user revoke-sessions alice       # sign her out everywhere
cognigraph token issue alice --ttl-secs 7776000   # secret printed once
cognigraph token rotate alice TOKENKEY       # same key, fresh secret
cognigraph neuron pending acme_supply --limit 10  # oldest ten proposals
```

`neuron pending` reads every matching page and orders proposals by
`proposed_at`, earliest first, breaking ties by ascending neuron key.
`--limit N` returns the first N entries in that order. A missing or
malformed neuron list on any page fails the command. Use `neuron show KEY`
to inspect a proposal's evidence.

Before sending the first import request, the CLI checks for repeated
document keys within each collection, including equivalent JSON escapes.
The same key in different collections is valid. A batch spills to disk as soon
as it reaches 65,536 keys or 4 MiB of decoded key bytes. With more than 128
sorted runs, a merge can hold two copies at once. For the largest collection,
allow **2 × (decoded key bytes + 4 bytes per key)** in addition to the staged
input. Each copy includes the length of each key. The temporary files go to the directory in `TMPDIR`. An error names that
directory when it cannot be written, and the input file when that cannot be
read or changes during the copy.

When a request fails, the CLI says what is known about it and how many
requests the server acknowledged before. Import does not follow redirects.
Use the final server URL. Before retrying a redirected request, verify the
target because the write may already have committed. The refusal messages
assume a direct reply from CogniGraph 2.10.0 or later. See
[Recovery](recovery.md#backend-backup-and-restore).

`export --out FILE` writes the server's bytes as they arrive into a private
staging file next to `FILE`. It checks one document at a time. Each
collection must appear once. Repeated decoded keys within a collection
fail export before publication, including on stdout. Budget temporary
space for the largest collection’s keys, as for import, in addition
to the staged snapshot. Any `type`, `indexes` and `documents`
fields must have the expected shape. Each document must be an object. If
present, `_key` and `_id` must match the key and collection in the snapshot.
Older snapshots can omit either field. The CLI publishes the file only
after these checks pass. The destination still checks individual index
definitions and its own import rules. Test the restore on a disposable
instance as described in [Recovery](recovery.md#backend-backup-and-restore).

Without `--out` the bytes
are staged in a private temporary file and printed only after the check. The
output is the server's compact JSON, not re-indented. The file is
created with mode 0600, because a snapshot contains password hashes and every
document, and it is published without replacing anything: if `FILE` already
exists the command fails and the existing backup is left as it was. Use a new
name per backup, for example a dated one. Any command fails with exit code 1
when a success response cannot be read or is not JSON, such as an HTML page
from a proxy.

`embed COLLECTION FILE.jsonl` reads the file a line at a time and sends it
to `POST /api/documents/embed` in requests of at most 1 MiB and 1,000 items
(`--request-bytes N`, up to the route's 2 MiB body limit, and
`--request-items N`, up to 10,000). It reads the file twice. The first pass
checks that every non-blank line is a JSON object small enough for one
request, so a file with a bad line sends nothing. The second pass sends.
Each request is stored atomically, and the file as a whole is not. If a
request fails, the error names the lines already stored and the line to
resume from: rerun with `--start-line N` to send the rest. Line numbers
count blank lines. On success the command prints the totals: `stored`,
`requests`, `first_line`, `last_line`, `keys`, `model` and `batches`. An
empty file sends nothing and reports `stored: 0`.

The server is `--url` or `COGNIGRAPH_URL`; with neither the CLI uses
`http://127.0.0.1` on `COGNIGRAPH_PORT` (3000 when unset), the port a server
sharing its environment listens on. User and token commands accept usernames
or raw user keys. `cognigraph --help` lists every command and flag of the
compiled edition.

The bearer token comes from `COGNIGRAPH_TOKEN` by default. `--token-file FILE`
reads it from a file holding one line (at most 16 KiB; a final line ending and
trailing spaces are dropped), and `--token-file -` reads it from standard input,
for example from a secret manager:
`your-secret-tool read cognigraph-token | cognigraph --token-file - export --out b.json`.
Commands that read standard input themselves (`import` without a file and the
password prompts of `user create`, `user password`, `tenant bootstrap-admin`
and `login`) refuse `--token-file -`. `--token TOKEN` still works but prints a
warning: the process list shows it to other local users for the whole run, and
the shell keeps it in its history. Giving both `--token` and `--token-file` is a
usage error.

A password read from standard input and typed at a terminal is not shown while
it is typed; set `COGNIGRAPH_PASSWORD` or pipe one line for scripts.

Exit codes:

| Code | Meaning |
|---|---|
| 0 | Success |
| 1 | The command failed: a server error, no connection, a local file that cannot be read or written, or a reply that is not JSON |
| 2 | Usage error: unknown command or flag, a bad value, or a token file that cannot be read or holds no usable token |
| 3, 4, 5 | `import --from-arangodump`: its own outcomes; see [below](#arangodb-dump-import) |
| 6 | `import --from-arangodump` or `store remove-row` published the output but could not confirm directory durability. Keep the source and verify the output before retrying. |
| 7 | The command completed but printing help or an ordinary result failed, for example because `head` closed the pipe. Any change it made is stored. Do not repeat it solely because of this status. |
| 3, 4 | `store check`: its own outcomes; see below the table |

For `export`, writing the snapshot is part of the command. A closed pipe
while copying to stdout or failure to write the destination file gives exit
code 1. Discard incomplete output. A failed write of the `store check` list
also gives 1. Dump import has separate report and publication outcomes
[below](#arangodb-dump-import).

`store check` has three outcomes, decided in this order: 3 when any row
cannot be read, whether or not other rows share a value (see
[Recovery](recovery.md#unreadable-document-row)); 4 when every row can be
read but some rows share a value under a unique index (see
[Recovery](recovery.md#rows-that-share-a-unique-value)); 0 when it finds
neither. Its 1 and 2 mean what they mean for every command.

Collection names, keys, index names, user and token keys, tenant names,
job IDs, space types and other identifiers are sent percent-encoded, so a
key such as `report?v=2` or `a/b` reaches that document and no other. A
key of `.` or `..`, or an empty one, cannot be sent in a URL path at all
(URLs drop or merge such segments), so those commands refuse it before
sending anything. Use CGQL to read or remove such a document.

`index ensure` rejects the exact names `.` and `..`. Dotted names such as
`email.v1` work as usual. On a server with legacy index support, use
`cognigraph index drop users .` or `cognigraph index drop users ..` for
a definition created by an earlier release. The CLI sends these two names
as query values. To keep the constraint, use `cognigraph index list users`
to record its ordered fields, type, uniqueness and sparsity. Declare the
equivalent index under a new name **before** dropping the legacy one.
List both definitions and verify all four properties. Leave the old index
in place if verification fails. After dropping it, check the list again.
If the backend cannot keep both definitions, pause all writers before the
drop and keep them paused until the replacement passes verification.
In a snapshot, rename the index before import.

Opening a connection to the server is limited to 10 seconds. Once connected,
a request may take as long as the server needs by default, so a large import,
export or embedding request is not cut off by the client. `--timeout SECS`,
or `COGNIGRAPH_CLI_TIMEOUT_SECS` when the flag is not given, sets a total
limit per request; 0 means no limit, and a value that is not a whole number
of seconds is a usage error (exit code 2). A request that passes the limit
fails with an error that says it timed out. The server's own request deadline
(`COGNIGRAPH_REQUEST_TIMEOUT_SECS`, 30 seconds by default) still applies and
answers 408 when it passes.

When the client gives up or disconnects, or the server's deadline passes,
what the server has started is handled as follows. Each Community snapshot import request commits in one
transaction. Enterprise finishes an admitted request, including reopening
the queue it paused. Both editions can acknowledge several requests for one
file. A later refusal leaves earlier parts in place. If a reply is lost, the
last request may still commit. Wait for it to finish and inspect the target
collections before retrying. On Enterprise also check `cognigraph job
queue-status`. See [Recovery](recovery.md) for staging space and request
limits. An embedding request
stops starting provider calls and stores nothing, because its documents are
written in one transaction at the end; resume with `--start-line`. For the offline reference-repair commands, see the [reference-repair procedure](reference-repair.md). The offline `store check`, `store export-row` and `store remove-row` commands repair a store that holds a document row the parser cannot read; see [Recovery](recovery.md#unreadable-document-row). `store upgrade` moves a store of an earlier format to the current one, offline; see [Upgrading](recovery.md#upgrading-to-2190-the-store-is-rewritten).

### Positional arguments that look like options

`index ensure` requires a collection and fields. `promotion reconcile`
requires a space type and channel. If a switch such as `--dry-run` or
`--non-unique` appears in place of a required argument, the CLI exits
with code 2 before sending a request. Quote shell variables to preserve
argument boundaries.

For these commands, `index list` and `index drop`, a standalone `--` quotes
the next word. Options after it still control the action. An unquoted
positional word beginning with `--literal=` is ambiguous and exits with code
2 before sending. To keep the entire name, put `--` before it. If a script
uses the prefix for quoting, put `--literal-args` first, before global options
and the command. This enables stripping one prefix on positional words.

```sh
cognigraph index drop users -- --literal=mail     # drops the name --literal=mail
cognigraph --literal-args index drop users --literal=mail  # drops mail
cognigraph index list -- --url                   # collection named --url
```

With `--literal-args` first, use `--literal=-- --dry-run` to preview the
channel named `--`, or `--literal=-- --non-unique` to index the field
named `--` without enforcing uniqueness. An ambiguous final `-- --dry-run`,
`-- --non-unique` or `-- --sparse` exits with code 2 before sending.
To name the switch itself, use `--literal-args` first and `--literal=--dry-run`
as the name, or repeat the switch to also select the action.

```sh
# Preview reconciliation of the channel named --dry-run.
cognigraph promotion reconcile notes -- --dry-run --dry-run
# Build a non-unique index on the field named --non-unique.
cognigraph index ensure users -- --non-unique --non-unique
```

In `store export-row` and `store remove-row`, the key immediately before
`--out` or `--output` is already literal. For example, use
`cognigraph store export-row ./data.redb docs --reason --out recovered.json`.

## ArangoDB dump import

Offline, in both editions, with no server, URL or token:

```sh
arangodump --server.database shop --output-directory ./shop-dump   # on the ArangoDB side
cognigraph import --from-arangodump ./shop-dump --output ./shop.redb --dry-run --report check.json
cognigraph import --from-arangodump ./shop-dump --output ./shop.redb --report import.json
COGNIGRAPH_NATIVE_PATH=./shop.redb COGNIGRAPH_ADMIN_PASSWORD=... cognigraph-server
```

Run the dry run first: it validates everything and writes only the report.
The import then builds a new store and publishes it only if every collection
is accepted; it never writes into an existing store. The dump carries no
CogniGraph users, so the server creates its administrator from
`COGNIGRAPH_ADMIN_PASSWORD` on first start. Exit codes: 0 accepted or
published, 2 usage (including an existing `--output`, or an `--output` or
`--report` inside the dump directory or naming the same file as each other,
however the path is spelled: through a symlink, or in another case on a
filesystem that folds case), 3 rejected by the
contract, 4 failed before publication, 5 published but the report could
not be written, 6 published with durability unconfirmed. For exit 6, check
the existing store and resolve the directory sync failure. Use a fresh path
if you repeat the import. `--max-record-bytes`, `--max-expanded-bytes`
and `--max-files` raise or lower the import's limits. The
[contract](../reference/arangodump-import.md) lists supported dumps, error codes,
limits and what is carried over.
