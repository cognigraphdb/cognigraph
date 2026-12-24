use std::collections::HashMap;
use std::sync::Arc;

use mlua::prelude::*;
use serde_json::Value;
use tokio::runtime::Handle;

use crate::binding_limits as limits;
use crate::{LuaExecutionControl, null, values};

use cognigraph_core::{Direction, EdgeSource, GraphBackend, TraversalOpts, VectorSearchOpts};

/// Registers graph primitives on the Lua `graph` global table.
///
/// Bridges the async `GraphBackend` into synchronous Lua functions
/// by using `Handle::block_on()` from the captured tokio runtime.
pub fn register_graph_bindings(
    lua: &Lua,
    backend: Arc<dyn GraphBackend>,
    handle: Handle,
) -> Result<(), mlua::Error> {
    register_graph_bindings_with_mode(lua, backend, handle, false)
}

/// `allow_writes` enables every mutation-capable binding. The caller must
/// derive it from an authenticated write scope; it is deliberately false by
/// default, including when authentication is disabled.
pub fn register_graph_bindings_with_mode(
    lua: &Lua,
    backend: Arc<dyn GraphBackend>,
    handle: Handle,
    allow_writes: bool,
) -> Result<(), mlua::Error> {
    register_graph_bindings_with_control(
        lua,
        backend,
        handle,
        allow_writes,
        LuaExecutionControl::default(),
    )
}

pub(crate) fn register_graph_bindings_with_control(
    lua: &Lua,
    backend: Arc<dyn GraphBackend>,
    handle: Handle,
    allow_writes: bool,
    control: LuaExecutionControl,
) -> Result<(), mlua::Error> {
    let graph = lua.create_table()?;

    // graph.backend -> the active Native store identity
    graph.set("backend", backend.backend_name())?;
    graph.set("query_language", backend.query_language().as_str())?;

    // graph.null -> a JSON null; graph.object(table?) -> an object, also empty
    graph.set("null", null::install(lua)?)?;
    graph.set("object", lua.create_function(values::mark_object)?)?;

    // graph.query(query_string, bind_vars) -> results
    {
        let backend = backend.clone();
        let handle = handle.clone();
        let control = control.clone();
        let cgql = backend.query_language() == cognigraph_core::QueryLanguage::Cgql;
        let query_fn =
            lua.create_function(move |lua, (query, bind_vars): (String, LuaValue)| {
                // A declared language cannot authorize opaque passthrough.
                require_access(cgql, "graph.query", "a backend with parsed CGQL support")?;
                let vars: HashMap<String, Value> = match &bind_vars {
                    LuaValue::Nil => HashMap::new(),
                    vars @ LuaValue::Table(_) => {
                        values::object_argument(lua, &control, "graph.query", "bind_vars", vars)?
                    }
                    other => {
                        return Err(values::not_a_table("graph.query: `bind_vars`", other));
                    }
                };
                let results = {
                    let mode = if allow_writes {
                        cognigraph_query::QueryMode::ReadWrite
                    } else {
                        cognigraph_query::QueryMode::ReadOnly
                    };
                    control
                        .block_on(
                            &handle,
                            cognigraph_query::parse_and_execute_backend_cancellable(
                                &query,
                                backend.as_ref(),
                                &vars,
                                mode,
                                control.query_budget()?,
                                control.query_cancellation(),
                            ),
                        )?
                        .map_err(|error| query_error("graph.query", error))?
                };
                values::to_lua(lua, &control, &Value::Array(results))
            })?;
        graph.set("query", query_fn)?;
    }

    // graph.get_document(collection, key) -> document or nil
    {
        let backend = backend.clone();
        let handle = handle.clone();
        let control = control.clone();
        let get_fn = lua.create_function(move |lua, (collection, key): (String, String)| {
            let doc = control
                .block_on(&handle, backend.get_document(&collection, &key))?
                .map_err(|error| backend_error("graph.get_document", error))?;
            match doc {
                Some(d) => values::to_lua(lua, &control, &d),
                None => Ok(LuaValue::Nil),
            }
        })?;
        graph.set("get_document", get_fn)?;
    }

    // graph.find_documents(collection, opts_table) -> documents
    // opts_table: { limit = 100, offset = 0 }; limit at most 1,000
    {
        let backend = backend.clone();
        let handle = handle.clone();
        let control = control.clone();
        let find_fn =
            lua.create_function(move |lua, (collection, opts): (String, Option<LuaTable>)| {
                let fail = |error| backend_error("graph.find_documents", error);
                let (limit, offset) = match &opts {
                    Some(t) => (t.get::<LuaValue>("limit")?, t.get::<LuaValue>("offset")?),
                    None => (LuaValue::Nil, LuaValue::Nil),
                };
                let offset = limits::offset(offset).map_err(fail)?;
                let requested = limits::requested(limit).map_err(fail)?;
                let limit =
                    limits::rows(&control, requested, offset.unwrap_or(0), 100).map_err(fail)?;
                let results = control
                    .block_on(
                        &handle,
                        backend.list_documents(&collection, Some(limit), offset),
                    )?
                    .map_err(|error| backend_error("graph.find_documents", error))?;
                values::to_lua(lua, &control, &Value::Array(results))
            })?;
        graph.set("find_documents", find_fn)?;
    }

    // graph.create_document(collection, doc_table) -> { collection, key }
    {
        let backend = backend.clone();
        let handle = handle.clone();
        let control = control.clone();
        let create_fn =
            lua.create_function(move |lua, (collection, doc): (String, LuaValue)| {
                require_access(allow_writes, "graph.create_document", "documents:write")?;
                let doc: Value =
                    values::object_argument(lua, &control, "graph.create_document", "doc", &doc)?;
                let id = control
                    .block_on(&handle, backend.create_document(&collection, doc))?
                    .map_err(|error| backend_error("graph.create_document", error))?;
                let result = lua.create_table()?;
                result.set("collection", id.collection.as_str())?;
                result.set("key", id.key.as_str())?;
                result.set("_id", id.full_id())?;
                Ok(LuaValue::Table(result))
            })?;
        graph.set("create_document", create_fn)?;
    }

    // graph.neighbors(vertex_id, direction?, collection?, limit?) -> edges
    // direction: "outbound" (default), "inbound", "any". Without a limit it
    // returns every edge, and refuses a vertex with more than the cap.
    {
        let backend = backend.clone();
        let handle = handle.clone();
        let control = control.clone();
        let neighbors_fn = lua.create_function(
            move |lua,
                  (vertex_id, direction, collection, limit): (
                String,
                Option<String>,
                Option<String>,
                LuaValue,
            )| {
                let fail = |error| backend_error("graph.neighbors", error);
                let dir = parse_direction(direction.as_deref())?;
                let col = collection.unwrap_or_else(|| "document_relations".into());
                let requested = limits::requested(limit).map_err(fail)?;
                let page_size = match requested {
                    Some(_) => limits::rows(&control, requested, 0, 0).map_err(fail)?,
                    None => limits::all_edges_cap(&control),
                };
                let page = control
                    .block_on(
                        &handle,
                        backend.get_edges_page(&col, &vertex_id, dir, None, page_size),
                    )?
                    .map_err(fail)?;
                if requested.is_none() && page.has_more {
                    return Err(fail(limits::too_many_edges(&control, page_size)));
                }
                values::to_lua(lua, &control, &values::json(&page.edges)?)
            },
        )?;
        graph.set("neighbors", neighbors_fn)?;
    }

    // graph.traverse(start_vertex, opts_table) -> paths
    // opts_table: { edge_collection, max_depth, min_depth, direction, min_confidence, path_decay }
    {
        let backend = backend.clone();
        let handle = handle.clone();
        let control = control.clone();
        let traverse_fn = lua.create_function(
            move |lua, (start_vertex, opts): (String, Option<LuaTable>)| {
                let opts_table = opts.as_ref();
                let edge_collection = opts_table
                    .and_then(|t| t.get::<String>("edge_collection").ok())
                    .unwrap_or_else(|| "document_relations".into());
                let direction = opts_table
                    .and_then(|t| t.get::<String>("direction").ok())
                    .map(|s| parse_direction(Some(&s)))
                    .transpose()?
                    .unwrap_or_default();
                let traversal_opts = TraversalOpts {
                    edges: vec![EdgeSource::new(edge_collection, direction)],
                    max_depth: opts_table
                        .and_then(|t| t.get::<u32>("max_depth").ok())
                        .unwrap_or(3),
                    min_depth: opts_table
                        .and_then(|t| t.get::<u32>("min_depth").ok())
                        .unwrap_or(1),
                    min_confidence: opts_table.and_then(|t| t.get::<f64>("min_confidence").ok()),
                    path_decay: opts_table
                        .and_then(|t| t.get::<f64>("path_decay").ok())
                        .unwrap_or(0.8),
                    unique_vertices: Default::default(),
                };
                cognigraph_core::check_traversal_depth(traversal_opts.max_depth)
                    .map_err(|error| backend_error("graph.traverse", error))?;
                let paths = control
                    .block_on(&handle, backend.traverse(&start_vertex, &traversal_opts))?
                    .map_err(|error| backend_error("graph.traverse", error))?;
                values::to_lua(lua, &control, &values::json(&paths)?)
            },
        )?;
        graph.set("traverse", traverse_fn)?;
    }

    // graph.upsert_edge(from, to, relation_type, data?) -> edge
    {
        let backend = backend.clone();
        let handle = handle.clone();
        let control = control.clone();
        let upsert_fn = lua.create_function(
            move |lua,
                  (from, to, relation_type, data, collection): (
                String,
                String,
                String,
                Option<LuaValue>,
                Option<String>,
            )| {
                require_access(allow_writes, "graph.upsert_edge", "documents:write")?;
                let col = collection.unwrap_or_else(|| "document_relations".into());
                let data: Value = match &data {
                    Some(data) => {
                        values::object_argument(lua, &control, "graph.upsert_edge", "data", data)?
                    }
                    None => serde_json::json!({}),
                };
                let edge = control
                    .block_on(
                        &handle,
                        backend.upsert_edge(&col, &from, &to, &relation_type, data),
                    )?
                    .map_err(|error| backend_error("graph.upsert_edge", error))?;
                values::to_lua(lua, &control, &edge)
            },
        )?;
        graph.set("upsert_edge", upsert_fn)?;
    }

    // graph.similarity(collection, vector, opts?) -> hits
    // opts: { threshold, limit, model_name }; limit 10 by default, at most 1,000
    {
        let backend = backend.clone();
        let handle = handle.clone();
        let control = control.clone();
        let similarity_fn = lua.create_function(
            move |lua, (collection, vector, opts): (String, LuaValue, Option<LuaTable>)| {
                let fail = |error| backend_error("graph.similarity", error);
                let vector: Vec<f64> =
                    values::list_argument(lua, &control, "graph.similarity", "vector", &vector)?;
                let opts_table = opts.as_ref();
                let requested = match opts_table {
                    Some(t) => limits::requested(t.get::<LuaValue>("limit")?).map_err(fail)?,
                    None => None,
                };
                let limit = limits::rows(&control, requested, 0, 10).map_err(fail)?;
                let search_opts = VectorSearchOpts {
                    threshold: Some(
                        opts_table
                            .and_then(|t| t.get::<f64>("threshold").ok())
                            .unwrap_or(0.7),
                    ),
                    limit,
                    model_name: opts_table.and_then(|t| t.get::<String>("model_name").ok()),
                    filter: Vec::new(),
                };
                let hits = control
                    .block_on(
                        &handle,
                        backend.vector_search(&collection, &vector, &search_opts),
                    )?
                    .map_err(|error| backend_error("graph.similarity", error))?;
                values::to_lua(lua, &control, &values::json(&hits)?)
            },
        )?;
        graph.set("similarity", similarity_fn)?;
    }

    // graph.delete_document(collection, key) -> boolean
    {
        let backend = backend.clone();
        let handle = handle.clone();
        let control = control.clone();
        let delete_fn = lua.create_function(move |_lua, (collection, key): (String, String)| {
            require_access(allow_writes, "graph.delete_document", "documents:write")?;
            let deleted = control
                .block_on(&handle, backend.delete_document(&collection, &key))?
                .map_err(|error| backend_error("graph.delete_document", error))?;
            Ok(deleted)
        })?;
        graph.set("delete_document", delete_fn)?;
    }

    // graph.update_document(collection, key, merge) -> updated document
    {
        let backend = backend.clone();
        let handle = handle.clone();
        let control = control.clone();
        let update_fn = lua.create_function(
            move |lua, (collection, key, merge): (String, String, LuaValue)| {
                require_access(allow_writes, "graph.update_document", "documents:write")?;
                let merge: Value = values::object_argument(
                    lua,
                    &control,
                    "graph.update_document",
                    "merge",
                    &merge,
                )?;
                let updated = control
                    .block_on(&handle, backend.update_document(&collection, &key, merge))?
                    .map_err(|error| backend_error("graph.update_document", error))?;
                values::to_lua(lua, &control, &updated)
            },
        )?;
        graph.set("update_document", update_fn)?;
    }

    // graph.replace_document(collection, key, doc) -> replaced document
    {
        let backend = backend.clone();
        let handle = handle.clone();
        let control = control.clone();
        let replace_fn = lua.create_function(
            move |lua, (collection, key, doc): (String, String, LuaValue)| {
                require_access(allow_writes, "graph.replace_document", "documents:write")?;
                let doc: Value =
                    values::object_argument(lua, &control, "graph.replace_document", "doc", &doc)?;
                let replaced = control
                    .block_on(&handle, backend.replace_document(&collection, &key, doc))?
                    .map_err(|error| backend_error("graph.replace_document", error))?;
                values::to_lua(lua, &control, &replaced)
            },
        )?;
        graph.set("replace_document", replace_fn)?;
    }

    // graph.text_search(collection, query, fields?, limit?) -> hits (BM25);
    // limit 10 by default, at most 1,000
    {
        let backend = backend.clone();
        let handle = handle.clone();
        let control = control.clone();
        let text_fn = lua.create_function(
            move |lua, (collection, query, fields, limit): (String, String, LuaValue, LuaValue)| {
                let fail = |error| backend_error("graph.text_search", error);
                let requested = limits::requested(limit).map_err(fail)?;
                let limit = limits::rows(&control, requested, 0, 10).map_err(fail)?;
                let fields: Vec<String> = match &fields {
                    LuaValue::Nil => vec!["title".to_string(), "content".to_string()],
                    fields => {
                        values::list_argument(lua, &control, "graph.text_search", "fields", fields)?
                    }
                };
                let hits = control
                    .block_on(
                        &handle,
                        backend.text_search(&collection, &query, &fields, limit),
                    )?
                    .map_err(|error| backend_error("graph.text_search", error))?;
                values::to_lua(lua, &control, &values::json(&hits)?)
            },
        )?;
        graph.set("text_search", text_fn)?;
    }

    // graph.batch(ops) -> results; atomic on backends that support it
    // (ops use the same shape as POST /batch: {op=..., collection=..., ...})
    {
        let backend = backend.clone();
        let handle = handle.clone();
        let control = control.clone();
        let batch_fn = lua.create_function(move |lua, ops: LuaValue| {
            require_access(allow_writes, "graph.batch", "documents:write")?;
            let ops: Vec<cognigraph_core::BatchOp> = values::batch_argument(lua, &control, &ops)?;
            let results = control
                .block_on(&handle, backend.execute_batch(ops))?
                .map_err(|error| backend_error("graph.batch", error))?;
            values::to_lua(lua, &control, &Value::Array(results))
        })?;
        graph.set("batch", batch_fn)?;
    }

    lua.globals().set("graph", graph)?;
    Ok(())
}

fn require_access(allowed: bool, operation: &str, required_scope: &str) -> Result<(), mlua::Error> {
    if allowed {
        Ok(())
    } else {
        Err(mlua::Error::external(crate::WriteAccessDenied::new(
            operation,
            required_scope,
        )))
    }
}

fn backend_error(operation: &str, error: cognigraph_core::CogniGraphError) -> mlua::Error {
    match error {
        cognigraph_core::CogniGraphError::Forbidden(message) => {
            mlua::Error::external(crate::ForbiddenBackendAccess::new(operation, message))
        }
        cognigraph_core::CogniGraphError::ConnectionError(message) => mlua::Error::external(
            cognigraph_core::CogniGraphError::ConnectionError(format!("{operation}: {message}")),
        ),
        other => mlua::Error::external(crate::failure::BindingFailure::new(operation, other)),
    }
}

fn query_error(operation: &str, error: cognigraph_query::ExecutionError) -> mlua::Error {
    match error {
        cognigraph_query::ExecutionError::Forbidden(message) => {
            mlua::Error::external(crate::ForbiddenBackendAccess::new(operation, message))
        }
        cognigraph_query::ExecutionError::Connection(message) => backend_error(
            operation,
            cognigraph_core::CogniGraphError::ConnectionError(message),
        ),
        other => mlua::Error::external(crate::failure::QueryFailure::new(operation, other)),
    }
}

fn parse_direction(s: Option<&str>) -> Result<Direction, mlua::Error> {
    match s {
        None | Some("outbound") => Ok(Direction::Outbound),
        Some("inbound") => Ok(Direction::Inbound),
        Some("any") => Ok(Direction::Any),
        Some(other) => Err(mlua::Error::external(format!(
            "invalid direction `{other}` (expected outbound, inbound, or any)"
        ))),
    }
}
