use serde::{Deserialize, Serialize};

use super::{EdgeSource, PathTarget};

/// Direction for edge traversal
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    #[default]
    Outbound,
    Inbound,
    Any,
}

impl std::fmt::Display for Direction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Direction::Outbound => write!(f, "outbound"),
            Direction::Inbound => write!(f, "inbound"),
            Direction::Any => write!(f, "any"),
        }
    }
}

/// "collection `notes` is a document collection, not an edge collection":
/// the types in the catalog's words.
pub fn type_mismatch(name: &str, actual: CollectionType, wanted: CollectionType) -> String {
    let with_article = |kind: CollectionType| match kind {
        CollectionType::Edge => "an edge",
        CollectionType::Document => "a document",
    };
    format!(
        "collection `{name}` is {} collection, not {} collection",
        with_article(actual),
        with_article(wanted)
    )
}

/// Collection type
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CollectionType {
    /// Regular document collection
    Document,
    /// Edge collection for relationships
    Edge,
}

impl CollectionType {
    /// Lowercase wire name, matching the snapshot format ("document"/"edge").
    pub fn as_str(&self) -> &'static str {
        match self {
            CollectionType::Document => "document",
            CollectionType::Edge => "edge",
        }
    }
}

/// One entry of a backend's collection catalog (`list_collections`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionInfo {
    pub name: String,
    /// "document" or "edge" — the snapshot format's lowercase names.
    pub collection_type: String,
    /// Number of stored documents/edges.
    pub count: u64,
}

/// Query language accepted by a backend's raw query entry point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueryLanguage {
    /// CogniGraph Query Language.
    Cgql,
    /// Backend-native query language not represented by a first-class variant.
    BackendNative(String),
}

impl QueryLanguage {
    pub fn as_str(&self) -> &str {
        match self {
            QueryLanguage::Cgql => "cgql",
            QueryLanguage::BackendNative(name) => name.as_str(),
        }
    }
}

/// Deepest traversal the typed entry points accept: the HTTP traversal and
/// graph-augmented routes and the Lua binding. CGQL validates its own depth
/// with the same default.
pub const MAX_TRAVERSAL_DEPTH: u32 = 10;

/// Largest number of paths one traversal may expand before the backend stops
/// with a validation error.
///
/// A traversal enumerates every simple path and copies the vertex and edge
/// documents along each one, so the cost grows with the number of paths, not
/// with the depth alone. On a complete graph of ten documents, depth 6 is
/// about 80,000 paths and 2 GiB of memory. The budget is what keeps a dense
/// graph from exhausting the process whatever depth is asked for.
pub const MAX_TRAVERSAL_PATHS: usize = 10_000;

/// Largest number of bytes of vertex and edge documents one traversal may
/// return, counted as their JSON text once per path they appear on.
///
/// The path budget alone does not bound a traversal's size: every path
/// carries its whole vertex and edge prefix, so the same number of paths
/// costs far more when the documents are large, for example when vertices
/// carry embeddings. Every path is serialized in full in an HTTP response,
/// so this is also the bound on that response's documents.
pub const MAX_TRAVERSAL_BYTES: usize = 64 << 20;

/// Length of the JSON text of `value`, without building the text. Traversal
/// byte budgets count documents with it.
pub fn json_text_len(value: &serde_json::Value) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    let _ = serde_json::to_writer(&mut count, value);
    count.0
}

/// The error a backend returns when a traversal returns more document bytes
/// than [`MAX_TRAVERSAL_BYTES`].
pub fn traversal_bytes_exceeded(
    start_vertex: &str,
    opts: &TraversalOpts,
) -> crate::CogniGraphError {
    crate::CogniGraphError::ValidationError(format!(
        "traversal from `{start_vertex}` returns more than {} MiB of documents along its paths; {}",
        MAX_TRAVERSAL_BYTES >> 20,
        ways_to_shrink(opts)
    ))
}

/// The error a backend returns when a traversal runs past its path budget.
pub fn traversal_budget_exceeded(
    start_vertex: &str,
    opts: &TraversalOpts,
) -> crate::CogniGraphError {
    crate::CogniGraphError::ValidationError(format!(
        "traversal from `{start_vertex}` expands more than {MAX_TRAVERSAL_PATHS} paths; {}",
        ways_to_shrink(opts)
    ))
}

/// What the caller of this traversal can still change to make it smaller.
fn ways_to_shrink(opts: &TraversalOpts) -> String {
    let mut ways = ways_to_follow_less(opts);
    ways.push(match opts.min_confidence {
        Some(_) => "raise the minimum confidence",
        None => "set a minimum confidence",
    });
    if opts.unique_vertices == UniqueVertices::Path && opts.target.is_none() {
        ways.push(
            "return each vertex once, with `unique_vertices` set to \"global\" or in CGQL with \
             `OPTIONS { uniqueVertices: \"global\" }`",
        );
    }
    one_of(ways)
}

/// What the caller can change so that fewer edges are followed.
pub(super) fn ways_to_follow_less(opts: &TraversalOpts) -> Vec<&'static str> {
    let mut ways = Vec::new();
    if opts.target.as_ref().is_some_and(|target| target.k > 1) {
        ways.push("ask for fewer paths");
    }
    if opts.max_depth > 1 {
        ways.push("lower the depth");
    }
    if opts.edges.len() > 1 {
        ways.push("follow fewer edge collections");
    }
    if opts.edges.iter().any(|e| e.direction == Direction::Any) {
        ways.push("follow one direction");
    }
    ways
}

/// The ways as a sentence.
pub(super) fn one_of(mut ways: Vec<&str>) -> String {
    let last = ways.pop().unwrap_or_default();
    if ways.is_empty() {
        last.to_string()
    } else {
        format!("{} or {last}", ways.join(", "))
    }
}

/// Refuse a traversal depth above [`MAX_TRAVERSAL_DEPTH`] at a typed entry point.
pub fn check_traversal_depth(max_depth: u32) -> crate::Result<()> {
    if max_depth > MAX_TRAVERSAL_DEPTH {
        return Err(crate::CogniGraphError::ValidationError(format!(
            "`max_depth` is {max_depth}; the maximum is {MAX_TRAVERSAL_DEPTH}"
        )));
    }
    Ok(())
}

/// Refuse depths that a typed entry point cannot answer: one above
/// [`MAX_TRAVERSAL_DEPTH`], or a shortest path longer than the longest.
pub fn check_traversal_depths(min_depth: u32, max_depth: u32) -> crate::Result<()> {
    check_traversal_depth(max_depth)?;
    if min_depth > max_depth {
        return Err(crate::CogniGraphError::ValidationError(format!(
            "`min_depth` is {min_depth} and `max_depth` is {max_depth}, so there is no path"
        )));
    }
    Ok(())
}

/// How often a traversal may return a vertex.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UniqueVertices {
    /// Once per path that reaches it: every simple path is returned.
    #[default]
    Path,
    /// Once: by the path with the fewest edges and, of those, the highest
    /// product of edge confidences; the first one found when they are equal.
    /// Vertices are expanded in the order they were reached, and at each the
    /// edge collections in the order listed, the edges of each in key order,
    /// outbound before inbound, so a kept path always continues the kept path
    /// of the vertex before it. The start is reached at depth zero, and a
    /// vertex nearer than `min_depth` is not returned. Each vertex is expanded
    /// once, so the cost follows the edges and not the paths.
    Global,
}

/// Options for graph traversal
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraversalOpts {
    /// Maximum traversal depth
    #[serde(default = "default_max_depth")]
    pub max_depth: u32,

    /// Minimum traversal depth
    #[serde(default = "default_min_depth")]
    pub min_depth: u32,

    /// The edge collections to follow, each listed once. A path may change
    /// from one to another at any vertex, and every limit holds for the
    /// traversal as a whole. At each vertex they are followed in this order.
    pub edges: Vec<EdgeSource>,

    /// Inclusive minimum confidence for every edge in a path. A failing edge
    /// excludes that path and all extensions, including before `min_depth`.
    /// Missing, null, and nonnumeric confidence count as 1.0. Depth zero is
    /// unaffected because it has no edges. This does not filter path scores.
    #[serde(default)]
    pub min_confidence: Option<f64>,

    /// Per-hop score decay factor. The path score is the product of edge
    /// confidences multiplied by this factor once per traversed edge.
    #[serde(default = "default_path_decay")]
    pub path_decay: f64,

    /// Whether a vertex is returned for every path to it or once.
    #[serde(default)]
    pub unique_vertices: UniqueVertices,

    /// With a target the traversal returns the best paths to it, as many as
    /// it asks for, or nothing when there is none within the depths.
    /// `unique_vertices` then says nothing.
    #[serde(default)]
    pub target: Option<PathTarget>,
}

fn default_max_depth() -> u32 {
    3
}
fn default_min_depth() -> u32 {
    1
}
fn default_path_decay() -> f64 {
    0.8
}

/// A path discovered during graph traversal
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraversalPath {
    /// Vertices along the path. A document on several paths of one
    /// traversal is one shared value.
    pub vertices: Vec<std::sync::Arc<serde_json::Value>>,
    /// Edges along the path, shared the same way.
    pub edges: Vec<std::sync::Arc<serde_json::Value>>,
    /// Path length (number of edges)
    pub depth: usize,
    /// `product(edge confidence, default 1.0) * path_decay.pow(depth)`.
    pub score: f64,
}

/// One page of a vertex's edges in `_key` order, from
/// [`GraphBackend::get_edges_page`](crate::GraphBackend::get_edges_page).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EdgePage {
    /// Whole stored edge documents, at most the page's limit.
    pub edges: Vec<serde_json::Value>,
    /// Whether edges remain after the last one in `edges`.
    pub has_more: bool,
}

impl EdgePage {
    /// The first `limit` edges of `ordered`, reading at most one more to
    /// learn whether any remain.
    pub fn take(ordered: impl IntoIterator<Item = serde_json::Value>, limit: usize) -> Self {
        let mut edges: Vec<_> = ordered.into_iter().take(limit.saturating_add(1)).collect();
        let has_more = edges.len() > limit;
        edges.truncate(limit);
        Self { edges, has_more }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- Direction ---

    #[test]
    fn direction_display() {
        assert_eq!(format!("{}", Direction::Outbound), "outbound");
        assert_eq!(format!("{}", Direction::Inbound), "inbound");
        assert_eq!(format!("{}", Direction::Any), "any");
    }

    #[test]
    fn direction_default_is_outbound() {
        assert_eq!(Direction::default(), Direction::Outbound);
    }

    #[test]
    fn direction_serde_roundtrip() {
        for dir in [Direction::Outbound, Direction::Inbound, Direction::Any] {
            let json = serde_json::to_string(&dir).unwrap();
            let back: Direction = serde_json::from_str(&json).unwrap();
            assert_eq!(dir, back);
        }
    }

    #[test]
    fn direction_serde_lowercase() {
        let json = serde_json::to_string(&Direction::Outbound).unwrap();
        assert_eq!(json, r#""outbound""#);
        let json = serde_json::to_string(&Direction::Inbound).unwrap();
        assert_eq!(json, r#""inbound""#);
        let json = serde_json::to_string(&Direction::Any).unwrap();
        assert_eq!(json, r#""any""#);
    }

    // --- TraversalOpts ---

    #[test]
    fn traversal_opts_serde_defaults() {
        let json = r#"{"edges": [{"collection": "links"}]}"#;
        let opts: TraversalOpts = serde_json::from_str(json).unwrap();
        assert_eq!(opts.max_depth, 3);
        assert_eq!(opts.min_depth, 1);
        assert!((opts.path_decay - 0.8).abs() < f64::EPSILON);
        assert_eq!(opts.edges, [EdgeSource::new("links", Direction::Outbound)]);
        assert!(opts.min_confidence.is_none());
    }

    // --- CollectionType ---

    #[test]
    fn collection_type_variants() {
        let doc = CollectionType::Document;
        let edge = CollectionType::Edge;
        assert_eq!(doc, CollectionType::Document);
        assert_eq!(edge, CollectionType::Edge);
        assert_ne!(doc, edge);
    }

    #[test]
    fn collection_type_serde_roundtrip() {
        for ct in [CollectionType::Document, CollectionType::Edge] {
            let json = serde_json::to_string(&ct).unwrap();
            let back: CollectionType = serde_json::from_str(&json).unwrap();
            assert_eq!(ct, back);
        }
    }
}
