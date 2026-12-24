# Lua Scripting Examples

CogniGraph exposes a sandboxed Lua runtime with graph primitives via the
`POST /api/lua/execute` endpoint.

All examples below can be run directly:

```bash
curl -X POST http://localhost:3000/api/lua/execute \
  -H 'Content-Type: application/json' \
  -d '{"script": "<lua code here>"}'
```

## Runtime identity

`graph.backend` is always `"native"` and `graph.query_language` is always
`"cgql"`; the storage mode (resident or paged documents, embedded or sidecar
vectors) does not change what a script sees. `graph.query()` runs parsed CGQL
and is read-only by default. With auth enabled, `documents:write` permits CGQL mutations and every
typed direct CRUD, edge, and batch primitive. All query text is parsed CGQL.
`script-runner` retains the
read-only scripting surface without an opaque-query side door. With auth
disabled, mutation paths remain disabled.

```lua
return {
    backend = graph.backend,
    query_language = graph.query_language
}
-- Returns: { backend = "native", query_language = "cgql" }.
```

All other `graph.*` functions expose document CRUD, edges, traversal, and
search operations:

- `graph.update_document(collection, key, merge)` — partial update (merge)
- `graph.replace_document(collection, key, doc)` — full swap
- `graph.text_search(collection, query, fields?, limit?)` — BM25 full-text
  (defaults: `{"title", "content"}`, limit 10)
- `graph.batch(ops)` — atomic multi-op writes, same op shape as
  `POST /api/batch`; on the native backend either every op applies or none
- Directions passed to `neighbors`/`traverse` must be exactly `outbound`,
  `inbound`, or `any` — typos are errors, not silent defaults
- Binding errors are prefixed with the operation name
  (`graph.text_search: …`) for debuggability
- `COGNIGRAPH_LUA_INSTRUCTION_LIMIT` overrides the per-script instruction
  budget (default 1,000,000; the sandbox disables the JIT so compiled loops
  cannot bypass the hook; accounting uses 1,000-instruction granularity)

---

## Lists, Objects and Null

A table with the keys 1 to n is a list, one with names is an object, and an
empty table is a list. Use `graph.object()` for an empty object:

```lua
return {
    results = {},             -- []
    filters = graph.object()  -- {}
}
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
    note = default(doc.note, "none"),     -- "none"
    likes = default(doc.likes, 0) + 1,    -- 1
    visits = default(doc.visits, 0) + 1   -- 4
}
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

---

## Document Operations

These examples use the configured graph backend.

### Create a document

```lua
return graph.create_document("documents", {
    title = "Introduction to Graph Theory",
    content = "Graph theory studies mathematical structures used to model pairwise relations.",
    category = "mathematics"
})
-- Returns: { collection = "documents", key = "12345", _id = "documents/12345" }
```

### Get a document by key

```lua
return graph.get_document("documents", "12345")
-- Returns the full document or nil if not found
```

### Find documents with pagination

```lua
return graph.find_documents("documents", {
    limit = 5,
    offset = 0
})
-- Returns an array of documents. limit is 100 by default and at most 1,000
```

### Delete a document

```lua
return graph.delete_document("documents", "12345")
-- Returns: true
```

---

## Edge / Relationship Operations

These examples use the configured graph backend.

### Create or update a relationship

```lua
-- Basic edge
graph.upsert_edge(
    "documents/100",
    "documents/200",
    "related_to"
)

-- With metadata and confidence
return graph.upsert_edge(
    "documents/100",
    "documents/200",
    "cites",
    { confidence = 0.92, source = "auto-extracted" }
)
-- Returns the full edge document
```

### Get neighbors (edges)

```lua
-- Outbound edges (default)
return graph.neighbors("documents/100")

-- Inbound edges
return graph.neighbors("documents/100", "inbound")

-- Both directions
return graph.neighbors("documents/100", "any")

-- Custom edge collection
return graph.neighbors("documents/100", "outbound", "custom_edges")

-- The first 50 edges in key order. Without a limit, a vertex with more than
-- 1,000 edges is refused; page through larger ones with graph.query
return graph.neighbors("documents/100", "outbound", "custom_edges", 50)
```

### Batch create relationships

```lua
local pairs = {
    { from = "documents/100", to = "documents/200", type = "related_to" },
    { from = "documents/100", to = "documents/300", type = "cites" },
    { from = "documents/200", to = "documents/300", type = "similar_to" },
}

local results = {}
for _, pair in ipairs(pairs) do
    local edge = graph.upsert_edge(pair.from, pair.to, pair.type, {
        confidence = 0.8,
        created_by = "lua_batch"
    })
    table.insert(results, edge._id)
end

return { created = #results, edge_ids = results }
```

---

## Graph Traversal

These examples work in every Native storage mode.

### Basic traversal

```lua
return graph.traverse("documents/100", {
    max_depth = 3,
    direction = "outbound"
})
-- Returns array of paths, each with vertices, edges, depth, and score
```

### Traversal with confidence filtering

```lua
return graph.traverse("documents/100", {
    max_depth = 2,
    min_depth = 1,
    direction = "any",
    min_confidence = 0.7,
    path_decay = 0.85,
    edge_collection = "document_relations"
})
```

### Find all documents within 2 hops

```lua
local paths = graph.traverse("documents/100", {
    max_depth = 2,
    direction = "outbound"
})

-- Collect unique document IDs from all paths
local seen = {}
local results = {}
for _, path in ipairs(paths) do
    for _, vertex in ipairs(path.vertices) do
        local id = vertex._id
        if not seen[id] then
            seen[id] = true
            table.insert(results, {
                id = id,
                title = vertex.title,
                depth = path.depth,
                score = path.score
            })
        end
    end
end

return results
```

---

## Vector Similarity Search

These examples work in every Native storage mode.

### Search by embedding vector

```lua
return graph.similarity("embeddings", {0.1, 0.2, 0.3, --[[ ... ]]}, {
    threshold = 0.5,
    limit = 10
})
```

### Fetch the documents behind similarity hits

Reads never return a stored vector: a read of a document that has one
carries only the `_vector` marker, such as `{"dimension": 3}`. A script
therefore cannot look up a document's vector and search with it; it searches
with a vector written into the script. To find documents similar to a stored
one, send its text as the `query` of `POST /api/search/semantic`, which
embeds it (an embedding provider is needed).

```lua
local hits = graph.similarity("embeddings", {0.1, 0.2, 0.3}, {
    threshold = 0.6,
    limit = 5
})

-- Fetch full documents for each hit
local results = {}
for _, hit in ipairs(hits) do
    local doc_id = hit.document.document_id
    if doc_id then
        local parts = {}
        for part in doc_id:gmatch("[^/]+") do
            table.insert(parts, part)
        end
        if #parts == 2 then
            local doc = graph.get_document(parts[1], parts[2])
            if doc then
                table.insert(results, {
                    title = doc.title,
                    score = hit.score,
                    document_id = doc_id
                })
            end
        end
    end
end

return results
```

---

## Parsed CGQL Queries

`graph.query()` parses CGQL with read/write permissions and execution limits.
Opaque query passthrough is unavailable, including to embedders.

### CGQL

```lua
return graph.query(
    "FOR d IN documents FILTER d.category == @cat SORT d.title ASC RETURN d",
    { cat = "mathematics" }
)
```

```lua
-- Grouping with aggregates and counts
return graph.query([[
    FOR d IN documents
    COLLECT category = d.category
    AGGREGATE avg_score = AVG(d.score)
    WITH COUNT INTO count
    SORT count DESC
    RETURN { category: category, avg_score: avg_score, count: count }
]], {})
```

```lua
-- LET bindings, functions, DISTINCT
return graph.query([[
    FOR d IN documents
    LET words = LENGTH(SPLIT(d.content, " "))
    FILTER words > 100
    RETURN DISTINCT d.category
]], {})
```

```lua
-- Mutations run only when the caller's role grants documents:write
-- (RBAC); read-only callers get a clear error.
return graph.query([[
    UPSERT { slug: @slug }
    INSERT { slug: @slug, hits: 1 }
    UPDATE { hits: 1 }
    IN pages
    RETURN NEW
]], { slug = "home" })
```

To change a value that other clients change too, compute it in the query. A
statement is computed again when its document has changed in the meantime; a
script that reads a document and writes the result back is not.

```lua
return graph.query([[
    FOR p IN pages FILTER p._key == @key
    UPDATE p._key WITH { hits: p.hits + 1 } IN pages
    RETURN NEW.hits
]], { key = "home" })
```

## Complex Workflows

These examples use Native graph primitives.

### Build a knowledge subgraph from a seed document

```lua
local seed = "documents/100"
local max_hops = 2

-- Traverse outbound to find related docs
local paths = graph.traverse(seed, {
    max_depth = max_hops,
    direction = "outbound",
    min_confidence = 0.5
})

-- Build a subgraph summary
local nodes = {}
local edges = {}
local seen_nodes = {}

for _, path in ipairs(paths) do
    for _, v in ipairs(path.vertices) do
        if not seen_nodes[v._id] then
            seen_nodes[v._id] = true
            table.insert(nodes, {
                id = v._id,
                title = v.title or v._key
            })
        end
    end
    for _, e in ipairs(path.edges) do
        table.insert(edges, {
            from = e._from,
            to = e._to,
            type = e.relation_type,
            confidence = e.confidence
        })
    end
end

return {
    seed = seed,
    node_count = #nodes,
    edge_count = #edges,
    nodes = nodes,
    edges = edges
}
```

### Document pipeline: create, link, and verify

```lua
-- Create two documents
local doc_a = graph.create_document("documents", {
    title = "Rust Programming",
    content = "Rust is a systems programming language focused on safety.",
    category = "programming"
})

local doc_b = graph.create_document("documents", {
    title = "Memory Safety",
    content = "Memory safety prevents bugs like buffer overflows and use-after-free.",
    category = "programming"
})

-- Link them
graph.upsert_edge(doc_a._id, doc_b._id, "related_to", {
    confidence = 0.95,
    source = "lua_script"
})

-- Verify the relationship exists
local edges = graph.neighbors(doc_a._id, "outbound")

return {
    doc_a = doc_a,
    doc_b = doc_b,
    relationships = #edges,
    backend = graph.backend
}
```

### Multi-hop context assembly for RAG

```lua
-- Given a seed document, collect context from nearby graph nodes
local seed_key = "100"
local seed = graph.get_document("documents", seed_key)
if not seed then
    return { error = "seed document not found" }
end

-- Traverse to find related content
local paths = graph.traverse("documents/" .. seed_key, {
    max_depth = 2,
    direction = "any",
    min_confidence = 0.6,
    path_decay = 0.8
})

-- Assemble context chunks sorted by score
local context = {}
local seen = {}

for _, path in ipairs(paths) do
    for _, v in ipairs(path.vertices) do
        if v._id and not seen[v._id] then
            seen[v._id] = true
            table.insert(context, {
                id = v._id,
                title = v.title or "",
                content = v.content or "",
                score = path.score
            })
        end
    end
end

-- Sort by score descending
table.sort(context, function(a, b) return a.score > b.score end)

-- Take top 5 context chunks
local top = {}
for i = 1, math.min(5, #context) do
    table.insert(top, context[i])
end

return {
    seed = { title = seed.title, key = seed_key },
    context_chunks = top,
    total_reachable = #context
}
```

---

## Sandbox Restrictions

The Lua runtime is sandboxed. The following are **not available**:

- `os` — no system calls
- `io` — no file I/O
- `debug` — no debug library
- `load`, `loadfile`, `dofile` — no dynamic code loading
- `package`, `require` — no module loading

Scripts are also subject to an instruction count limit (default: 1M instructions) to prevent infinite loops.

```lua
-- These will all fail:
os.execute("ls")           -- attempt to index global 'os' (a nil value)
io.open("/etc/passwd")     -- attempt to index global 'io' (a nil value)
require("socket")          -- attempt to call global 'require' (a nil value)
```

---

## Available Functions Reference

| Function | Description | Backend |
|----------|-------------|---------|
| `graph.backend` | Native backend identity (`"native"`) | All |
| `graph.query_language` | Query language (`"cgql"`) | All |
| `graph.null` | A JSON `null`, for reading, writing and binding | All |
| `graph.object(table?)` | Marks a table, or a new one, as an object also while it is empty | All |
| `graph.query(query, bind_vars)` | Execute parsed CGQL; mutations require `documents:write`. | Native/CGQL |
| `graph.get_document(collection, key)` | Fetch a single document | All |
| `graph.find_documents(collection, opts)` | List documents with limit (at most 1,000) and offset | All |
| `graph.create_document(collection, doc)` | Create a document (`documents:write`) | All |
| `graph.update_document(collection, key, merge)` | Partially update a document (`documents:write`) | All |
| `graph.replace_document(collection, key, doc)` | Replace a document (`documents:write`) | All |
| `graph.delete_document(collection, key)` | Delete a document (`documents:write`) | All |
| `graph.neighbors(vertex_id, direction?, collection?, limit?)` | Get adjacent edges (at most 1,000) | All |
| `graph.traverse(start_vertex, opts)` | Multi-hop graph traversal | All |
| `graph.upsert_edge(from, to, type, data?, collection?)` | Create or update an edge | All |
| `graph.similarity(collection, vector, opts)` | Vector similarity search | All |
| `graph.text_search(collection, query, fields?, limit?)` | Backend BM25 text search | Capability-dependent |
| `graph.batch(ops)` | Atomic multi-operation write batch | Capability-dependent |
