//! Score ordering for ranked results, and the range of embeddings vector
//! search scores.

use std::cmp::Ordering;

use crate::error::{CogniGraphError, Result};

/// Scores best first, with `NaN` after every number. On numbers this is
/// `partial_cmp` reversed, so ties (including `0.0` and `-0.0`) stay ties
/// for the caller's own tie-break. It is a total order, which
/// `sort_by` requires: `partial_cmp(..).unwrap_or(Equal)` makes `NaN` equal
/// to every score while the numbers still order among themselves.
pub fn score_descending(a: f64, b: f64) -> Ordering {
    match (a.is_nan(), b.is_nan()) {
        (false, false) => b.partial_cmp(&a).unwrap_or(Ordering::Equal),
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
    }
}

/// A positive number a 32-bit float holds without overflow or underflow.
fn normal_f32(value: f64) -> bool {
    value.is_finite() && (value as f32).is_normal() && value > 0.0
}

/// Whether vector search scores `vector`: every component is finite and,
/// unless the vector is all zeros, its largest component magnitude divided
/// by 127 and its Euclidean norm are both normal 32-bit floats (about
/// 1.2e-38 to 3.4e38). Sidecar mode stores those two numbers as 32-bit
/// floats, and outside that range its approximate score is not a number;
/// every storage mode applies the same rule so their hits agree. An
/// all-zero vector is in range and never a hit.
pub fn embedding_in_range(vector: &[f64]) -> bool {
    if !vector.iter().all(|value| value.is_finite()) {
        return false;
    }
    let largest = vector.iter().fold(0.0f64, |m, value| m.max(value.abs()));
    if largest == 0.0 {
        return true;
    }
    let norm = vector.iter().map(|value| value * value).sum::<f64>().sqrt();
    normal_f32(largest / 127.0) && normal_f32(norm)
}

/// Refuse a query vector outside the range [`embedding_in_range`] scores.
pub fn check_query_vector_range(vector: &[f64]) -> Result<()> {
    if embedding_in_range(vector) {
        return Ok(());
    }
    Err(CogniGraphError::ValidationError(
        "the query vector is out of range: its components must be finite, and its largest \
         component and Euclidean norm must fit a 32-bit float"
            .into(),
    ))
}

#[cfg(test)]
#[path = "scoring_tests.rs"]
mod tests;
