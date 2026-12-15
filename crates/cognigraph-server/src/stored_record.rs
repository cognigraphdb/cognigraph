//! Errors about a stored record that does not parse.

use cognigraph_core::CogniGraphError;

/// A stored record that does not parse is unreadable (503), naming its
/// collection and key.
pub(crate) fn unparseable(
    collection: &str,
    key: &str,
    error: serde_json::Error,
) -> CogniGraphError {
    CogniGraphError::UnreadableRecord(format!(
        "stored record `{collection}/{key}` does not parse: {}",
        shape_problem(&error)
    ))
}

/// What is wrong with the shape of a record, in the words of the parser but
/// without the value it quotes: this text is logged, and what a record holds
/// must not be. Names that belong to the record type are kept.
pub(crate) fn shape_problem(error: &serde_json::Error) -> String {
    let text = error.to_string();
    // The value comes before the expectation, so the last one is the parser's.
    let expected = text
        .rsplit_once(", expected ")
        .map(|(_, expected)| format!(", expected {expected}"))
        .unwrap_or_default();
    if ["missing field `", "duplicate field `", "invalid length "]
        .iter()
        .any(|kept| text.starts_with(kept))
    {
        return text;
    }
    for problem in ["invalid type", "invalid value"] {
        // `string "…"`, `integer \`…\``, `map`: the kind alone.
        if let Some(found) = text
            .strip_prefix(problem)
            .and_then(|t| t.strip_prefix(": "))
        {
            let kind = found.split(['`', '"', ',']).next().unwrap_or_default();
            return format!("{problem}: {}{expected}", kind.trim_end());
        }
    }
    for problem in ["unknown variant", "unknown field"] {
        if text.starts_with(problem) {
            return format!("{problem}{expected}");
        }
    }
    "it does not have the expected form".into()
}

#[cfg(test)]
#[path = "stored_record_tests.rs"]
mod tests;
