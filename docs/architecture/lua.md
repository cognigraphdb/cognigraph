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
  finalizer or steer the collector.
- **Resource limits:** A shared hook checks every 1,000 Lua instructions
  (default cap 1M), including coroutines. Limits reset per execution. Resource
  termination escapes `pcall`/`xpcall` through a typed host unwind, and
  `coroutine.resume` raises it again in the resuming thread, so a stop inside
  a coroutine reaches the host. The hook does not fire inside C functions and
  there is no memory ceiling. Both query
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

### Exposed Primitives

| Function | Description |
|---|---|
| `graph.query(query, bind_vars)` | Parsed CGQL query; mutations require the write scope |
| `graph.get_document(collection, key)` | Fetch single document |
| `graph.find_documents(collection, opts)` | List with limit/offset |
| `graph.create_document(collection, doc)` | Create document |
| `graph.update_document(collection, key, merge)` | Partially update document |
| `graph.replace_document(collection, key, doc)` | Replace document |
| `graph.delete_document(collection, key)` | Delete document |
| `graph.traverse(start_vertex, opts)` | Multi-hop traversal with scoring; `max_depth` at most 10, at most 10,000 expanded paths and 64 MiB of documents along the paths |
| `graph.neighbors(vertex_id, direction?, collection?)` | Get edges |
| `graph.upsert_edge(from, to, type, data?, collection?)` | Create/update edge |
| `graph.similarity(collection, vector, opts)` | Vector search |
| `graph.text_search(collection, query, fields?, limit?)` | BM25 text search when supported by the backend |
| `graph.batch(ops)` | Execute an atomic backend batch |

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
  number is: a whole number becomes an integer.
- **Numbers a script computes** follow Lua's rules: a whole number is written
  as an integer, any other as a float.

So a document read with `graph.get_document` and written back with
`graph.replace_document`, `graph.update_document` or `graph.batch` keeps the
value and the integer-or-float type of every number, whatever the script
changed elsewhere in it. Query results are passed through as the query
produced them: CGQL writes an integer literal as an integer and a literal
with a fraction as a float.

---
