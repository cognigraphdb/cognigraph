use serde::{Deserialize, Serialize};

use super::FieldPredicate;

/// Options for vector similarity search
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VectorSearchOpts {
    /// Minimum similarity threshold (0.0 to 1.0). `None` disables
    /// threshold filtering entirely.
    #[serde(default = "default_threshold")]
    pub threshold: Option<f64>,

    /// Maximum number of results
    #[serde(default = "default_limit")]
    pub limit: usize,

    /// Exact, case-sensitive embedding model filter, applied before candidate
    /// truncation. `None` searches all models; an empty string matches only
    /// rows whose model name is the empty string.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,

    /// Comparisons that must all hold for a document, as a read returns it,
    /// to be searched at all: `limit` counts the nearest of those. Empty
    /// searches every document.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filter: Vec<FieldPredicate>,
}

fn default_threshold() -> Option<f64> {
    Some(0.7)
}
fn default_limit() -> usize {
    10
}

/// A search result with similarity score
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    /// The matching document
    pub document: serde_json::Value,
    /// Similarity score
    pub score: f64,
    /// How the result was discovered
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// A full-text search's hits and the evidence the search found for its query.
#[derive(Debug, Clone, Default)]
pub struct TextSearchResult {
    /// The hits, best first, as [`crate::GraphBackend::text_search`] returns them.
    pub hits: Vec<SearchHit>,
    /// The share, from 0 to 1, of the query's term weight whose terms occur
    /// in the searched fields of the collection. Each query term weighs its
    /// inverse document frequency, and a term no document holds weighs the
    /// most a term can, so a query whose distinctive words the collection
    /// does not use scores near 0. `None` when the backend does not measure
    /// it.
    pub term_coverage: Option<f64>,
}

/// An embedding record stored alongside documents
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Embedding {
    /// Reference to the parent document
    pub document_id: String,
    /// Embedding vector
    pub embedding: Vec<f64>,
    /// Vector dimension
    pub dimension: usize,
    /// Model used to generate this embedding
    pub model_name: String,
    /// Chunk index (for chunked documents)
    #[serde(default)]
    pub chunk_index: usize,
    /// The text chunk this embedding represents
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chunk_text: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- VectorSearchOpts ---

    #[test]
    fn vector_search_opts_serde_defaults() {
        let json = r#"{}"#;
        let opts: VectorSearchOpts = serde_json::from_str(json).unwrap();
        assert!((opts.threshold.unwrap() - 0.7).abs() < f64::EPSILON);
        assert_eq!(opts.limit, 10);
        assert!(opts.model_name.is_none());
        assert!(opts.filter.is_empty());
    }

    #[test]
    fn vector_search_opts_custom_values() {
        let json = r#"{"threshold": 0.9, "limit": 5, "model_name": "ada-002"}"#;
        let opts: VectorSearchOpts = serde_json::from_str(json).unwrap();
        assert!((opts.threshold.unwrap() - 0.9).abs() < f64::EPSILON);
        assert_eq!(opts.limit, 5);
        assert_eq!(opts.model_name.as_deref(), Some("ada-002"));
    }

    // --- SearchHit ---

    #[test]
    fn search_hit_construction() {
        let hit = SearchHit {
            document: serde_json::json!({"title": "test"}),
            score: 0.95,
            source: Some("vector".to_string()),
        };
        assert!((hit.score - 0.95).abs() < f64::EPSILON);
        assert_eq!(hit.source.as_deref(), Some("vector"));
    }

    #[test]
    fn search_hit_no_source() {
        let hit = SearchHit {
            document: serde_json::json!({}),
            score: 0.5,
            source: None,
        };
        assert!(hit.source.is_none());
    }
}
