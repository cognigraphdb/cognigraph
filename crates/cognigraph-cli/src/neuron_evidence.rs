//! The chunks a neuron's triggers match, for `neuron show`.
//!
//! Matching runs on the server, one bounded query per trigger, so what the
//! CLI receives depends on the number of triggers, not on the size of the
//! space: a few example chunks per trigger and a count of all of them.

use serde_json::{Value, json};

/// Example chunks shown per trigger; the review judge shows the same number.
pub const EXAMPLES_PER_TRIGGER: u64 = 3;

/// Case-insensitive substring match of one trigger over the space's chunks:
/// the first matching chunks in storage order, at most `@limit`, and the
/// number of all matching chunks.
pub const TRIGGER_QUERY: &str = "LET needle = LOWER(@trigger) \
LET examples = (FOR c IN chunks FILTER c.space_id == @space AND CONTAINS(LOWER(c.text), needle) \
LIMIT @limit RETURN { chunk: c._key, text: c.text }) \
LET total = (FOR c IN chunks FILTER c.space_id == @space AND CONTAINS(LOWER(c.text), needle) \
COLLECT WITH COUNT INTO n RETURN n) \
RETURN { examples: examples, total: FIRST(total) }";

/// Matches every trigger with `query`, which posts one CGQL request body
/// and returns the response (`{"results": [...]}`). Triggers that match no
/// chunk are listed apart.
pub fn trigger_evidence(
    space: &str,
    triggers: &[String],
    mut query: impl FnMut(&Value) -> Result<Value, String>,
) -> Result<Value, String> {
    let mut matches = Vec::new();
    let mut unmatched = Vec::new();
    for trigger in triggers {
        let response = query(&json!({
            "query": TRIGGER_QUERY,
            "bind_vars": { "space": space, "trigger": trigger, "limit": EXAMPLES_PER_TRIGGER },
        }))?;
        let row = &response["results"][0];
        let total = row["total"].as_u64().unwrap_or(0);
        let examples = row["examples"].as_array().cloned().unwrap_or_default();
        if total == 0 {
            unmatched.push(trigger.clone());
            continue;
        }
        let shown = examples.len() as u64;
        matches.push(json!({
            "trigger": trigger,
            "matching_chunks": total,
            "examples": examples,
            "not_shown": total.saturating_sub(shown),
        }));
    }
    Ok(json!({
        "evidence_matches": matches,
        "triggers_matching_no_chunk": unmatched,
    }))
}

#[cfg(test)]
#[path = "neuron_evidence_tests.rs"]
mod tests;
