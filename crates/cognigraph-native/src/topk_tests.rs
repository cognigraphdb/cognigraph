//! The bounded selection keeps exactly what a full sort and truncation keep.

use std::cmp::Ordering;

use rayon::prelude::*;

use super::{best, score_descending};

fn order(a: &(f64, usize), b: &(f64, usize)) -> Ordering {
    score_descending(a.0, b.0).then(a.1.cmp(&b.1))
}

fn reference(items: &[(f64, usize)], take: usize) -> Vec<(f64, usize)> {
    let mut all = items.to_vec();
    all.sort_by(order);
    all.truncate(take);
    all
}

/// Scores from a small set, so most items tie and only the index decides.
fn tied_scores(len: usize, seed: u64) -> Vec<(f64, usize)> {
    let mut state = seed;
    (0..len)
        .map(|index| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (((state >> 33) % 7) as f64 / 7.0 - 0.5, index)
        })
        .collect()
}

#[test]
fn equals_a_full_sort_at_every_size_and_take() {
    for len in [0, 1, 2, 31, 32, 33, 100, 1_000, 25_000] {
        for take in [1, 2, 32, 40, 999, 1_001, 30_000] {
            let items = tied_scores(len, len as u64 + take as u64);
            let kept = best(items.par_iter().copied(), take, order);
            assert_eq!(kept, reference(&items, take), "len {len}, take {take}");
        }
    }
}

#[test]
fn take_zero_keeps_nothing() {
    let items = tied_scores(100, 1);
    assert!(best(items.par_iter().copied(), 0, order).is_empty());
}

#[test]
fn nan_ranks_after_every_number_and_infinities_order_as_numbers() {
    let items = vec![
        (f64::NAN, 0),
        (0.5, 1),
        (f64::INFINITY, 2),
        (f64::NEG_INFINITY, 3),
        (-0.0, 4),
        (0.0, 5),
        (f64::NAN, 6),
    ];
    let kept = best(items.par_iter().copied(), items.len(), order);
    let indexes: Vec<usize> = kept.iter().map(|item| item.1).collect();
    assert_eq!(indexes, [2, 1, 4, 5, 3, 0, 6]);
}

#[test]
fn many_nan_scores_do_not_evict_numbers() {
    let mut items: Vec<(f64, usize)> = (0..10_000).map(|index| (f64::NAN, index)).collect();
    items.push((0.25, 10_000));
    items.push((-0.75, 10_001));
    let kept = best(items.par_iter().copied(), 2, order);
    assert_eq!(
        kept.iter().map(|item| item.1).collect::<Vec<_>>(),
        [10_000, 10_001]
    );
}
