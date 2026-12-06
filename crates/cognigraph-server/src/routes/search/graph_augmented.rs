use axum::Json;
use axum::extract::State;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use cognigraph_cache::{CacheHit, CacheKey, SearchMode, cache_weight, normalize_query};
#[cfg(feature = "enterprise")]
use cognigraph_construct::{Neuron, rank_boosts};
use cognigraph_core::graph_ranking::{EdgeSelectOpts, GraphEdge, select_graph_edges};
use cognigraph_core::{CogniGraphError, Direction, TraversalOpts, VectorSearchOpts};

use crate::error::AppError;
use crate::state::AppState;

use super::{
    default_embeddings_collection, default_limit, default_threshold, embed_query_cached,
    require_embedder,
};

// ---------------------------------------------------------------------------
// Graph-augmented search (semantic + multi-hop graph expansion)
// ---------------------------------------------------------------------------

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct GraphAugmentedRequest {
    // Query text is separately normalized; every other field belongs to the
    // exact parameter identity, including optional values and future fields.
    #[serde(skip_serializing)]
    query: String,
    #[serde(default = "default_embeddings_collection")]
    collection: String,
    #[serde(default = "default_edge_collection")]
    edge_collection: String,
    #[serde(default = "default_threshold")]
    threshold: f64,
    #[serde(default = "default_seed_limit")]
    seed_limit: usize,
    #[serde(default = "default_limit")]
    limit: usize,
    #[serde(default = "default_max_depth")]
    max_depth: u32,
    #[serde(default)]
    direction: Direction,
    #[serde(default)]
    min_confidence: Option<f64>,
    #[serde(default = "default_path_decay")]
    path_decay: f64,
    /// Kept for clients that send it: neurons live only in the managed
    /// `neurons` collection, so any other name is refused. Accepted
    /// `relation_rank_hint` neurons reweight the graph-facts ranking;
    /// everything else is inert.
    #[cfg(feature = "enterprise")]
    #[serde(default = "default_neurons_collection")]
    neurons_collection: String,
    #[serde(default = "default_graph_facts_limit")]
    graph_facts_limit: usize,
    /// Keep each document's stored `embedding` field in the rows.
    #[serde(default)]
    include_embedding: bool,
}

impl GraphAugmentedRequest {
    fn cache_key(&self) -> cognigraph_core::Result<CacheKey> {
        Ok(CacheKey {
            collection: self.collection.clone(),
            search_mode: SearchMode::GraphAugmented,
            normalized_query: normalize_query(&self.query),
            params: serde_json::to_string(&("graph-augmented-v2", self))?,
        })
    }
}

fn default_edge_collection() -> String {
    "document_relations".into()
}
fn default_seed_limit() -> usize {
    5
}
fn default_max_depth() -> u32 {
    2
}
fn default_path_decay() -> f64 {
    0.8
}
/// The managed collection the neuron routes write; the only one rank
/// boosts are read from.
#[cfg(feature = "enterprise")]
const NEURONS_COLLECTION: &str = "neurons";

#[cfg(feature = "enterprise")]
fn default_neurons_collection() -> String {
    NEURONS_COLLECTION.into()
}
fn default_graph_facts_limit() -> usize {
    EdgeSelectOpts::default().limit
}

pub(super) async fn graph_augmented_search(
    State(state): State<AppState>,
    Json(req): Json<GraphAugmentedRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    super::check_limit("limit", req.limit, super::MAX_SEARCH_LIMIT)?;
    super::check_limit("seed_limit", req.seed_limit, super::MAX_SEARCH_LIMIT)?;
    super::check_limit(
        "graph_facts_limit",
        req.graph_facts_limit,
        super::MAX_GRAPH_FACTS_LIMIT,
    )?;
    cognigraph_core::check_traversal_depth(req.max_depth)?;
    #[cfg(feature = "enterprise")]
    if req.neurons_collection != NEURONS_COLLECTION {
        return Err(cognigraph_core::CogniGraphError::ValidationError(format!(
            "neurons_collection must be `{NEURONS_COLLECTION}`: neurons live only in the \
             managed `{NEURONS_COLLECTION}` collection"
        ))
        .into());
    }
    let embedder = require_embedder(&state)?;
    let cache = state.cache.as_deref();
    let result_generation = cache.map(cognigraph_cache::QueryCache::result_generation);

    let cache_key = req.cache_key()?;

    let query_vector = embed_query_cached(embedder, cache, &req.query).await?;

    // Strongly similar queries may use the cache-only fast path. Weaker hits
    // are retained as a weighted signal, but the graph is traversed afresh.
    let mut assisted_cache: Option<(CacheHit, f64)> = None;
    if let Some(c) = cache
        && let Some(cache_hit) = c.get_results(&cache_key, Some(&query_vector)).await
    {
        let config = c.config();

        let graph_facts = cache_hit
            .meta
            .clone()
            .unwrap_or_else(|| serde_json::json!([]));
        if cache_hit.similarity >= config.strong_threshold {
            let results: Vec<_> = cache_hit
                .results
                .iter()
                .map(|cached| cached.document.clone())
                .collect();
            return Ok(Json(serde_json::json!({
                "count": results.len(),
                "results": results,
                "cached": true,
                "cache_similarity": cache_hit.similarity,
                "graph_facts": graph_facts,
            })));
        }
        let weight = cache_weight(cache_hit.similarity, config.similarity_floor);
        assisted_cache = Some((cache_hit, weight));
    }

    // Full pipeline
    let opts = VectorSearchOpts {
        threshold: Some(req.threshold),
        limit: req.seed_limit,
        model_name: None,
    };

    let traversal_opts = TraversalOpts {
        max_depth: req.max_depth,
        min_depth: 1,
        direction: req.direction,
        edge_collection: req.edge_collection.clone(),
        min_confidence: req.min_confidence,
        path_decay: req.path_decay,
    };
    // The seed scan, the seed lookups and one traversal per seed run
    // together on the blocking pool.
    let (seed_count, all_results, fact_edges, seed_ids, seed_budget) = {
        let backend = state.backend.clone();
        let collection = req.collection.clone();
        let query_vector = query_vector.clone();
        crate::offload::off_runtime(move || async move {
            let seeds = backend
                .vector_search(&collection, &query_vector, &opts)
                .await?;

            let mut all_results: HashMap<String, serde_json::Value> = HashMap::new();
            let mut fact_edges: Vec<GraphEdge> = Vec::new();
            // Paths repeat their prefixes; the ranking keeps the first of
            // identical edges, so later copies are dropped here.
            let mut seen_edges: std::collections::HashSet<GraphEdge> =
                std::collections::HashSet::new();
            let mut seed_budget = super::graph_seeds::SeedBudget::default();
            let mut seed_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

            // Every seed is entered before any traversal, so a seed that another seed
            // also reaches keeps its own cosine score and `source: "semantic"`. Seeds
            // arrive best first; two chunks of one source keep the better score.
            let mut resolved_seeds: Vec<(String, f64)> = Vec::new();
            for hit in &seeds {
                let (Some(doc_id), document) = super::resolve_hit(&*backend, &hit.document).await
                else {
                    continue;
                };
                if doc_id.is_empty() || all_results.contains_key(&doc_id) {
                    continue;
                }
                all_results.insert(
                    doc_id.clone(),
                    serde_json::json!({
                        "document_id": doc_id,
                        "score": hit.score,
                        "source": "semantic",
                        "document": document,
                    }),
                );
                resolved_seeds.push((doc_id, hit.score));
            }

            for (doc_id, seed_score) in &resolved_seeds {
                seed_ids.insert(doc_id.clone());
                if !seed_budget.admits(doc_id) {
                    continue;
                }
                let paths = match backend.traverse(doc_id, &traversal_opts).await {
                    Ok(paths) => paths,
                    // No edge collection is an empty graph, not a failure.
                    Err(CogniGraphError::CollectionNotFound(_)) => continue,
                    Err(e) => {
                        tracing::warn!(
                            error = %e,
                            seed = %doc_id,
                            "graph augmentation traversal failed; seed kept without expansion"
                        );
                        seed_budget.failed(doc_id, &e);
                        continue;
                    }
                };
                if !seed_budget.charge(doc_id, &paths) {
                    continue;
                }
                for path in paths {
                    for edge in path
                        .edges
                        .iter()
                        .filter_map(|edge| GraphEdge::from_value(edge))
                    {
                        if seen_edges.insert(edge.clone()) {
                            fact_edges.push(edge);
                        }
                    }
                    // Traversal returns every path prefix from depth 1, so each reached
                    // vertex is the last vertex of a path of its own.
                    let Some(vertex) = path.vertices.last() else {
                        continue;
                    };
                    let vertex_id = vertex["_id"].as_str().unwrap_or_default().to_string();
                    if vertex_id.is_empty() {
                        continue;
                    }
                    merge_graph_hit(
                        &mut all_results,
                        vertex_id,
                        path.score * seed_score,
                        path.vertices.len() - 1,
                        vertex,
                    );
                }
            }

            Ok((seeds.len(), all_results, fact_edges, seed_ids, seed_budget))
        })
        .await?
    };

    let mut fresh_results: Vec<_> = all_results.into_values().collect();
    // Best score first; equal scores in document order, so the result does
    // not depend on map iteration order.
    fresh_results.sort_by(|a, b| {
        let sa = a["score"].as_f64().unwrap_or(0.0);
        let sb = b["score"].as_f64().unwrap_or(0.0);
        sb.total_cmp(&sa)
            .then_with(|| a["document_id"].as_str().cmp(&b["document_id"].as_str()))
    });
    let mut results = merge_assisted_results(
        &*state.backend,
        fresh_results,
        assisted_cache.as_ref(),
        req.limit,
    )
    .await;
    if !req.include_embedding {
        super::drop_row_embeddings(&mut results);
    }

    // Graph facts: the traversed edges ranked for a retrieval trace —
    // configured relations beat MENTIONS beat other low-signal, reweighted
    // by ACCEPTED relation_rank_hint neurons (see the /neurons routes;
    // proposed/rejected hints are inert).
    let (graph_facts, mut warnings) =
        ranked_graph_facts(&state, &req, &fact_edges, &seed_ids).await;
    warnings.extend(seed_budget.warning());

    // Store in cache — graph_facts ride along as entry meta so cached
    // responses keep the trace.
    if let (Some(c), Some(generation)) = (cache, result_generation) {
        let cache_hits: Vec<cognigraph_core::SearchHit> = results
            .iter()
            .map(|r| cognigraph_core::SearchHit {
                document: r.clone(),
                score: r["score"].as_f64().unwrap_or(0.0),
                source: Some("graph-augmented".into()),
            })
            .collect();
        c.put_results_if_generation(
            generation,
            &cache_key,
            Some(query_vector),
            cache_hits,
            Some(serde_json::json!(graph_facts.clone())),
        )
        .await;
    }

    let mut response = serde_json::json!({
        "results": results,
        "count": results.len(),
        "seeds": seed_count,
        "graph_facts": graph_facts,
    });
    if let Some((cache_hit, weight)) = assisted_cache {
        response["cached"] = serde_json::json!("assisted");
        response["cache_similarity"] = serde_json::json!(cache_hit.similarity);
        response["cache_weight"] = serde_json::json!((weight * 1000.0).round() / 1000.0);
    }
    // Warnings describe the live neuron state and are never cached: a
    // strong cache hit returns without them (documented in the HTTP guide).
    if !warnings.is_empty() {
        response["warnings"] = serde_json::json!(warnings);
    }
    Ok(Json(response))
}

/// Record a vertex reached through the graph. A semantic seed keeps its own
/// row; a vertex reached by several paths or seeds keeps the highest path
/// score and the smallest depth, whichever order the seeds were expanded in.
fn merge_graph_hit(
    results: &mut HashMap<String, serde_json::Value>,
    vertex_id: String,
    score: f64,
    depth: usize,
    vertex: &serde_json::Value,
) {
    use std::collections::hash_map::Entry;
    match results.entry(vertex_id) {
        Entry::Occupied(mut entry) => {
            let row = entry.get_mut();
            if row["source"] == "semantic" {
                return;
            }
            if score > row["score"].as_f64().unwrap_or(f64::NEG_INFINITY) {
                row["score"] = serde_json::json!(score);
            }
            if row["depth"]
                .as_u64()
                .is_none_or(|known| depth < known as usize)
            {
                row["depth"] = serde_json::json!(depth);
            }
        }
        Entry::Vacant(entry) => {
            let vertex_id = entry.key().clone();
            entry.insert(serde_json::json!({
                "document_id": vertex_id,
                "score": score,
                "source": "graph",
                "depth": depth,
                "document": vertex,
            }));
        }
    }
}

/// Fuse a weak cached ranking with the newly computed semantic+graph ranking.
/// Cached-only documents are re-fetched, and stale cached graph-fact metadata
/// is deliberately ignored: the caller has just traversed the live graph.
async fn merge_assisted_results(
    backend: &dyn cognigraph_core::GraphBackend,
    fresh: Vec<serde_json::Value>,
    assisted: Option<&(CacheHit, f64)>,
    limit: usize,
) -> Vec<serde_json::Value> {
    if limit == 0 {
        return Vec::new();
    }
    let Some((cache_hit, weight)) = assisted.filter(|(_, weight)| *weight > 0.0) else {
        return fresh.into_iter().take(limit).collect();
    };

    const RRF_K: f64 = 60.0;
    let mut fused: HashMap<String, (f64, Option<serde_json::Value>)> = HashMap::new();
    for (rank, row) in fresh.into_iter().enumerate() {
        if let Some(id) = super::row_doc_id(&row).map(str::to_string) {
            let score = 1.0 / (RRF_K + rank as f64 + 1.0);
            fused.insert(id, (score, Some(row)));
        }
    }
    for (rank, hit) in cache_hit.results.iter().enumerate() {
        if let Some(id) = super::row_doc_id(&hit.document) {
            let rank_decay = 1.0 / (1.0 + rank as f64 * 0.15);
            let score = (weight * rank_decay) / (RRF_K + rank as f64 + 1.0);
            fused.entry(id.to_string()).or_insert((0.0, None)).0 += score;
        }
    }

    let mut ranked: Vec<_> = fused.into_iter().collect();
    // Best fused score first; equal scores in document-id order, so the
    // answer does not depend on the map's iteration order.
    ranked.sort_by(|a, b| {
        b.1.0
            .partial_cmp(&a.1.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });

    let mut results = Vec::with_capacity(limit.min(ranked.len()));
    for (id, (score, fresh_row)) in ranked {
        let mut row = if let Some(row) = fresh_row {
            row
        } else {
            let document = if let Some((collection, key)) = id.split_once('/') {
                backend.get_document(collection, key).await.ok().flatten()
            } else {
                None
            };
            let Some(document) = document else {
                continue;
            };
            serde_json::json!({
                "document_id": id,
                "source": "cache-assisted",
                "document": document,
            })
        };
        row["score"] = serde_json::json!(score);
        results.push(row);
        if results.len() == limit {
            break;
        }
    }
    results
}

/// The ranked retrieval trace plus response warnings. Absent
/// collection or malformed neuron documents mean "no boosts, no warning",
/// never an error: ranking must not break search. Only accepted rank hints
/// are read, and nothing is read when there is neither a trace to rank nor
/// a warning to give.
async fn ranked_graph_facts(
    state: &AppState,
    req: &GraphAugmentedRequest,
    fact_edges: &[GraphEdge],
    seed_ids: &std::collections::HashSet<String>,
) -> (Vec<serde_json::Value>, Vec<serde_json::Value>) {
    #[cfg(not(feature = "enterprise"))]
    let (boosts, warnings) = {
        let _ = state;
        (HashMap::new(), Vec::new())
    };
    #[cfg(feature = "enterprise")]
    let (boosts, warnings) = if fact_edges.is_empty()
        && !super::graph_warnings::rank_hints_inert_on(&req.edge_collection)
    {
        (HashMap::new(), Vec::new())
    } else {
        let backend = state.backend.clone();
        let neurons =
            crate::offload::off_runtime(
                move || async move { Ok(accepted_rank_hints(&*backend).await) },
            )
            .await
            .unwrap_or_default();
        let warnings =
            super::graph_warnings::inert_rank_hint_warning(&neurons, &req.edge_collection)
                .into_iter()
                .collect();
        (rank_boosts(&neurons), warnings)
    };
    let opts = EdgeSelectOpts {
        limit: req.graph_facts_limit,
        ..EdgeSelectOpts::default()
    };
    let facts = select_graph_edges(fact_edges, seed_ids, &boosts, &opts)
        .into_iter()
        .map(|edge| {
            serde_json::json!({
                "source": edge.source,
                "relation": edge.relation,
                "target": edge.target,
                "evidence_chunk_id": edge.evidence_chunk_id,
                "fact": format!("{} --{}--> {}", edge.source, edge.relation, edge.target),
            })
        })
        .collect();
    (facts, warnings)
}

/// The accepted `relation_rank_hint` neurons, read with a filter so the
/// store hands back only those rows whatever else the collection holds.
#[cfg(feature = "enterprise")]
async fn accepted_rank_hints(backend: &dyn cognigraph_core::GraphBackend) -> Vec<Neuron> {
    use cognigraph_core::{FieldPredicate, PredicateOp};
    let equals = |field: &str, value: &str| FieldPredicate {
        path: vec![field.to_string()],
        op: PredicateOp::Eq,
        value: serde_json::json!(value),
    };
    let predicates = [
        equals("type", "relation_rank_hint"),
        equals("status", "accepted"),
    ];
    match backend
        .list_documents_filtered(NEURONS_COLLECTION, &predicates, None, None, None)
        .await
    {
        Ok(docs) => docs
            .into_iter()
            .filter_map(|doc| serde_json::from_value(doc).ok())
            .collect(),
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
#[path = "graph_cache_tests.rs"]
mod cache_tests;

#[cfg(all(test, feature = "enterprise"))]
#[path = "graph_neuron_read_tests.rs"]
mod neuron_read_tests;

#[cfg(test)]
#[path = "graph_augmented_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "graph_augmented_warning_tests.rs"]
mod warning_tests;

#[cfg(test)]
#[path = "graph_seed_tests.rs"]
mod seed_tests;

#[cfg(test)]
#[path = "graph_seed_budget_tests.rs"]
mod seed_budget_tests;

#[cfg(test)]
#[path = "graph_tie_tests.rs"]
mod tie_tests;
