//! Which stored occurrences of a chunk one construction run replaces.
//!
//! Rule ingestion and directed construction write into the same occurrence
//! collections. While a chunk's text is unchanged, a run replaces only the
//! facts its own construction owns and leaves the rest standing; when the text
//! changes, every occurrence of the chunk goes, because the stored evidence
//! spans index the old text.

use std::collections::{BTreeSet, HashSet};

use serde_json::{Value, json};

/// The mention field that names the constructions owning a mention. Absent
/// means rule ingestion alone (including every row written before ownership
/// was recorded), so rule-only rows keep their earlier shape.
pub(super) const MENTION_OWNERS: &str = "constructions";

const RULES: &str = "rules";
const DIRECTED: &str = "directed";

/// What a construction run owns among a chunk's stored facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConstructionScope {
    /// Rule grounding: every fact of the chunk not written by directed
    /// construction.
    Rules,
    /// Directed construction: its own facts whose relation is in `relations`
    /// (the run's taxonomy). Directed facts of other relations stay.
    Directed { relations: BTreeSet<String> },
}

impl ConstructionScope {
    /// The directed scope of a taxonomy's relation names.
    pub fn directed<I, S>(relations: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::Directed {
            relations: relations.into_iter().map(Into::into).collect(),
        }
    }

    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Rules => RULES,
            Self::Directed { .. } => DIRECTED,
        }
    }

    /// Whether this run replaces the stored fact `row`.
    pub(super) fn owns_fact(&self, row: &Value) -> bool {
        match self {
            Self::Rules => fact_owner(row) == RULES,
            Self::Directed { relations } => {
                fact_owner(row) == DIRECTED
                    && row
                        .get("relation_type")
                        .and_then(Value::as_str)
                        .is_some_and(|relation| relations.contains(relation))
            }
        }
    }
}

/// The construction that wrote a stored fact. Directed facts carry the
/// attribution `directed:<model>@directed-policy-<n>`; every other fact was
/// rule-grounded.
pub(super) fn fact_owner(row: &Value) -> &'static str {
    let directed = row
        .get("reviewed_by")
        .and_then(Value::as_str)
        .is_some_and(|by| by.starts_with("directed:") && by.contains("@directed-policy-"));
    if directed { DIRECTED } else { RULES }
}

/// The constructions owning a stored mention.
pub(super) fn mention_owners(row: &Value) -> BTreeSet<String> {
    match row.get(MENTION_OWNERS).and_then(Value::as_array) {
        Some(owners) => owners
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        None => BTreeSet::from([RULES.to_string()]),
    }
}

/// The entity key at one end (`_from` or `_to`) of a stored edge.
pub(super) fn entity_end<'a>(row: &'a Value, end: &str) -> Option<&'a str> {
    row.get(end)
        .and_then(Value::as_str)
        .and_then(|id| id.strip_prefix("entities/"))
}

/// Adds both entity ends of a stored fact to `endpoints`.
pub(super) fn add_endpoints(row: &Value, endpoints: &mut HashSet<String>) {
    for end in ["_from", "_to"] {
        if let Some(entity) = entity_end(row, end) {
            endpoints.insert(entity.to_string());
        }
    }
}

/// One mention occurrence row, owned by `owners` (non-empty).
pub(super) fn mention_doc(
    key: &str,
    chunk_key: &str,
    entity_key: &str,
    space_id: &str,
    chunk_id: &str,
    owners: &BTreeSet<String>,
) -> Value {
    let mut doc = json!({
        "_key": key,
        "_from": format!("chunks/{chunk_key}"),
        "_to": format!("entities/{entity_key}"),
        "relation_type": "MENTIONS",
        "space_id": space_id,
        "evidence_chunk_id": chunk_id,
        "construction_schema": "occurrence-v1",
    });
    if !(owners.len() == 1 && owners.contains(RULES))
        && let Some(fields) = doc.as_object_mut()
    {
        fields.insert(MENTION_OWNERS.into(), json!(owners));
    }
    doc
}
