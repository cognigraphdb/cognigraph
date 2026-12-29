//! Edges and paths.

use cognigraph_core::{
    EdgeSource, MAX_SHORTEST_PATH_DEPTH, MAX_SHORTEST_PATHS, MAX_TRAVERSAL_DEPTH, NamedEdges,
    PreferredPath, TraversalOpts, UniqueVertices, check_traversal_opts, default_traversal_depth,
    named_edge_sources, path_target,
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

/// `graph.traverse(vertex, options)`: the paths from a vertex, or with a
/// `target_vertex` the shortest one to it, or the best `k`.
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
        "target_vertex",
        "prefer",
        "k",
    ])?;
    let edges = edge_sources(&mut options)?;
    let unique = options.one_of(
        "unique_vertices",
        &[
            ("path", UniqueVertices::Path),
            ("global", UniqueVertices::Global),
        ],
    )?;
    let prefer = options.one_of(
        "prefer",
        &[
            ("steps", PreferredPath::Steps),
            ("score", PreferredPath::Score),
        ],
    )?;
    let k = options.whole_within("k", 1..=MAX_SHORTEST_PATHS)?;
    let target = path_target(options.text("target_vertex")?, prefer, k, unique)
        .map_err(|error| options.refused(error))?;
    let deepest = match target {
        Some(_) => MAX_SHORTEST_PATH_DEPTH,
        None => MAX_TRAVERSAL_DEPTH,
    };
    let max_depth = options.whole("max_depth", deepest)?;
    let min_depth = options.whole("min_depth", deepest)?;
    let opts = TraversalOpts {
        edges,
        max_depth: max_depth.unwrap_or(default_traversal_depth(target.as_ref())),
        min_depth: min_depth.unwrap_or(1),
        min_confidence: options.number("min_confidence")?,
        path_decay: options.number("path_decay")?.unwrap_or(0.8),
        unique_vertices: unique.unwrap_or_default(),
        target,
    };
    check_traversal_opts(&opts).map_err(|error| options.refused(error))?;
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
