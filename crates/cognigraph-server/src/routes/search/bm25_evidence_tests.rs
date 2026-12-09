//! The BM25 leg's fusion weight under evidence weighting: the caller's
//! weight scaled by how much of the query's term weight the index knows.

use super::*;

#[test]
fn evidence_is_the_default_mode() {
    assert_eq!(Bm25WeightMode::default(), Bm25WeightMode::Evidence);
    let mode: Bm25WeightMode = serde_json::from_str("\"fixed\"").unwrap();
    assert_eq!(mode, Bm25WeightMode::Fixed);
    assert_eq!(
        serde_json::to_string(&Bm25WeightMode::Evidence).unwrap(),
        "\"evidence\""
    );
    assert!(serde_json::from_str::<Bm25WeightMode>("\"auto\"").is_err());
}

#[test]
fn half_known_or_less_drops_the_leg() {
    for coverage in [0.0, 0.1, 0.3, 0.5] {
        assert_eq!(evidence_factor(coverage), 0.0, "{coverage}");
    }
}

#[test]
fn fully_known_keeps_the_full_weight() {
    assert_eq!(evidence_factor(1.0), 1.0);
}

#[test]
fn the_factor_rises_linearly_between_half_and_full() {
    assert!((evidence_factor(0.75) - 0.5).abs() < 1e-12);
    assert!((evidence_factor(0.9) - 0.8).abs() < 1e-12);
}

#[test]
fn out_of_range_coverage_is_clamped() {
    assert_eq!(evidence_factor(1.5), 1.0);
    assert_eq!(evidence_factor(-1.0), 0.0);
    assert_eq!(evidence_factor(f64::NAN), 0.0);
}

#[test]
fn the_caller_weight_is_the_upper_bound() {
    let mode = Bm25WeightMode::Evidence;
    assert_eq!(applied_bm25_weight(0.5, mode, Some(1.0)), 0.5);
    assert_eq!(applied_bm25_weight(0.1, mode, Some(1.0)), 0.1);
    assert!((applied_bm25_weight(0.1, mode, Some(0.75)) - 0.05).abs() < 1e-12);
    assert_eq!(applied_bm25_weight(2.0, mode, Some(0.2)), 0.0);
}

#[test]
fn a_caller_zero_stays_zero() {
    for mode in [Bm25WeightMode::Evidence, Bm25WeightMode::Fixed] {
        assert_eq!(applied_bm25_weight(0.0, mode, Some(1.0)), 0.0);
        assert_eq!(applied_bm25_weight(0.0, mode, None), 0.0);
    }
}

#[test]
fn fixed_mode_ignores_the_evidence() {
    assert_eq!(
        applied_bm25_weight(0.5, Bm25WeightMode::Fixed, Some(0.0)),
        0.5
    );
}

/// A backend that does not measure coverage leaves the caller's weight.
#[test]
fn no_measurement_keeps_the_caller_weight() {
    assert_eq!(
        applied_bm25_weight(0.5, Bm25WeightMode::Evidence, None),
        0.5
    );
}
