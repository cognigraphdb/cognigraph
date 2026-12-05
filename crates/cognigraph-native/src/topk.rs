//! Bounded best-`take` selection for the stage-1 vector scans.
//!
//! A scan scores every stored vector but keeps only `take` candidates.
//! Collecting one candidate per vector and sorting them all costs memory and
//! a serial sort that grow with the collection. Here each rayon split keeps
//! at most `2 * take` items, pruned with a linear-time selection, so the
//! memory held and the final sort grow with `take` instead. Callers bound
//! the number of splits with [`split_len`], since rayon otherwise splits a
//! larger input into more pieces, each with its own buffer.

use std::cmp::Ordering;

use rayon::prelude::*;

/// The best `take` items of `items` under `order` (`Less` ranks first),
/// best first. `order` must be a total order: ties it leaves are resolved
/// arbitrarily, so callers break them on a unique field.
pub(crate) fn best<T, I, F>(items: I, take: usize, order: F) -> Vec<T>
where
    I: ParallelIterator<Item = T>,
    T: Send,
    F: Fn(&T, &T) -> Ordering + Sync,
{
    if take == 0 {
        return Vec::new();
    }
    let bound = take.saturating_mul(2);
    let prune = |buffer: &mut Vec<T>| {
        if buffer.len() > take {
            buffer.select_nth_unstable_by(take - 1, &order);
            buffer.truncate(take);
        }
    };
    let mut kept = items
        .fold(Vec::new, |mut buffer, item| {
            buffer.push(item);
            if buffer.len() >= bound {
                prune(&mut buffer);
            }
            buffer
        })
        .reduce(Vec::new, |mut left, mut right| {
            left.append(&mut right);
            prune(&mut left);
            left
        });
    prune(&mut kept);
    kept.sort_unstable_by(&order);
    kept
}

/// The smallest piece a scan of `len` items is split into, so a scan has
/// at most about four pieces per rayon thread whatever its size.
pub(crate) fn split_len(len: usize) -> usize {
    (len / rayon::current_num_threads().saturating_mul(4).max(1)).max(1)
}

/// Scores best first, with `NaN` after every number. On numbers this is
/// `partial_cmp` reversed, so ties (including `0.0` and `-0.0`) stay ties
/// for the caller's own tie-break.
pub(crate) fn score_descending(a: f64, b: f64) -> Ordering {
    match (a.is_nan(), b.is_nan()) {
        (false, false) => b.partial_cmp(&a).unwrap_or(Ordering::Equal),
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
    }
}

#[cfg(test)]
#[path = "topk_tests.rs"]
mod tests;
