//! The score order is total with NaN last, and the embedding range admits
//! exactly what a 32-bit scale and norm can hold.

use std::cmp::Ordering;

use super::{check_query_vector_range, embedding_in_range, score_descending};
use crate::CogniGraphError;

#[test]
fn scores_sort_best_first_with_nan_last_and_infinities_by_value() {
    let mut scores = vec![
        0.5,
        f64::NAN,
        f64::NEG_INFINITY,
        1.0,
        f64::INFINITY,
        -0.25,
        f64::NAN,
        0.0,
    ];
    // Enough elements that the standard sort's total-order check runs.
    for i in 0..64 {
        scores.push(if i % 5 == 0 {
            f64::NAN
        } else {
            f64::from(i) / 64.0
        });
    }
    scores.sort_by(|a, b| score_descending(*a, *b));
    let first_nan = scores.iter().position(|s| s.is_nan()).unwrap();
    assert!(scores[first_nan..].iter().all(|s| s.is_nan()));
    let numbers = &scores[..first_nan];
    assert_eq!(numbers.first(), Some(&f64::INFINITY));
    assert_eq!(numbers.last(), Some(&f64::NEG_INFINITY));
    assert!(numbers.windows(2).all(|w| w[0] >= w[1]), "{numbers:?}");
}

#[test]
fn equal_scores_and_signed_zeros_are_ties() {
    assert_eq!(score_descending(0.0, -0.0), Ordering::Equal);
    assert_eq!(score_descending(f64::NAN, f64::NAN), Ordering::Equal);
    assert_eq!(score_descending(2.0, 1.0), Ordering::Less);
    assert_eq!(score_descending(1.0, 2.0), Ordering::Greater);
    assert_eq!(
        score_descending(f64::NAN, f64::NEG_INFINITY),
        Ordering::Greater
    );
    assert_eq!(
        score_descending(f64::NEG_INFINITY, f64::NAN),
        Ordering::Less
    );
}

#[test]
fn the_range_admits_what_a_32_bit_scale_and_norm_hold() {
    let largest = f64::from(f32::MAX);
    let smallest = f64::from(f32::MIN_POSITIVE);
    for (vector, expected, what) in [
        (vec![0.6, 0.8], true, "a unit vector"),
        (vec![0.0, 0.0], true, "the zero vector"),
        (vec![-3.0, 4.0], true, "a negative component"),
        (
            vec![largest * 0.5, 0.0],
            true,
            "a norm just under the 32-bit maximum",
        ),
        (
            vec![largest * 2.0, 0.0],
            false,
            "a norm over the 32-bit maximum",
        ),
        (
            vec![largest * 0.8, largest * 0.8],
            false,
            "components in range, norm over",
        ),
        (
            vec![1e300, 1e300],
            false,
            "a squared norm over the 64-bit maximum",
        ),
        (
            vec![smallest * 127.0, 0.0],
            true,
            "the smallest normal scale",
        ),
        (
            vec![smallest * 126.0, 0.0],
            false,
            "a scale under the smallest normal",
        ),
        (vec![1e-40, 1e-41], false, "components that underflow"),
        (vec![f64::NAN, 1.0], false, "a NaN component"),
        (vec![f64::NAN, 0.0], false, "a NaN beside zeros"),
        (vec![f64::INFINITY, 0.0], false, "an infinite component"),
        (
            vec![f64::NEG_INFINITY, 1.0],
            false,
            "a negative infinite component",
        ),
        (vec![], true, "the empty vector"),
    ] {
        assert_eq!(embedding_in_range(&vector), expected, "{what}");
    }
}

#[test]
fn a_query_outside_the_range_is_a_validation_error() {
    assert!(check_query_vector_range(&[1.0, 0.0]).is_ok());
    match check_query_vector_range(&[1e41, 0.0]) {
        Err(CogniGraphError::ValidationError(message)) => {
            assert!(message.contains("out of range"), "{message}");
        }
        other => panic!("expected a validation error, got {other:?}"),
    }
}

#[test]
fn tiny_scale_explains_the_divisor() {
    let value = 1e-37;
    assert!((value as f32).is_normal());
    let message = check_query_vector_range(&[value]).unwrap_err().to_string();
    assert!(
        message.contains("127") && message.contains("normal"),
        "{message}"
    );
}
