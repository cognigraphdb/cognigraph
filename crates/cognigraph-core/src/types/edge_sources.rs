//! The edge collections a traversal follows, and how a caller names them.

use serde::{Deserialize, Serialize};

use super::Direction;

/// The edge collection of a call that names none.
pub const DEFAULT_EDGE_COLLECTION: &str = "document_relations";

/// An edge collection a traversal follows, and in which direction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeSource {
    pub collection: String,
    #[serde(default)]
    pub direction: Direction,
}

impl EdgeSource {
    pub fn new(collection: impl Into<String>, direction: Direction) -> Self {
        Self {
            collection: collection.into(),
            direction,
        }
    }
}

/// Refuse a traversal over no edge collection, and one that lists a
/// collection twice: its edges would be followed twice.
pub fn check_edge_sources(edges: &[EdgeSource]) -> crate::Result<()> {
    if edges.is_empty() {
        return Err(crate::CogniGraphError::ValidationError(
            "a traversal needs an edge collection".into(),
        ));
    }
    let mut seen = std::collections::HashSet::new();
    match edges.iter().find(|edges| !seen.insert(&edges.collection)) {
        Some(twice) => Err(crate::CogniGraphError::ValidationError(format!(
            "edge collection `{}` is listed more than once in a traversal",
            twice.collection
        ))),
        None => Ok(()),
    }
}

/// One item of `edge_collections`, over HTTP and in Lua: `"knows"`, or
/// `{ "edge_collection": "works_at", "direction": "inbound" }`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(
    untagged,
    expecting = "expected the name of an edge collection, or `edge_collection` and `direction` \
                 together"
)]
pub enum NamedEdges {
    Name(String),
    Directed(DirectedEdges),
}

/// An item of `edge_collections` that has a direction of its own.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectedEdges {
    pub edge_collection: String,
    #[serde(default)]
    pub direction: Option<Direction>,
}

impl NamedEdges {
    fn or(self, direction: Direction) -> EdgeSource {
        match self {
            Self::Name(name) => EdgeSource::new(name, direction),
            Self::Directed(one) => {
                EdgeSource::new(one.edge_collection, one.direction.unwrap_or(direction))
            }
        }
    }
}

/// The edge collections of a call: `edge_collection` names one,
/// `edge_collections` several, and [`DEFAULT_EDGE_COLLECTION`] is followed
/// without either. `direction` is for all that have none of their own.
pub fn named_edge_sources(
    edge_collection: Option<String>,
    edge_collections: Option<Vec<NamedEdges>>,
    direction: Direction,
) -> crate::Result<Vec<EdgeSource>> {
    let edges = match (edge_collection, edge_collections) {
        (Some(_), Some(_)) => {
            return Err(crate::CogniGraphError::ValidationError(
                "`edge_collection` and `edge_collections` cannot both be given: name them all in \
                 `edge_collections`"
                    .into(),
            ));
        }
        (one, None) => {
            let one = one.unwrap_or_else(|| DEFAULT_EDGE_COLLECTION.into());
            vec![EdgeSource::new(one, direction)]
        }
        (None, Some(several)) => several.into_iter().map(|one| one.or(direction)).collect(),
    };
    check_edge_sources(&edges)?;
    Ok(edges)
}

#[cfg(test)]
#[path = "edge_sources_tests.rs"]
mod tests;
