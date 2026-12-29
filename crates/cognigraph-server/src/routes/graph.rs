use axum::extract::{Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;

use cognigraph_core::{
    DEFAULT_EDGE_COLLECTION, Direction, NamedEdges, PreferredPath, TraversalOpts, UniqueVertices,
    named_edge_sources,
};

use crate::answer::Answer;
use crate::error::AppError;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/relationships", post(create_relationship))
        .route("/relationships", get(get_relationships))
        .route("/traverse", post(traverse))
}

#[derive(Deserialize)]
struct CreateRelationshipRequest {
    /// Edge collection name (defaults to "document_relations")
    #[serde(default = "default_edge_collection")]
    collection: String,
    from: String,
    to: String,
    relation_type: String,
    #[serde(default = "default_confidence")]
    confidence: f64,
    #[serde(default)]
    metadata: serde_json::Value,
}

fn default_edge_collection() -> String {
    DEFAULT_EDGE_COLLECTION.into()
}
fn default_confidence() -> f64 {
    1.0
}

async fn create_relationship(
    State(state): State<AppState>,
    Json(req): Json<CreateRelationshipRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    let mut data = if req.metadata.is_object() {
        req.metadata
    } else {
        serde_json::json!({})
    };
    data["confidence"] = serde_json::json!(req.confidence);

    let edge = state
        .backend
        .upsert_edge(
            &req.collection,
            &req.from,
            &req.to,
            &req.relation_type,
            data,
        )
        .await?;

    // Graph-augmented entries are keyed by their embeddings collection, not
    // by this edge collection or either endpoint collection.
    state.invalidate_search_results().await;

    Ok(Json(edge))
}

#[derive(Deserialize)]
struct RelationshipsQuery {
    /// Edge collection name
    #[serde(default = "default_edge_collection")]
    collection: String,
    /// Vertex ID to get relationships for
    vertex_id: String,
    /// Direction: outbound, inbound, any
    #[serde(default)]
    direction: Direction,
    /// Page size: at most [`MAX_RELATIONSHIPS_LIMIT`].
    #[serde(default = "default_relationships_limit")]
    limit: usize,
    /// Return the edges whose `_key` sorts after this one.
    #[serde(default)]
    after_key: Option<String>,
}

/// Edges per relationships page when the caller names no `limit`.
const DEFAULT_RELATIONSHIPS_LIMIT: usize = 100;

/// Largest relationships page, the same cap as the search routes.
const MAX_RELATIONSHIPS_LIMIT: usize = 1_000;

fn default_relationships_limit() -> usize {
    DEFAULT_RELATIONSHIPS_LIMIT
}

async fn get_relationships(
    State(state): State<AppState>,
    Query(q): Query<RelationshipsQuery>,
) -> Result<Json<serde_json::Value>, AppError> {
    check_relationships_limit(q.limit)?;
    let limit = q.limit;
    let backend = state.backend.clone();
    let page = crate::offload::off_runtime(move || async move {
        backend
            .get_edges_page(
                &q.collection,
                &q.vertex_id,
                q.direction,
                q.after_key.as_deref(),
                q.limit,
            )
            .await
    })
    .await?;

    let next_after_key = match page.edges.last() {
        Some(edge) if page.has_more => edge.get("_key").cloned().unwrap_or_default(),
        _ => serde_json::Value::Null,
    };
    Ok(Json(serde_json::json!({
        "count": page.edges.len(),
        "results": page.edges,
        "limit": limit,
        "has_more": page.has_more,
        "next_after_key": next_after_key,
    })))
}

/// Refuse a page that cannot hold an edge, or one above the cap.
fn check_relationships_limit(limit: usize) -> Result<(), AppError> {
    let message = if limit == 0 {
        "`limit` must be at least 1".to_string()
    } else if limit > MAX_RELATIONSHIPS_LIMIT {
        format!("`limit` is {limit}; the maximum is {MAX_RELATIONSHIPS_LIMIT}")
    } else {
        return Ok(());
    };
    Err(AppError(cognigraph_core::CogniGraphError::ValidationError(
        message,
    )))
}

#[derive(Deserialize)]
struct TraverseRequest {
    start_vertex: String,
    /// The one edge collection to follow (defaults to "document_relations").
    #[serde(default)]
    edge_collection: Option<String>,
    /// Several, in place of `edge_collection`: a path may change from one to
    /// another at any vertex.
    #[serde(default)]
    edge_collections: Option<Vec<NamedEdges>>,
    /// 3 when absent, and with a target the most there is.
    #[serde(default)]
    max_depth: Option<u32>,
    #[serde(default = "default_min_depth")]
    min_depth: u32,
    #[serde(default)]
    direction: Direction,
    #[serde(default)]
    min_confidence: Option<f64>,
    #[serde(default = "default_path_decay")]
    path_decay: f64,
    /// `path` (the default) returns every path, `global` each vertex once.
    #[serde(default)]
    unique_vertices: Option<UniqueVertices>,
    /// Return the shortest path to this vertex, or the best `k`.
    #[serde(default)]
    target_vertex: Option<String>,
    /// Which path to the target is the shortest: the one with the fewest
    /// `steps` (the default) or the one with the best `score`.
    #[serde(default)]
    prefer: Option<PreferredPath>,
    /// How many paths to the target to return, the best first: 1 when absent.
    #[serde(default)]
    k: Option<usize>,
}

fn default_min_depth() -> u32 {
    1
}
fn default_path_decay() -> f64 {
    0.8
}

async fn traverse(
    State(state): State<AppState>,
    Json(req): Json<TraverseRequest>,
) -> Result<Answer, AppError> {
    let target =
        cognigraph_core::path_target(req.target_vertex, req.prefer, req.k, req.unique_vertices)?;
    let default_depth = cognigraph_core::default_traversal_depth(target.as_ref());
    let opts = TraversalOpts {
        max_depth: req.max_depth.unwrap_or(default_depth),
        min_depth: req.min_depth,
        edges: named_edge_sources(req.edge_collection, req.edge_collections, req.direction)?,
        min_confidence: req.min_confidence,
        path_decay: req.path_decay,
        unique_vertices: req.unique_vertices.unwrap_or_default(),
        target,
    };
    cognigraph_core::check_traversal_opts(&opts)?;

    let backend = state.backend.clone();
    let start = req.start_vertex;
    let answer = crate::offload::off_runtime(move || async move {
        Answer::rows(backend.traverse(&start, &opts).await?)
    })
    .await?;
    Ok(answer)
}

#[cfg(test)]
#[path = "graph_traverse_tests.rs"]
mod traverse_tests;

#[cfg(test)]
#[path = "graph_defaults_tests.rs"]
mod defaults_tests;

#[cfg(all(test, feature = "enterprise"))]
#[path = "graph_tenant_tests.rs"]
mod tenant_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::AppError;
    use cognigraph_core::CogniGraphError;
    use cognigraph_native::NativeBackend;

    fn forbidden(err: AppError) {
        assert!(matches!(err.0, CogniGraphError::Forbidden(_)), "{err:?}");
    }

    fn relationship(collection: &str, from: &str) -> CreateRelationshipRequest {
        CreateRelationshipRequest {
            collection: collection.into(),
            from: from.into(),
            to: "notes/b".into(),
            relation_type: "LINKS".into(),
            confidence: 1.0,
            metadata: serde_json::json!({}),
        }
    }

    fn traversal(edge_collection: &str, start: &str) -> TraverseRequest {
        TraverseRequest {
            start_vertex: start.into(),
            edge_collection: Some(edge_collection.into()),
            edge_collections: None,
            max_depth: Some(2),
            min_depth: 1,
            direction: Direction::default(),
            min_confidence: None,
            path_decay: 0.8,
            unique_vertices: None,
            target_vertex: None,
            prefer: None,
            k: None,
        }
    }

    /// System collections must be untouchable both as edge collections and
    /// as edge/traversal endpoints (`_users/admin`) — an edge into `_users`
    /// would let a later traversal fetch the credential document.
    #[tokio::test]
    async fn system_collections_answer_forbidden() {
        let state = AppState::new(NativeBackend::new());

        forbidden(
            create_relationship(State(state.clone()), Json(relationship("_rels", "notes/a")))
                .await
                .unwrap_err(),
        );
        forbidden(
            create_relationship(
                State(state.clone()),
                Json(relationship("rels", "_users/admin")),
            )
            .await
            .unwrap_err(),
        );
        forbidden(
            get_relationships(
                State(state.clone()),
                Query(RelationshipsQuery {
                    collection: "_tokens".into(),
                    vertex_id: "notes/a".into(),
                    direction: Direction::default(),
                    limit: DEFAULT_RELATIONSHIPS_LIMIT,
                    after_key: None,
                }),
            )
            .await
            .unwrap_err(),
        );
        forbidden(
            get_relationships(
                State(state.clone()),
                Query(RelationshipsQuery {
                    collection: "rels".into(),
                    vertex_id: "_users/admin".into(),
                    direction: Direction::default(),
                    limit: DEFAULT_RELATIONSHIPS_LIMIT,
                    after_key: None,
                }),
            )
            .await
            .unwrap_err(),
        );
        forbidden(
            traverse(State(state.clone()), Json(traversal("_tokens", "notes/a")))
                .await
                .unwrap_err(),
        );
        forbidden(
            traverse(State(state), Json(traversal("rels", "_users/admin")))
                .await
                .unwrap_err(),
        );
    }
}

#[cfg(test)]
#[path = "graph_limit_tests.rs"]
mod limit_tests;

#[cfg(test)]
#[path = "graph_page_tests.rs"]
mod page_tests;
