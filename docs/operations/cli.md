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
cognigraph import snapshot.json              # restore, in parts of 64 MiB (--part-bytes N)
cognigraph query --bind min=3 'FOR d IN notes FILTER d.score >= @min RETURN d.title'
cognigraph query 'EXPLAIN FOR d IN notes RETURN d'    # plan + pushdown
cognigraph doc put notes '{"_key":"n1","title":"hello"}'
cognigraph index ensure notes slug           # unique constraint; index list/drop
cognigraph embed notes chunks.jsonl          # server-side embed and store, in bounded requests
cognigraph user create alice viewer          # password: COGNIGRAPH_PASSWORD or stdin
cognigraph user password alice              # reset; ends her sessions, keeps tokens
cognigraph user revoke-sessions alice       # sign her out everywhere
cognigraph token issue alice --ttl-secs 7776000   # secret printed once
cognigraph token rotate alice TOKENKEY       # same key, fresh secret
cognigraph neuron pending                    # review queue; `neuron show KEY` = evidence inline
```

`export --out FILE` writes the server's bytes as they arrive into a private
staging file next to `FILE`, checking in the same pass that they form a
complete snapshot that `import` accepts (one document at a time, never the
whole snapshot in memory): each collection given once, and each entry's
`type`, `indexes` and `documents`, when given, of the shape an export
writes. It publishes the file only when they do. Without `--out` the bytes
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
| 3, 4 | `store check`: its own outcomes; see below the table |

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
sending anything; use CGQL to read or remove such a document.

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
what the server has started is handled as follows. An Enterprise snapshot
import that was admitted runs to its end on the server, including reopening
the job queue it paused, so the store is either fully imported or left as
the import's own error leaves it; check the result with `cognigraph job
queue-status` and the imported collections before retrying. A Community import is
one store transaction and is either applied or not. An embedding request
stops starting provider calls and stores nothing, because its documents are
written in one transaction at the end; resume with `--start-line`. For the offline reference-repair commands, see the [reference-repair procedure](reference-repair.md). The offline `store check`, `store export-row` and `store remove-row` commands repair a store that holds a document row the parser cannot read; see [Recovery](recovery.md#unreadable-document-row).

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
contract, 4 I/O failure or a dump that changed during the run, 5 published
but the report could not be written. `--max-record-bytes`, `--max-expanded-bytes`
and `--max-files` raise or lower the import's limits. The
[contract](../reference/arangodump-import.md) lists supported dumps, error codes,
limits and what is carried over.
