//! Reads of stored neurons and chunks for the neuron and review routes.
//!
//! A failed read is an error, and so is a stored row that does not parse: an
//! empty or partial corpus would turn into confident wrong answers (every
//! blocker inert, every proposal unsupported) returned with status 200. Only
//! a collection that does not exist yet reads as empty.

use cognigraph_construct::{Chunk, Neuron};
use cognigraph_core::{CogniGraphError, FieldPredicate, GraphBackend, PredicateOp};
use serde_json::{Value, json};

use crate::error::AppError;

/// The rows of `collection` matching `predicates`, or none when the
/// collection does not exist yet.
pub(crate) async fn list_or_empty(
    backend: &dyn GraphBackend,
    collection: &str,
    predicates: &[FieldPredicate],
    limit: Option<usize>,
    offset: Option<usize>,
) -> Result<Vec<Value>, AppError> {
    match backend
        .list_documents_filtered(collection, predicates, None, limit, offset)
        .await
    {
        Ok(rows) => Ok(rows),
        Err(CogniGraphError::CollectionNotFound(name)) if name == collection => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

/// Every chunk of a space. A chunk without a key or text is refused: the
/// corpus would be partial.
pub(crate) async fn space_chunks(
    backend: &dyn GraphBackend,
    space_id: &str,
) -> Result<Vec<Chunk>, AppError> {
    let predicate = FieldPredicate {
        path: vec!["space_id".into()],
        op: PredicateOp::Eq,
        value: json!(space_id),
    };
    list_or_empty(backend, "chunks", &[predicate], None, None)
        .await?
        .into_iter()
        .map(|doc| {
            let key = doc.get("_key").and_then(Value::as_str);
            let text = doc.get("text").and_then(Value::as_str);
            match (key, text) {
                (Some(key), Some(text)) => Ok(Chunk {
                    id: key.to_string(),
                    title: doc
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    text: text.to_string(),
                }),
                _ => Err(unreadable(format!(
                    "chunk `{}` has no key or no text",
                    key.unwrap_or("?")
                ))),
            }
        })
        .collect()
}

/// A stored neuron, or an error naming it.
pub(crate) fn parse_neuron(doc: Value) -> Result<Neuron, AppError> {
    let key = doc
        .get("_key")
        .and_then(Value::as_str)
        .unwrap_or("?")
        .to_string();
    serde_json::from_value(doc).map_err(|error| unreadable(format!("neuron `{key}`: {error}")))
}

/// A stored neuron with its key; a row without a key is refused.
pub(crate) fn keyed_neuron(doc: Value) -> Result<(String, Neuron), AppError> {
    let Some(key) = doc.get("_key").and_then(Value::as_str).map(str::to_string) else {
        return Err(unreadable("a stored neuron has no key".into()));
    };
    Ok((key, parse_neuron(doc)?))
}

fn unreadable(message: String) -> AppError {
    AppError(CogniGraphError::UnreadableRecord(message))
}
