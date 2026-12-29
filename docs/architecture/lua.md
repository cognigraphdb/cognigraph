# Lua execution architecture

## Lua Query Engine

### Runtime Configuration

- **Engine:** mlua with LuaJIT. Construction verifies JIT is disabled and
  propagates sandbox/hook setup failures.
- **Sandboxing:** the Lua state loads only `table`, `string`, `math`, `bit`
  and LuaJIT's base library, which includes `coroutine`. `utf8`, which LuaJIT
  does not have, is the engine's own. `io`, `os`,
  `package`, `debug` and `ffi` are never loaded, so `require` and `module`
  do not exist. `jit` is loaded only to switch compilation off and is then
  removed from the globals and from the registry. `load`, `loadstring`,
  `loadfile` and `dofile` are removed; host scripts are text-only. Engine
  construction fails if any of these is still reachable. `newproxy`,
  `collectgarbage` and `gcinfo` are removed as well: a script cannot write a
  finalizer or steer the collector. `print`, which would write to the
  server's standard output, does not exist: a script's only output is its
  result.
- **Resource limits:** A shared hook checks every 1,000 Lua instructions
  (1,000,000,000 at most by default), including coroutines. It needs no
  memory, so it also counts when the script has used all of its own. Limits
  reset per execution. A stop is recorded and leaves the script as a typed host
  unwind. `pcall`, `xpcall` and `coroutine.resume`, which could catch it or lose it
  on its way, look at the record afterwards and raise it again, so it always
  reaches the host. What else is bounded, and what is not, is listed
  under [What a script can consume](#what-a-script-can-consume). Both query
  permission modes apply the server's CGQL row budget, and all callbacks share
  one script deadline. Dropping the HTTP request signals cancellation; a
  supervisor joins the worker and, if the script tried to write, invalidates
  the caller's result cache.
  Cancellation is cooperative at hooks/future yields, and a running
  `graph.query()` reads it at its deadline checks; other synchronous backend
  operations must return. Writes that were already committed stay, except those
  of a [transaction](#transactions), which are committed at its end.
- **Authorization:** read primitives require `lua:execute`; typed CRUD, edge,
  and batch mutations additionally require `documents:write`. `graph.query()`
  always executes parsed CGQL; opaque passthrough is unavailable. With auth disabled, Lua graph writes remain disabled,
  and their refusal says that Lua is read-only in that mode.
- **Errors:** a failed script carries a typed cause out of the engine
  (`cognigraph_lua::ScriptFailure`): a syntax error, an error the script
  raised or caused, a stop at a limit, a binding's store error or CGQL
  error kept whole, an access refusal, or an engine fault, with the line and a
  traceback. `pcall` gives a script the error of a binding as a table with
  `code`, `message` and `line`; raised again, it is still the same typed error.
  The HTTP route
  answers the script's own failures with 400 or 422 and a `code`, a
  binding's error with the status of the matching HTTP route, and keeps 500
  for engine and store faults; the table is in
  [the HTTP reference](../reference/http-api.md#lua-script-errors).

### What a script can consume

| Resource | Bound |
|---|---|
| Scripts at once | `COGNIGRAPH_CGQL_MAX_CONCURRENT_QUERIES`, the number of CPUs by default, shared with the CGQL queries of the HTTP routes. A script keeps its slot until it has really stopped, and its own queries need no other. A script also waits while clients have yet to take answers of as much text as all slots may hold. Waiting uses none of the time budget. A script that waited until little of the request's time is left has [less than its budget](../reference/cgql.md#concurrency-and-cancellation), or is not run at all: it gets 429 with `capacity_exceeded` |
| Lua instructions | `COGNIGRAPH_LUA_INSTRUCTION_LIMIT`, 1,000,000,000 by default (one second of a tight loop, up to eight of a script that builds tables or text), checked every 1,000 instructions. 0 sets no limit |
| Elapsed time | The CGQL time budget, one deadline for the script, every binding it calls, the conversion of values in both directions and every string pattern it matches |
| Memory | The Lua state may allocate `COGNIGRAPH_CGQL_MAX_MEMORY_BYTES` (1 GiB by default) beyond what the engine holds before the script starts. An allocation past it is refused before it is made and stops the script with `lua_limit_exceeded`; `pcall` can catch the refusal but cannot allocate past the ceiling. 0 sets no ceiling |
| Parameters | `params` are built in the script's memory and count towards it |
| Values it hands over | Writing out a result, a document or bind variables as JSON keeps to the deadline and the cancellation, and each such value to `COGNIGRAPH_CGQL_MAX_MEMORY_BYTES`, counted [as a query counts it](../reference/cgql.md#memory). A table used in many places counts in each of them, because JSON repeats it |
| Nesting | A value crossing between the script and the host (its result, bind variables, documents it writes) is refused deeper than 128 levels, and so is a table that contains itself. The store keeps no document deeper than 100 levels |
| Nested calls | A script runs on a stack of its own. Calls that nest through library functions (`string.gsub` with a function or a table, `pcall`, `xpcall`, `table.sort` with a comparison, `string.format` with a `__tostring`, a coroutine that resumes another) may use 5 MiB of it, and a script that needs more is stopped with `lua_limit_exceeded`. That is more than 2,000 levels of `gsub` and more than 10,000 of the others; 3 MiB more are kept for the function called last. Plain recursion does not count here. It ends with "stack overflow" at LuaJIT's limit for one coroutine, as does a route that needs much of that stack, and a `pcall` can catch that; for `string.format` the processor decides which end comes first |
| Rows from a binding | `graph.find_documents`, `graph.similarity`, `graph.text_search` and `graph.neighbors` return at most 1,000 rows, the cap of the HTTP search and relationships routes, and no more than `COGNIGRAPH_CGQL_MAX_SOURCE_ROWS` when it is set (`find_documents` counts its `offset` too). A `limit` above either, or one that is not a whole number of at least 1, is refused with the binding named, never replaced by the default. `graph.query` runs under the CGQL budgets; `graph.traverse` is capped as listed below |
| Operations in one batch | `graph.batch` takes at most 10,000, as `POST /api/batch` does, and so does `graph.transaction` |
| Output | `print` does not exist |

The hook does not fire inside a C library function, so the string library's
pattern functions (`string.find`, `match`, `gmatch` and `gsub`, called
directly or as string methods), `table.sort` and `table.insert` are not
LuaJIT's: they are ports that give the same results, the same order and the
same errors, and check the time budget and cancellation every 1,024 steps of
their work. A pattern that backtracks over a long subject, or a sort of a long
list, stops at the time budget like any other script work, and no `pcall`
catches the stop. One result differs from LuaJIT's: a position that a 32-bit
integer cannot hold stands for the nearest one that it can on every processor,
where LuaJIT takes it for the lowest one on x86-64.

Whatever else works on one long text or list finishes the call or the operation
it is in: `string.rep`, `upper`, `format`, `table.concat`, `tonumber`, `..`, `<`,
and arithmetic on a text that holds a number. One takes at most a fraction of a
second, and the memory limit bounds how long a text can be. A loop of them ends
with the one it is in: when the time budget is used up or the request is gone,
the server interrupts the script's thread, and the script is looked at after the
next instruction instead of the next 1,000. Measured on loops over texts of up to
256 MiB, a script ends less than 0.1 seconds late.

The interruption is the signal `SIGURG`, sent by the process to its own thread
and only to a script that is late. A program that uses the engine as a library
and handles that signal itself keeps its handler; its scripts are then looked at
every 1,000 instructions only, and such a loop can go on for many seconds.

A call costs the instructions a call to LuaJIT's function
cost; matching steps do not count as instructions. A plain search (`find`
with `plain`, or a pattern without special characters) takes time linear in
the subject, and `gsub` builds its result under the memory ceiling, as
`string.rep` and `table.concat` do.

### What a script reaches

The global `graph` holds the bindings to the store,
`params` what the caller sent, and `utf8` text functions by character. The
[guide](../examples/lua-scripting.md#all-functions) lists every function with
its options, and a test keeps that list complete. The rules behind them:

- What a call works on comes by position, how it works in one last table of
  options. An argument of another type or one too many is a fault of the
  script (422). An option that does not exist or has a value it cannot have is
  invalid input (400), as on the HTTP routes.
- An omitted option has the default of the matching HTTP route.
- `graph.neighbors` without a `limit` returns every edge, and refuses a vertex
  with more than 1,000 rather than cut the list; `after_key` continues after an
  edge.
- `graph.traverse` expands at most 10,000 paths and 64 MiB of documents along
  them. With a `target_vertex` it returns up to 100 paths (`k`), and its search looks at
  250,000 edges at most.
- `graph.embed` uses the server's embedding provider and waits for it within
  the script's time budget.

### Transactions

Each binding that writes commits on its own, and a script that fails later
leaves those writes in place. `graph.transaction(work)` makes the writes of a
function one: they are kept while the function runs, and committed as one
atomic batch when it has ended.

- The store is not locked while the function runs. Every read is noted, a
  document by its key and a list, a query or a search by its whole collection.
  The commit takes the store's write lock, checks that nothing noted has been
  written since, and applies the batch under the same lock.
- When something was, the function runs again and reads the new data, up to
  1,000 times. This is also done when the function has failed on data that
  has changed under it, so an error it raises comes from documents that were
  stored together at one moment. After the last attempt it fails with
  `document_conflict`.
- A document read by its key is seen with the function's own changes. A
  read that covers a collection it has written to is refused, because the
  store does not have those writes yet.
- Creating or dropping a collection is a change for whoever has read it, also
  for a function that found no such collection. The commit creates the
  collections it needs, in the same step as the writes.
- One transaction holds at most 10,000 writes. Their size and what is noted of
  the reads count against `COGNIGRAPH_CGQL_MAX_MEMORY_BYTES`. All attempts share
  the script's limits.
- A stop at a limit, a cancelled request or an error in the function writes
  nothing. A commit that has begun is finished and answered, also when the time
  budget runs out meanwhile, and so is every other write.

Access rules, tenants and the cache are those of the bindings: a transaction
reads and writes through the same guarded store.

### Tables and null

A Lua table can be a list, an object, both or neither. What a script returns,
writes or binds becomes JSON as it is, or the script fails with 422
`lua_script_error` before anything is written. Nothing is dropped.

| Lua | JSON |
|---|---|
| A table with the keys 1 to n | A list |
| A table whose keys are text | An object |
| An empty table | A list, except as listed below |
| `graph.null` | `null` |
| Items and names in one table, a gap in a list, a key that is neither text nor part of a list | Refused |
| NaN, infinity, a function, a coroutine, a caught error, text that is not valid UTF-8 | Refused |
| More than one return value | Refused; `nil` after the first does not count |

The error names the place, with the binding before it, such as
`` graph.create_document: `doc.list.extra` is a name in a list `` or
`` `result[2]` is missing ``.

An empty table is an object when

- it was read as one: a stored `"meta": {}`, or an object from which the
  script has removed every field. What a script puts into it decides again:
  after `table.insert(doc.meta, "x")` it is a list;
- `graph.object` marked it. Such a table never takes a number as a name;
- only an object can stand there: a document, a merge, the data of an edge,
  the bind variables, and `doc` and `merge` in `graph.batch`.

A copy that a script makes field by field is a new table, so an empty object
in it needs `graph.object()`. So does an empty object inside the bind
variables, where a list can stand as well.

A stored `null` is `graph.null` in a script, not `nil`: `nil` is a field that
does not exist, and a table cannot hold it. `value == graph.null` tests for it,
`tostring` gives `null`, and arithmetic with it, indexing it, calling it or
joining it to text with `..` raises an error that says `null`. Errors of `#`,
`<` and Lua's library functions call it `userdata`. It counts as true in a condition, as
every value but `nil` and `false` does in Lua.

### Numbers

LuaJIT has one number type, a double. Values cross between JSON and Lua under
these rules, for documents, query results, bind variables, writes and the
script's result:

- **Integers up to ±2^53** are Lua numbers and come back as integers.
- **Integers beyond ±2^53** (up to the 64-bit limits), which a double cannot
  hold exactly, enter Lua as an opaque exact value. Written back, bound into
  a query or returned, it is the same integer. `tostring` and `..` give its
  digits and `==` compares two of them; arithmetic and ordering raise an
  error that names the integer. `type()` reports `userdata`.
- **Floats** are Lua numbers. A float with a fractional part comes back as a
  float. A whole-valued float (`1.0`, the zeros in an embedding) comes back
  as a float while it stays under the key it was read into, in the same
  table, including when the script assigns another whole number to that key.
  Copied to another key or into a new table, it is written the way any Lua
  number is: a whole number becomes an integer. An exact integer the script
  assigns to such a key stays the same integer: the float rule applies only
  to an ordinary Lua number.
- **Numbers a script computes** follow Lua's rules: a whole number below 2^63
  is written as an integer, any other as a float.

So a document read with `graph.get_document` and written back with
`graph.replace_document`, `graph.update_document` or `graph.batch` keeps the
value and the integer-or-float type of every number, whatever the script
changed elsewhere in it. Query results are passed through as the query
produced them: CGQL writes an integer literal as an integer and a literal
with a fraction as a float.

---
