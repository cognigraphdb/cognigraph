# Lua scripting

A Lua script runs inside the server, next to the data. It can read, combine and
write documents, edges and search results in one request, where a client would
need many. Scripts run in a sandbox: they reach the database through the global
`graph`, and nothing else.

Every script on this page is run by the test suite. A script whose first line
is `-- params: ...` is sent with those [parameters](#parameters), and a last
line `-- => ...` shows the answer as JSON.

- [Run a script](#run-a-script) and give it [parameters](#parameters)
- [Lists, objects and null](#lists-objects-and-null)
- [Documents](#documents), [edges](#edges) and [traversal](#traversal)
- [Search](#search) and [CGQL queries](#cgql-queries)
- [Changing data that others change](#changing-data-that-others-change)
- [Handling errors](#handling-errors)
- [Text](#text)
- [Complete examples](#complete-examples)
- [What a script cannot do](#what-a-script-cannot-do)
- [All functions](#all-functions)

## Run a script

Over HTTP, with `POST /api/lua/execute`:

```bash
curl -X POST http://localhost:3000/api/lua/execute \
  -H "Authorization: Bearer $COGNIGRAPH_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"script": "return graph.get_document(\"documents\", params.key)", "params": {"key": "100"}}'
```

From a file, with the command line:

```bash
cognigraph lua --param key=100 report.lua
```

The console has a Lua screen as well. It marks the line at which a script
failed.

The answer is `{"result": ...}` with the one value that the script returns, or
`null` when it returns nothing. Running a script takes the scope `lua:execute`,
and writing from it also `documents:write`. The role `script-runner` has only
the first, and with authentication disabled Lua is read-only.

## Parameters

Send values as `params`, not as text spliced into the script. The script reads
them from the global `params`, which holds the JSON value that was sent. Without
one it is an empty object, so a missing name is `nil` and can have a default:

```lua
-- params: {"category": "mathematics"}
local limit = params.limit or 10
return graph.query([[
    FOR d IN documents
    FILTER d.category == @category
    SORT d.title
    LIMIT @limit
    RETURN d.title
]], { category = params.category, limit = limit })
-- => ["Graph theory", "Introduction to trees"]
```

A parameter can be anything JSON can hold, a query vector for example. When its
names are those of the bind variables, `params` can be passed on as it is:

```lua
-- params: {"key": "100"}
return graph.query("FOR d IN documents FILTER d._key == @key RETURN d.title", params)
-- => ["Graph theory"]
```

## Lists, objects and null

A table with the keys 1 to n is a list, one with names is an object, and an
empty table is a list. Use `graph.object()` for an empty object:

```lua
return {
    results = {},
    filters = graph.object()
}
-- => {"results": [], "filters": {}}
```

An empty object that was read from a document stays an object when it is
written back. For a document, a merge, edge data and the table of bind
variables `{}` is enough, because only an object can stand there. A value
inside the bind variables can be either, so an empty object there needs
`graph.object()`. This matters in a query that merges it, because `MERGE` of an
object and a list is `null`:

```lua
local patch = graph.object()  -- stays an object when no field is set
return graph.query("RETURN MERGE({ a: 1 }, @patch)", { patch = patch })
-- => [{"a": 1}]
```

A stored `null` is `graph.null`. It is not `nil`, which means that the field
does not exist, and it counts as true in a condition, so test for both when
you give a default:

```lua
local function default(value, fallback)
    if value == nil or value == graph.null then return fallback end
    return value
end

local doc = { note = graph.null, visits = 3 }
return {
    note = default(doc.note, "none"),
    likes = default(doc.likes, 0) + 1,
    visits = default(doc.visits, 0) + 1
}
-- => {"note": "none", "likes": 1, "visits": 4}
```

A value that JSON cannot hold stops the script with 422 and names its place.
Nothing is written then. The usual cases, and what to write instead:

| Script | Error | Instead |
|---|---|---|
| `return { 1, nil, 3 }` | `` `result[2]` is missing `` | `{ 1, graph.null, 3 }` |
| `return { [2024] = 7 }` | `` `result[1]` is missing `` | `{ [tostring(2024)] = 7 }` |
| `return { "a", total = 1 }` | `` `result.total` is a name in a list `` | `{ items = { "a" }, total = 1 }` |
| `return { average = sum / 0 }` | `` `result.average` is NaN `` or infinite | Test the divisor first |
| `return text:gsub("a", "b")` | the script returned 2 values | `return (text:gsub("a", "b"))` |
| `return pcall(work)` | the script returned 2 values | `local ok, value = pcall(work)`, then `return { ok = ok, value = value }` |

The full rules, and those for numbers, are in
[the architecture reference](../architecture/lua.md#tables-and-null).

## Documents

What a call works on comes first, by position. How it works comes in one last
table of options, which can be left out. A misspelled option is an error that
lists the options there are.

### Read

```lua
local doc = graph.get_document("documents", "100")
local missing = graph.get_document("documents", "none")
return { title = doc.title, missing = missing == nil }
-- => {"title": "Graph theory", "missing": true}
```

```lua
local docs = graph.find_documents("documents", { limit = 2, offset = 1 })
return { #docs, docs[1]._key }
-- => [2, "200"]
```

`find_documents` returns documents in key order: 100 without a `limit`, and
1,000 at most. Use a query to filter or sort them.

### Write

```lua
local created = graph.create_document("documents", {
    title = "Introduction to graph theory",
    category = "mathematics",
    tags = { "graphs" }
})
local key = created.key  -- made by the store; give a _key to choose it

local updated = graph.update_document("documents", key, { reviewed = true })
local replaced = graph.replace_document("documents", key, { title = "Graphs" })
local deleted = graph.delete_document("documents", key)

return {
    id_is_whole = created._id == "documents/" .. key,
    after_update = { updated.title, updated.reviewed },
    after_replace = { replaced.title, replaced.category == nil },
    deleted = deleted
}
-- => {"id_is_whole": true, "after_update": ["Introduction to graph theory", true], "after_replace": ["Graphs", true], "deleted": true}
```

`update_document` merges fields into the document, `replace_document` leaves
only the new ones. Both return the document as it is stored. `delete_document`
returns `false` when there was nothing to delete.

### Write many at once

`graph.batch` makes up to 10,000 writes, all of them or none. Its operations
are those of `POST /api/batch`:

```lua
local ops = {}
for n = 1, 3 do
    ops[n] = {
        op = "insert",
        collection = "chapters",
        doc = { _key = "c" .. n, number = n }
    }
end
ops[4] = { op = "update", collection = "documents", key = "100", merge = { chapters = 3 } }
graph.batch(ops)

return graph.query("FOR c IN chapters SORT c.number RETURN c.number")
-- => [1, 2, 3]
```

When the writes depend on what the script reads, use
[a transaction](#read-decide-and-write-graphtransaction) instead.

## Edges

An edge goes from one document to another and has a type. Without
`edge_collection` it is stored in `document_relations`.

```lua
graph.upsert_edge("documents/100", "documents/300", "related_to")

-- With data. The same two documents and type update the edge.
local edge = graph.upsert_edge("documents/100", "documents/200", "cites", {
    confidence = 0.92,
    source = "auto-extracted"
})

-- In another collection. The options come after the data.
graph.upsert_edge("documents/100", "people/ada", "written_by", {}, {
    edge_collection = "authorship"
})

return { edge.relation_type, edge.confidence, edge._from, edge._to }
-- => ["cites", 0.92, "documents/100", "documents/200"]
```

`graph.neighbors` returns the edges of a document as a list, in key order:

```lua
local out = graph.neighbors("documents/100")  -- outbound is the default
local all = graph.neighbors("documents/200", { direction = "any" })
local authors = graph.neighbors("documents/100", {
    edge_collection = "authorship",
    limit = 50
})
return { #out, #all, authors[1]._to }
-- => [1, 2, "people/ada"]
```

`direction` is `"outbound"`, `"inbound"` or `"any"`. Without a `limit`, a
document with more than 1,000 edges is refused instead of cut. Page through
those with the key of the last edge:

```lua
local count, after = 0, nil
repeat
    local page = graph.neighbors("documents/100", { limit = 100, after_key = after })
    count = count + #page
    after = #page > 0 and page[#page]._key or nil
until #page < 100
return count
-- => 1
```

## Traversal

`graph.traverse` follows edges for several steps and returns a list of paths.
Each has its `vertices`, its `edges`, its `depth` (the number of edges) and a
`score`, the product of the confidences of its edges and of `path_decay` for
each step.

```lua
local paths = graph.traverse("documents/100", { max_depth = 2 })
local found = {}
for _, path in ipairs(paths) do
    local last = path.vertices[#path.vertices]
    found[#found + 1] = { last.title, path.depth }
end
return found
-- => [["Introduction to trees", 1], ["Rust programming", 2]]
```

| Option | Meaning |
|---|---|
| `edge_collection` | The edge collection to follow; `"document_relations"` by default |
| `edge_collections` | Several, as a list of names or of `{ edge_collection = ..., direction = ... }`; a path may change between them at any document |
| `direction` | `"outbound"` (default), `"inbound"` or `"any"` |
| `max_depth`, `min_depth` | The number of steps, 3 and 1 by default, 10 at most. With a `target_vertex` 100 and 1 by default, 100 at most |
| `min_confidence` | Follow only edges with at least this confidence; an edge without one counts as 1 |
| `path_decay` | What the score of a path is multiplied by for each step; 0.8 by default |
| `unique_vertices` | `"path"` (default) returns a document for every path that leads to it, `"global"` once |
| `target_vertex` | Return only the [shortest path](../reference/cgql.md#shortest-path-between-two-documents) to this document, or an empty list. Not with `unique_vertices` |
| `prefer` | With a `target_vertex`: `"steps"` (default) for the path with the fewest edges, `"score"` for the one with the highest score |
| `k` | With a `target_vertex`: how many paths to return, from 1 to 100, [the best first](../reference/cgql.md#several-paths-between-two-documents); 1 by default |

Every document within two steps, once, over two edge collections:

```lua
-- params: {"start": "documents/100"}
local paths = graph.traverse(params.start, {
    edge_collections = {
        "document_relations",
        { edge_collection = "authorship", direction = "any" }
    },
    max_depth = 2,
    unique_vertices = "global"
})
local ids = {}
for _, path in ipairs(paths) do
    ids[#ids + 1] = path.vertices[#path.vertices]._id
end
table.sort(ids)
return ids
-- => ["documents/200", "documents/300", "people/ada"]
```

How two documents are connected:

```lua
-- params: {"start": "documents/300", "target": "people/ada"}
local path = graph.traverse(params.start, {
    edge_collections = { "document_relations", "authorship" },
    direction = "any",
    target_vertex = params.target
})[1]
if not path then return "not connected" end
local ids = {}
for i, vertex in ipairs(path.vertices) do ids[i] = vertex._id end
return ids
-- => ["documents/300", "documents/200", "documents/100", "people/ada"]
```

## Search

### By words

`graph.text_search` ranks documents by the words they share with a query
(BM25). It looks at `title` and `content` unless `fields` names others, and
returns the best 10 unless `limit` says otherwise.

```lua
local hits = graph.text_search("documents", "graph", { fields = { "title" }, limit = 5 })
return { hits[1].document.title, hits[1].score > 0 }
-- => ["Graph theory", true]
```

### By meaning

`graph.embed` turns a text into a vector with the server's embedding provider,
and `graph.similarity` finds the documents whose `embedding` is close to it:

```lua
-- params: {"question": "How are things connected?"}
local hits = graph.similarity("documents", graph.embed(params.question), {
    threshold = 0.5,
    limit = 3
})
local answers = {}
for i, hit in ipairs(hits) do
    answers[i] = { title = hit.document.title, score = hit.score }
end
return answers
-- => [{"title": "Graph theory", "score": 1.0}, {"title": "Introduction to trees", "score": 0.8}]
```

A server without a provider answers 503 `provider_not_configured` to
`graph.embed`. A vector that the client has made comes in as a parameter. Reads
never return a stored vector, so a script cannot look one up: a document that
has one carries only the marker `_vector`, such as `{"dimension": 3}`.

`threshold` is the lowest score of a hit (0.7 by default), `limit` the number of
hits (10 by default, 1,000 at most) and `model_name` keeps to the vectors of one
model. `filter` is a list of conditions that a document must meet to be ranked
at all, so the limit counts only those that do:

```lua
-- params: {"vector": [1.0, 0.0, 0.0]}
local hits = graph.similarity("documents", params.vector, {
    threshold = -1,
    filter = {
        { field = "category", value = "programming" },
        { field = "year", op = ">=", value = 2020 }
    }
})
return { #hits, hits[1].document.title }
-- => [1, "Rust programming"]
```

`op` is one of `==` (default), `!=`, `<`, `<=`, `>`, `>=` and `IN` with a list
as its value. `field` can be a path, such as `"source.kind"`.

### When the vectors are in a collection of their own

Some applications store the vector of each document, or of each part of one,
in a second collection that names the document it belongs to. Fetch the
documents behind the hits by key:

```lua
-- params: {"vector": [0.0, 1.0, 0.0]}
local results = {}
for _, hit in ipairs(graph.similarity("embeddings", params.vector, { limit = 5 })) do
    local collection, key = hit.document.document_id:match("^([^/]+)/(.+)$")
    local doc = graph.get_document(collection, key)
    if doc then
        results[#results + 1] = { title = doc.title, score = hit.score }
    end
end
return results
-- => [{"title": "Introduction to trees", "score": 1.0}]
```

## CGQL queries

`graph.query` runs [CGQL](../reference/cgql.md) and returns the rows as a list.
Bind variables come as the second argument.

```lua
return graph.query([[
    FOR d IN documents
    COLLECT category = d.category
    AGGREGATE average = AVG(d.score)
    WITH COUNT INTO total
    SORT total DESC
    RETURN { category: category, average: average, total: total }
]])
-- => [{"category": "mathematics", "average": 5.0, "total": 2}, {"category": "programming", "average": 8.0, "total": 1}]
```

Words of the language, such as `count`, are not names in a query. Write
`total`, or put the word in backticks.

A query can write when the caller may:

```lua
return graph.query([[
    UPSERT { slug: @slug }
    INSERT { slug: @slug, hits: 0, open: true }
    UPDATE { open: true }
    IN pages
    RETURN { hits: NEW.hits, open: NEW.open }
]], { slug = "home" })
-- => [{"hits": 7, "open": true}]
```

## Changing data that others change

Two scripts can run at the same time. One that reads a document, computes a new
value and writes it can overwrite what another client has written in between.
Two ways avoid that.

### One value: compute it in the query

A CGQL statement computes its new values again when its document has changed in
the meantime, so no change is lost:

```lua
return graph.query([[
    FOR p IN pages FILTER p._key == @key
    UPDATE p._key WITH { hits: p.hits + 1 } IN pages
    RETURN NEW.hits
]], { key = "home" })
-- => [8]
```

### Read, decide and write: `graph.transaction`

A transaction takes a function. What the function writes is stored together when
it has ended, and only if nothing that it has read was changed by then. If
something was, the function runs again with the new data. It returns what the
function returns.

```lua
-- params: {"from": "ada", "to": "bob", "amount": 30}
return graph.transaction(function()
    local from = graph.get_document("accounts", params.from)
    local to = graph.get_document("accounts", params.to)
    if from.balance < params.amount then
        error({ message = "not enough money", balance = from.balance })
    end
    graph.update_document("accounts", params.from, { balance = from.balance - params.amount })
    graph.update_document("accounts", params.to, { balance = to.balance + params.amount })
    graph.create_document("transfers", params)
    return { from = from.balance - params.amount, to = to.balance + params.amount }
end)
-- => {"from": 70, "to": 80}
```

When the function raises an error, nothing is written, and the error goes on to
the caller of `graph.transaction`.

What to know when you write one:

- **It can run more than once.** Keep everything that it changes inside it: a
  counter or a list outside the function would count each run, and
  `graph.embed` is called again.
- **It sees its own writes** when it reads single documents with
  `graph.get_document`. A read that covers a collection (`find_documents`,
  `query`, `similarity`, `text_search`, `neighbors`, `traverse`) is refused
  after a write to that collection, so make such reads first.
- **It writes with the document and edge functions**, 10,000 times at most. A
  query inside it only reads, and `graph.batch` and another transaction are
  refused.
- **A read of a collection counts all of it.** When other clients write to that
  collection all the time, read the documents you need by key instead.
- **It gives up in the end.** After 1,000 runs that others got ahead of, it
  fails with `document_conflict` (409). The limits of the script hold for all
  runs together.
- **The store has the last word at the end.** What it refuses, such as a value
  that a unique index already has, comes from `graph.transaction` and not from
  the call inside, so put the `pcall` around the transaction. The store also sets
  the times then: inside, a document that was created or replaced has no
  `created_at` and `updated_at`, and an updated one still the earlier `updated_at`.
- **What it remembers counts as memory of the script**: its writes and which
  documents and collections it has read.

A caller that may only read can use a transaction too: everything that the
function read was then stored at one and the same moment.

## Handling errors

A script that fails answers with the status and `code` of what went wrong, the
`line` and a `traceback` ([the full list](../reference/http-api.md#lua-script-errors)).
To go on instead, catch the error with `pcall`. What it gives is a table with
the `code`, the `message` and the `line`:

```lua
local ok, err = pcall(graph.create_document, "documents", { _key = "100" })
if not ok and err.code ~= "document_conflict" then
    error(err)  -- not the one expected here: raise it again
end
return { created = ok, code = err.code }
-- => {"created": false, "code": "document_conflict"}
```

An error raised again keeps its code, and the request the status that goes with
it. `tostring(err)`, `..` and the string methods use the message.

The codes are those of the [HTTP reference](../reference/http-api.md#errors).
An argument that is missing or of the wrong type is a `lua_script_error`, an
option that cannot be is a `validation_error`:

```lua
local _, argument = pcall(graph.get_document, "documents")
local _, option = pcall(graph.neighbors, "documents/100", { direction = "out" })
return { argument.code, tostring(argument), option.code }
-- => ["lua_script_error", "graph.get_document: `key` is missing", "validation_error"]
```

Raise a table to give the caller data to work with. Its `message` is the
`error` of the answer, and the table its `data`:

```lua
local stock = graph.get_document("items", "lamp").stock
if stock < 5 then
    error({ message = "not enough in stock", available = stock })
end
-- => error: not enough in stock
```

```json
{
  "error": "Lua script error: runtime error: not enough in stock",
  "code": "lua_script_error",
  "line": 3,
  "traceback": "script:3: in main chunk",
  "data": { "message": "not enough in stock", "available": 2 }
}
```

A stop at a limit (`lua_limit_exceeded`) cannot be caught: the script has ended.
A function called as the last thing of another, `return read(key)`, takes its
place, so the traceback does not show the caller.

## Text

The string library works on bytes, and a character beyond ASCII has several.
Cut and count text by character with `utf8`:

```lua
local title = "Überblick: Künstliche Intelligenz"
return { utf8.len(title), utf8.sub(title, 1, 9), utf8.sub(title, -11) }
-- => [33, "Überblick", "Intelligenz"]
```

`utf8.sub` takes positions as `string.sub` does, negative ones from the end.
Leave the last position of `string.sub` out to mean the end of the text. With
`math.huge` there, the result is empty on a server with an Intel or AMD processor.
`utf8.len` returns `nil` and the position of the first wrong byte when the text
is not UTF-8. `utf8.charpattern` matches one character:

```lua
local letters = {}
for letter in ("Zoë"):gmatch(utf8.charpattern) do
    letters[#letters + 1] = letter
end
return letters
-- => ["Z", "o", "ë"]
```

A character is a code point here, so a letter with a separate accent counts as
two.

## Complete examples

### Context for a question

Find the documents closest to a question, add what they are linked to, and
return the best pieces for a language model:

```lua
-- params: {"question": "How are things connected?", "limit": 5}
local best = {}  -- document id -> the best score it was found with

local function add(doc, score)
    if not best[doc._id] or best[doc._id].score < score then
        best[doc._id] = { title = doc.title, content = doc.content or "", score = score }
    end
end

local hits = graph.similarity("documents", graph.embed(params.question), {
    threshold = 0.75,
    limit = 5
})
for _, hit in ipairs(hits) do
    add(hit.document, hit.score)
    local paths = graph.traverse(hit.document._id, { max_depth = 2, direction = "any" })
    for _, path in ipairs(paths) do
        add(path.vertices[#path.vertices], hit.score * path.score)
    end
end

local chunks = {}
for _, chunk in pairs(best) do chunks[#chunks + 1] = chunk end
table.sort(chunks, function(a, b) return a.score > b.score end)

local context = {}
for i = 1, math.min(params.limit, #chunks) do context[i] = chunks[i].title end
return context
-- => ["Graph theory", "Introduction to trees", "Rust programming"]
```

### The surroundings of a document as nodes and edges

```lua
-- params: {"seed": "documents/100", "depth": 2}
local nodes, edges, seen = {}, {}, {}

for _, path in ipairs(graph.traverse(params.seed, { max_depth = params.depth })) do
    for _, vertex in ipairs(path.vertices) do
        if not seen[vertex._id] then
            seen[vertex._id] = true
            nodes[#nodes + 1] = { id = vertex._id, title = vertex.title or vertex._key }
        end
    end
    for _, edge in ipairs(path.edges) do
        if not seen[edge._id] then
            seen[edge._id] = true
            edges[#edges + 1] = { from = edge._from, to = edge._to, type = edge.relation_type }
        end
    end
end

return { #nodes, edges }
-- => [3, [{"from": "documents/100", "to": "documents/200", "type": "cites"}, {"from": "documents/200", "to": "documents/300", "type": "related_to"}]]
```

### Create documents and link them, together or not at all

```lua
return graph.transaction(function()
    graph.create_document("documents", { _key = "rust", title = "Rust" })
    graph.create_document("documents", { _key = "memory", title = "Memory safety" })
    local edge = graph.upsert_edge("documents/rust", "documents/memory", "related_to", {
        confidence = 0.95
    })
    return edge.confidence
end)
-- => 0.95
```

## What a script cannot do

There is no way out of the sandbox: no files, no network, no other process, no
output but the result, and no code loaded while the script runs. These globals
of Lua do not exist: `collectgarbage`, `debug`, `dofile`, `ffi`, `gcinfo`, `io`,
`jit`, `load`, `loadfile`, `loadstring`, `module`, `newproxy`, `os`, `package`,
`print` and `require`.

```lua
os.execute("ls")
-- => error: attempt to index global 'os' (a nil value)
```

What there is: the libraries `string`, `table`, `math`, `bit` and `coroutine`
of LuaJIT (Lua 5.1), its basic functions such as `pairs`, `pcall` and
`tonumber`, and [`utf8`](#text). `math.random` starts from another seed in each
script. It is not made for secrets such as passwords or tokens.

A script is limited in its time, its memory, the instructions it runs and how
deeply its calls nest, and answers 422 `lua_limit_exceeded` when it reaches a
limit. What it wrote before stays. A transaction that is stopped before its end
writes nothing, and one that has ended stays. A write that is under way when the
time runs out is still finished and answered. The limits and their settings are
listed under
[What a script can consume](../architecture/lua.md#what-a-script-can-consume).

## All functions

| Function | Returns |
|---|---|
| `graph.get_document(collection, key)` | The document, or `nil` |
| `graph.find_documents(collection, options?)` | Documents in key order. Options: `limit`, `offset` |
| `graph.create_document(collection, doc)` ✎ | `{ collection, key, _id }` |
| `graph.update_document(collection, key, merge)` ✎ | The document with the fields merged into it |
| `graph.replace_document(collection, key, doc)` ✎ | The document as stored |
| `graph.delete_document(collection, key)` ✎ | Whether there was one |
| `graph.batch(operations)` ✎ | A result for each operation; all are made or none |
| `graph.transaction(work)` | What the function `work` returns |
| `graph.neighbors(vertex, options?)` | Edges in key order. Options: `direction`, `edge_collection`, `limit`, `after_key` |
| `graph.upsert_edge(from, to, relation_type, data?, options?)` ✎ | The edge. Option: `edge_collection` |
| `graph.traverse(vertex, options?)` | Paths `{ vertices, edges, depth, score }`. [Options](#traversal) |
| `graph.query(query, bind_vars?)` | The rows. A query that writes needs `documents:write` |
| `graph.text_search(collection, query, options?)` | Hits `{ document, score }`. Options: `fields`, `limit` |
| `graph.similarity(collection, vector, options?)` | Hits `{ document, score }`. Options: `threshold`, `limit`, `model_name`, `filter` |
| `graph.embed(text)` | The vector of a text |
| `graph.object(table?)` | The table, or a new one, marked as an object |
| `utf8.len(text)`, `utf8.sub(text, first, last?)` | Characters counted and cut |

✎ needs the scope `documents:write`.

| Value | |
|---|---|
| `params` | What the caller sent as `params` |
| `graph.null` | A JSON `null` |
| `graph.backend`, `graph.query_language` | `"native"` and `"cgql"` |
| `utf8.charpattern` | A pattern that matches one character |
