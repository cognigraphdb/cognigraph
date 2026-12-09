//! How much the BM25 leg of a hybrid search counts in fusion. Under
//! `evidence` (the default) the caller's `bm25_weight` is scaled by how much
//! of the query's term weight the collection's vocabulary knows; under
//! `fixed` it counts as given.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Bm25WeightMode {
    /// The caller's weight scaled by [`evidence_factor`] of the BM25
    /// result's term coverage. A query whose words the collection does not
    /// use (another language, for one) ranks noise by BM25; its leg then
    /// counts little or nothing, and the vector legs decide.
    #[default]
    Evidence,
    /// The caller's weight, whatever the BM25 result shows.
    Fixed,
}

/// How much of the caller's BM25 weight a term coverage earns: nothing up
/// to half the query's term weight known, rising linearly to all of it when
/// every term is known.
pub(super) fn evidence_factor(coverage: f64) -> f64 {
    if coverage.is_nan() {
        return 0.0;
    }
    (2.0 * coverage - 1.0).clamp(0.0, 1.0)
}

/// The weight the BM25 leg is fused with. It never exceeds `requested`,
/// and a backend that does not measure coverage leaves it unchanged.
pub(super) fn applied_bm25_weight(
    requested: f64,
    mode: Bm25WeightMode,
    coverage: Option<f64>,
) -> f64 {
    match (mode, coverage) {
        (Bm25WeightMode::Evidence, Some(coverage)) => requested * evidence_factor(coverage),
        _ => requested,
    }
}

#[cfg(test)]
#[path = "bm25_evidence_tests.rs"]
mod tests;
