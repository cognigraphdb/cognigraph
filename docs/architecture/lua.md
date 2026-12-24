# Lua execution architecture

## Lua Query Engine

### Runtime Configuration

- **Engine:** mlua with LuaJIT. Construction verifies JIT is disabled and
  propagates sandbox/hook setup failures.
- **Sandboxing:** the Lua state loads only `table`, `string`, `math`, `bit`
  and LuaJIT's base library, which includes `coroutine`. `io`, `os`,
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
  (default cap 1M), including coroutines. Limits reset per execution. Resource
  termination escapes `pcall`/`xpcall` through a typed host unwind, and
  `coroutine.resume` raises it again in the resuming thread, so a stop inside
  a coroutine reaches the host. What else is bounded, and what is not, is listed
  under [What a script can consume](#what-a-script-can-consume). Both query
  permission modes apply the server's CGQL row budget, and all callbacks share
  one script deadline. Dropping the HTTP request signals cancellation; a
  supervisor joins the worker and invalidates the caller's result cache.
  Cancellation is cooperative at hooks/future yields, and a running
  `graph.query()` reads it at its deadline checks; other synchronous backend
  operations must return, and already committed writes are not rolled back.
- **Authorization:** read primitives require `lua:execute`; typed CRUD, edge,
  and batch mutations additionally require `documents:write`. `graph.query()`
  always executes parsed CGQL; opaque passthrough is unavailable. With auth disabled, Lua graph writes remain disabled,
  and their refusal says that Lua is read-only in that mode.
- **Errors:** a failed script carries a typed cause out of the engine
  (`cognigraph_lua::ScriptFailure`): a syntax error, an error the script
  raised or caused, a stop at a limit, a binding's store error or CGQL
  error kept whole, an access refusal, or an engine fault. The HTTP route
  answers the script's own failures with 400 or 422 and a `code`, a
  binding's error with the status of the matching HTTP route, and keeps 500
  for engine and store faults; the table is in
  [the HTTP reference](../reference/http-api.md#lua-script-errors).

### What a script can consume

| Resource | Bound |
|---|---|
| Lua instructions | `COGNIGRAPH_LUA_INSTRUCTION_LIMIT`, 1,000,000 by default, checked every 1,000 instructions |
| Elapsed time | The CGQL time budget, one deadline for the script, every binding it calls, the conversion of values in both directions and every string pattern it matches |
| Memory | The Lua state may allocate `COGNIGRAPH_CGQL_MAX_MEMORY_BYTES` (1 GiB by default) beyond what the engine holds before the script starts. An allocation past it is refused before it is made and stops the script with `lua_limit_exceeded`; `pcall` can catch the refusal but cannot allocate past the ceiling. 0 sets no ceiling |
| Values it hands over | Writing out a result, a document or bind variables as JSON keeps to the deadline and the cancellation, and each such value to `COGNIGRAPH_CGQL_MAX_MEMORY_BYTES`, counted [as a query counts it](../reference/cgql.md#memory). A table used in many places counts in each of them, because JSON repeats it |
| Nesting | A value crossing between the script and the host (its result, bind variables, documents it writes) is refused deeper than 128 levels, and so is a table that contains itself. The store keeps no document deeper than 100 levels |
| Rows from a binding | `graph.find_documents`, `graph.similarity`, `graph.text_search` and `graph.neighbors` return at most 1,000 rows, the cap of the HTTP search and relationships routes, and no more than `COGNIGRAPH_CGQL_MAX_SOURCE_ROWS` when it is set (`find_documents` counts its `offset` too). A `limit` above either, or one that is not a whole number of at least 1, is refused with the binding named, never replaced by the default. `graph.query` runs under the CGQL budgets; `graph.traverse` is capped as listed below |
| Output | `print` does not exist |

The hook does not fire inside a C library function, so the string library's
pattern functions (`string.find`, `match`, `gmatch` and `gsub`, called
directly or as string methods) are not LuaJIT's: they are a port of its
matcher that gives the same results and errors and checks the time budget and
cancellation every 1,024 matching steps. A pattern that backtracks over a long
subject stops at the time budget like any other script work, and no `pcall`
catches the stop. A call costs the instructions a call to LuaJIT's function
cost; matching steps do not count as instructions. A plain search (`find`
with `plain`, or a pattern without special characters) takes time linear in
the subject, and `gsub` builds its result under the memory ceiling, as
`string.rep` and `table.concat` do.

### Exposed Primitives

| Function | Description |
|---|---|
| `graph.null` | A JSON `null` |
| `graph.object(table?)` | Marks a table, or a new one, as an object, also while it is empty |
| `graph.query(query, bind_vars)` | Parsed CGQL query; mutations require the write scope |
| `graph.get_document(collection, key)` | Fetch single document |
| `graph.find_documents(collection, opts)` | List with `limit` (100 by default, at most 1,000) and `offset` |
| `graph.create_document(collection, doc)` | Create document |
| `graph.update_document(collection, key, merge)` | Partially update document |
| `graph.replace_document(collection, key, doc)` | Replace document |
| `graph.delete_document(collection, key)` | Delete document |
| `graph.traverse(start_vertex, opts)` | Multi-hop traversal with scoring; `max_depth` at most 10, at most 10,000 expanded paths and 64 MiB of documents along the paths |
| `graph.neighbors(vertex_id, direction?, collection?, limit?)` | Get edges. Without `limit`, every edge, and a vertex with more than 1,000 is refused rather than cut; with `limit` (at most 1,000), the first `limit` edges in key order |
| `graph.upsert_edge(from, to, type, data?, collection?)` | Create/update edge |
| `graph.similarity(collection, vector, opts)` | Vector search; `limit` 10 by default, at most 1,000 |
| `graph.text_search(collection, query, fields?, limit?)` | BM25 text search when supported by the backend; `limit` 10 by default, at most 1,000 |
| `graph.batch(ops)` | Execute an atomic backend batch |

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
