//! How a document is stored and how a read shows it, for whoever has to know
//! one from the other before the store has it.

use serde_json::{Map, Value, json};

/// The field that holds a document's vector.
pub const EMBEDDING: &str = "embedding";

/// The read-only field that tells a read a stored vector is there.
pub const VECTOR_MARKER: &str = "_vector";

/// `doc` as reads see it, and the `embedding` it had: the vector is taken
/// out and, when it is one a search can score, marked in its place.
pub fn split_vector(mut doc: Value) -> (Value, Option<Value>) {
    let vector = match &mut doc {
        Value::Object(object) => {
            object.remove(VECTOR_MARKER);
            let vector = object.remove(EMBEDDING);
            if let Some(dimension) = vector.as_ref().and_then(vector_dimension) {
                object.insert(VECTOR_MARKER.to_string(), vector_marker(dimension));
            }
            vector
        }
        _ => None,
    };
    (doc, vector)
}

/// The dimension that the marker of an `embedding` gives: how many numbers it
/// has, when it is a non-empty array of numbers.
pub fn vector_dimension(vector: &Value) -> Option<usize> {
    let components = vector.as_array()?;
    (!components.is_empty() && components.iter().all(Value::is_number)).then_some(components.len())
}

/// The marker for a vector of `dimension` numbers.
pub fn vector_marker(dimension: usize) -> Value {
    json!({ "dimension": dimension })
}

/// Gives an edge the fields every stored edge has.
pub fn complete_edge(edge: &mut Map<String, Value>) {
    edge.entry("relation_type")
        .or_insert_with(|| json!("related_to"));
    edge.entry("confidence").or_insert_with(|| json!(1.0));
}
