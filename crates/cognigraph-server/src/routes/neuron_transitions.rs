//! The neuron review transition table and its append-only history.
//!
//! A neuron moves proposed → accepted or rejected, and accepted → retired.
//! Rejected and retired are final; a repeat of the current status is not a
//! transition. Every transition, by a reviewer or by the judge's automatic
//! lane, appends one entry to `review_history`; the `reviewed_by`,
//! `reviewed_at` and `review_note` fields describe the latest one only.

use cognigraph_construct::NeuronStatus;
use cognigraph_core::CogniGraphError;
use serde_json::{Value, json};

/// The stored field holding the transition entries, oldest first.
pub(crate) const HISTORY: &str = "review_history";

pub(crate) fn allowed(from: NeuronStatus, to: NeuronStatus) -> bool {
    use NeuronStatus::{Accepted, Proposed, Rejected, Retired};
    matches!(
        (from, to),
        (Proposed, Accepted) | (Proposed, Rejected) | (Accepted, Retired)
    )
}

fn name(status: NeuronStatus) -> &'static str {
    match status {
        NeuronStatus::Proposed => "proposed",
        NeuronStatus::Accepted => "accepted",
        NeuronStatus::Rejected => "rejected",
        NeuronStatus::Retired => "retired",
    }
}

/// The 409 for a move outside the table, naming the current status and the
/// one status the move is allowed from.
pub(crate) fn refusal(key: &str, from: NeuronStatus, to: NeuronStatus) -> CogniGraphError {
    let source = match to {
        NeuronStatus::Accepted | NeuronStatus::Rejected => "proposed",
        NeuronStatus::Retired => "accepted",
        NeuronStatus::Proposed => "no status (neurons are created proposed)",
    };
    CogniGraphError::DocumentConflict(format!(
        "neuron `{key}` is {}; it can become {} only from {source}",
        name(from),
        name(to)
    ))
}

/// The stored history with one more entry appended. A history field that is
/// not a list is refused rather than replaced.
pub(crate) fn appended(
    doc: &Value,
    by: &str,
    from: NeuronStatus,
    to: NeuronStatus,
    note: Option<&str>,
    at: u64,
) -> Result<Value, CogniGraphError> {
    let mut history = match doc.get(HISTORY) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(entries)) => entries.clone(),
        Some(_) => {
            return Err(CogniGraphError::ValidationError(format!(
                "stored neuron has a `{HISTORY}` that is not a list"
            )));
        }
    };
    let mut entry = json!({
        "sequence": history.len(),
        "by": by,
        "from": name(from),
        "to": name(to),
        "at": at,
    });
    if let Some(note) = note {
        entry["note"] = json!(note);
    }
    history.push(entry);
    Ok(Value::Array(history))
}
