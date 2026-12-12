use serde::{Deserialize, Serialize};

/// One operation in an atomic batch (see `GraphBackend::execute_batch`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum BatchOp {
    Insert {
        collection: String,
        doc: serde_json::Value,
    },
    /// Partial update (merge), like `update_document`.
    Update {
        collection: String,
        key: String,
        merge: serde_json::Value,
    },
    Replace {
        collection: String,
        key: String,
        doc: serde_json::Value,
    },
    Delete {
        collection: String,
        key: String,
    },
    /// Insert `doc`, or merge it into the document with the same `_key`
    /// when one exists, decided inside the batch (earlier operations of the
    /// same batch count). Without `_key` it inserts under a generated key.
    Upsert {
        collection: String,
        doc: serde_json::Value,
    },
}

/// Index definition for a collection. Unique `persistent`/`hash`
/// definitions on document collections are enforced constraints;
/// non-unique definitions are recorded declarations only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexDef {
    /// Index type
    pub index_type: IndexType,
    /// Fields to index
    pub fields: Vec<String>,
    /// Whether the index is unique
    #[serde(default)]
    pub unique: bool,
    /// Whether the index is sparse
    #[serde(default)]
    pub sparse: bool,
    /// Optional index name
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl IndexDef {
    /// The name a backend stores the definition under and drops it by: its
    /// own name, else its fields joined by `_` and suffixed `_unique` for a
    /// unique definition or `_idx` for any other.
    pub fn resolved_name(&self) -> String {
        match &self.name {
            Some(name) => name.clone(),
            None if self.unique => format!("{}_unique", self.fields.join("_")),
            None => format!("{}_idx", self.fields.join("_")),
        }
    }
}

/// Supported index types
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IndexType {
    Persistent,
    Hash,
    Fulltext,
    Geo,
    Ttl,
    Inverted,
    Vector,
}

/// Refuse a collection name no document id can address or no persistent
/// store can hold: an empty name, one containing `/`, which separates a
/// document id's collection from its key, or one containing NUL, which a
/// persistent store uses to separate a collection from a key. Every path
/// that creates a collection applies it, in every storage mode, so a store
/// held in memory accepts only names a persistent store can restore.
pub fn validate_collection_name(name: &str) -> crate::Result<()> {
    if name.is_empty() || name.contains('/') || name.contains('\0') {
        return Err(crate::CogniGraphError::ValidationError(
            "collection names must be non-empty and must not contain `/` or NUL".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- IndexType ---

    #[test]
    fn index_type_serde_lowercase() {
        let json = serde_json::to_string(&IndexType::Persistent).unwrap();
        assert_eq!(json, r#""persistent""#);

        let json = serde_json::to_string(&IndexType::Vector).unwrap();
        assert_eq!(json, r#""vector""#);

        let json = serde_json::to_string(&IndexType::Fulltext).unwrap();
        assert_eq!(json, r#""fulltext""#);
    }

    #[test]
    fn index_type_deserialize_lowercase() {
        let t: IndexType = serde_json::from_str(r#""hash""#).unwrap();
        assert!(matches!(t, IndexType::Hash));

        let t: IndexType = serde_json::from_str(r#""geo""#).unwrap();
        assert!(matches!(t, IndexType::Geo));

        let t: IndexType = serde_json::from_str(r#""ttl""#).unwrap();
        assert!(matches!(t, IndexType::Ttl));

        let t: IndexType = serde_json::from_str(r#""inverted""#).unwrap();
        assert!(matches!(t, IndexType::Inverted));
    }
}
