//! The nesting bound on values a query reads.
//!
//! An expression may nest only so far, but a query could wrap the previous
//! clause's value again in every clause, and copying, comparing, measuring
//! and dropping a value all recurse over it. Bounding what may be read
//! bounds what can be built: a value is never deeper than this limit by more
//! than one expression can nest and expand.

use serde_json::Value;

use super::ExecutionError;

/// Deepest nesting of arrays and objects a query may read: a scalar is 0,
/// `[1]` is 1, `[[1]]` is 2.
pub const MAX_VALUE_DEPTH: usize = 256;

/// Refuse a value nested deeper than [`MAX_VALUE_DEPTH`], before it is copied.
pub(super) fn check_depth(value: &Value) -> Result<(), ExecutionError> {
    if nests_deeper_than(value, MAX_VALUE_DEPTH) {
        return Err(ExecutionError::InvalidInput(format!(
            "value nesting exceeds the limit of {MAX_VALUE_DEPTH}"
        )));
    }
    Ok(())
}

/// Walks at most `levels + 1` deep, whatever the value holds.
fn nests_deeper_than(value: &Value, levels: usize) -> bool {
    match value {
        Value::Array(items) => {
            levels == 0 || items.iter().any(|item| nests_deeper_than(item, levels - 1))
        }
        Value::Object(fields) => {
            levels == 0
                || fields
                    .values()
                    .any(|item| nests_deeper_than(item, levels - 1))
        }
        _ => false,
    }
}
