//! What a full-text search accepts and how it reads its query: one rule for
//! the native index and for CGQL's in-memory engine.

use std::collections::HashSet;

use crate::error::{CogniGraphError, Result};

/// The native index's own field holding each document's place in key order.
pub const TEXT_KEY_RANK_FIELD: &str = "_key_rank";

/// Refuse field names a text index cannot hold: an empty name, one that
/// starts with `-`, one the index uses itself, and a name given twice.
pub fn validate_text_search_fields(fields: &[String]) -> Result<()> {
    let mut seen = HashSet::new();
    for field in fields {
        if field.is_empty() || field.starts_with('-') {
            return Err(CogniGraphError::ValidationError(format!(
                "text search field `{field}` must not be empty or start with `-`"
            )));
        }
        if field == "_key" || field == TEXT_KEY_RANK_FIELD || !seen.insert(field) {
            return Err(CogniGraphError::ValidationError(format!(
                "text search field `{field}` is reserved or duplicated"
            )));
        }
    }
    Ok(())
}

/// The query's terms: lower-cased runs of letters and digits, every
/// occurrence kept.
pub fn text_query_terms(query: &str) -> Vec<String> {
    query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}
