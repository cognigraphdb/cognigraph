//! Edges and paths.

use cognigraph_core::{
    EdgeSource, MAX_TRAVERSAL_DEPTH, NamedEdges, TraversalOpts, UniqueVertices, named_edge_sources,
};
use mlua::prelude::*;

use super::{DEFAULT_EDGES, Graph, answer, object};
use crate::arguments::{Arguments, Options};
use crate::binding_limits as limits;
use crate::failure::Failed;
use crate::values;

/// `graph.neighbors(vertex, options)`: the edges of a vertex in key order.
/// Without a `limit` it returns every edge, and refuses a vertex with more
/// than one call returns.
pub(super) fn neighbors(graph: &Graph, call: &mut Arguments<'_>) -> Result<LuaValue, Failed> {
    let vertex = call.text("vertex")?;
    let mut options = call.options(&["direction", "edge_collection", "limit", "after_key"])?;
    let direction = options.direction("direction")?.unwrap_or_default();
    let collection = options.text("edge_collection")?;
    let collection = collection.unwrap_or_else(|| DEFAULT_EDGES.into());
    let after = options.text("after_key")?;
    let requested = options.limit()?;
    let fail = |error| Failed::binding(call.operation, error);
    let size = match requested {
        Some(_) => limits::rows(call.control, requested, 0, 0).map_err(fail)?,
        None => limits::all_edges_cap(call.control),
    };
    let store = graph.reader();
    let read = store.get_edges_page(&collection, &vertex, direction, after.as_deref(), size);
    let page = graph.read(call.operation, read)?;
    if requested.is_none() && page.has_more {
        return Err(fail(limits::too_many_edges(call.control, size)));
    }
    answer(call, &values::json(&page.edges)?)
}

/// `graph.traverse(vertex, options)`: the paths from a vertex.
pub(super) fn traverse(graph: &Graph, call: &mut Arguments<'_>) -> Result<LuaValue, Failed> {
    let vertex = call.text("vertex")?;
    let mut options = call.options(&[
        "edge_collection",
        "edge_collections",
        "direction",
        "max_depth",
        "min_depth",
        "min_confidence",
        "path_decay",
        "unique_vertices",
    ])?;
    let edges = edge_sources(&mut options)?;
    let depth = options.whole("max_depth", MAX_TRAVERSAL_DEPTH)?;
    let max_depth = depth.unwrap_or(3);
    let depth = options.whole("min_depth", MAX_TRAVERSAL_DEPTH)?;
    let min_depth = depth.unwrap_or(1);
    if min_depth > max_depth {
        return Err(options.wrong(format!(
            "`min_depth` is {min_depth} and `max_depth` is {max_depth}, so there is no path"
        )));
    }
    let opts = TraversalOpts {
        edges,
        max_depth,
        min_depth,
        min_confidence: options.number("min_confidence")?,
        path_decay: options.number("path_decay")?.unwrap_or(0.8),
        unique_vertices: options
            .one_of(
                "unique_vertices",
                &[
                    ("path", UniqueVertices::Path),
                    ("global", UniqueVertices::Global),
                ],
            )?
            .unwrap_or_default(),
    };
    let paths = graph.read(call.operation, graph.reader().traverse(&vertex, &opts))?;
    answer(call, &values::json(&paths)?)
}

/// The edge collections to follow: one by its name, or a list in which each
/// may have a direction of its own.
fn edge_sources(options: &mut Options<'_>) -> Result<Vec<EdgeSource>, Failed> {
    let one = options.text("edge_collection")?;
    let several = options.list::<NamedEdges>("edge_collections")?;
    let direction = options.direction("direction")?.unwrap_or_default();
    named_edge_sources(one, several, direction).map_err(|error| options.refused(error))
}

/// `graph.upsert_edge(from, to, relation_type, data?, options)`: the edge.
pub(super) fn upsert(graph: &Graph, call: &mut Arguments<'_>) -> Result<LuaValue, Failed> {
    graph.writing(call.operation)?;
    let (from, to) = (call.text("from")?, call.text("to")?);
    let relation = call.text("relation_type")?;
    let data = call.optional_object("data")?.unwrap_or_default();
    // Options in the place of the data would become a field of an edge in
    // another collection than the one they name.
    if data.contains_key("edge_collection") && call.is_empty() {
        return Err(Failed::misuse(format!(
            "{}: the options come after `data`: pass {{}} for an edge without data, or {{}} as \
             the options for an edge with a field `edge_collection`",
            call.operation
        )));
    }
    let mut options = call.options(&["edge_collection"])?;
    let collection = options.text("edge_collection")?;
    let collection = collection.unwrap_or_else(|| DEFAULT_EDGES.into());
    let edge = match graph.transaction() {
        Some(transaction) => {
            let write = transaction.upsert_edge(&collection, &from, &to, &relation, data);
            let write = graph.read(call.operation, write)?;
            graph.keep(call.operation, &transaction, write)?
        }
        None => {
            let backend = &graph.host.backend;
            let write = backend.upsert_edge(&collection, &from, &to, &relation, object(data));
            graph.write(call.operation, write)?
        }
    };
    answer(call, &edge)
}
