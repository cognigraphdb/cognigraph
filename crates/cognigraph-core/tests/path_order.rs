//! Which of two paths to a target comes first.

use std::cmp::Ordering::{Equal, Greater, Less};

use cognigraph_core::{PathOrder, PathWorth, TraversalOpts};
use serde_json::json;

fn order(prefer: &str, path_decay: f64) -> PathOrder {
    let opts: TraversalOpts = serde_json::from_value(json!({
        "edges": [{"collection": "links"}], "path_decay": path_decay,
        "target": {"vertex": "v/b", "prefer": prefer},
    }))
    .unwrap();
    PathOrder::of(&opts)
}

fn worth(order: PathOrder, confidences: &[f64]) -> PathWorth {
    let factors = confidences.iter().map(|one| order.factor(*one));
    factors.fold(PathWorth::START, PathWorth::then)
}

#[test]
fn by_steps_fewer_edges_come_first_and_then_the_higher_product() {
    let steps = order("steps", 0.8);
    for (one, other, expected) in [
        (&[0.1][..], &[1.0, 1.0][..], Less),
        (&[0.5, 0.9], &[0.9, 0.4], Less),
        (&[0.5, 0.9], &[0.9, 0.5], Equal),
        // Above 1 counts as it is, below 0 as 0.
        (&[1.5], &[1.0], Less),
        (&[-3.0], &[0.0], Equal),
        (&[-3.0, -3.0], &[0.1, 0.1], Greater),
    ] {
        let place = |of: &[f64]| (worth(steps, of), of.len());
        assert_eq!(
            steps.compare(place(one), place(other)),
            expected,
            "{one:?} {other:?}"
        );
        assert_eq!(
            steps.compare(place(other), place(one)),
            expected.reverse(),
            "{other:?} {one:?}"
        );
    }
}

#[test]
fn by_score_the_higher_score_comes_first_and_then_fewer_edges() {
    let score = order("score", 0.8);
    for (one, other, expected) in [
        (&[0.9, 0.9][..], &[0.1][..], Less),
        // The same score over two edges and over three, but for the last digit.
        (&[0.64, 0.512], &[0.64, 0.8, 0.8], Less),
        // A difference that is there counts, however small.
        (&[0.50000000001], &[0.5], Less),
        // Above 1 counts as 1.
        (&[1.5], &[1.0], Equal),
        (&[1.5, 1.5], &[1.0], Greater),
        // A score of 0 is a score of 0, whatever the path.
        (&[0.0], &[0.9, 0.0], Less),
        (&[0.0, 0.0], &[0.9, 0.9, 0.0], Less),
    ] {
        let place = |of: &[f64]| (worth(score, of), of.len());
        assert_eq!(
            score.compare(place(one), place(other)),
            expected,
            "{one:?} {other:?}"
        );
        assert_eq!(
            score.compare(place(other), place(one)),
            expected.reverse(),
            "{other:?} {one:?}"
        );
    }
    assert_eq!(worth(score, &[0.5, 0.0]).score(), 0.0);
    assert!((worth(score, &[0.5, 1.5]).score() - 0.32).abs() < 1e-12);
}

/// Where only paths of score 0 are left, their length decides.
#[test]
fn the_length_can_decide_alone() {
    let score = order("score", 0.8);
    assert!(!score.by_length());
    for by_length in [
        order("steps", 0.8),
        order("score", 0.0),
        score.among_equal_scores(),
    ] {
        assert!(by_length.by_length());
        let (long, short) = (worth(by_length, &[1.0, 1.0]), worth(by_length, &[0.1]));
        assert_eq!(by_length.compare((long, 2), (short, 1)), Greater);
    }
    // What an edge counts as stays the same.
    assert_eq!(score.among_equal_scores().factor(1.5), score.factor(1.0));
}

/// Two paths of the same edges in another order have the same score, and one
/// edge that takes nothing away makes a path longer and not worse or better:
/// also over 100 edges, where the last digits of the products are furthest
/// apart.
#[test]
fn rounding_is_no_difference() {
    let score = order("score", 1.0);
    let mut state = 7u64;
    for edges in 1..=100 {
        for _ in 0..200 {
            let mut one: Vec<f64> = (0..edges)
                .map(|_| {
                    state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                    0.5 + (state >> 40) as f64 / (1u64 << 25) as f64
                })
                .collect();
            let place = |of: &[f64]| (worth(score, of), of.len());
            let first = place(&one);
            one.sort_by(f64::total_cmp);
            assert_eq!(score.compare(first, place(&one)), Equal, "{one:?}");
            one.insert(edges / 2, 1.0);
            assert_eq!(score.compare(first, place(&one)), Less, "{one:?}");
        }
    }
}

/// The better of two paths stays better, or as good, whatever edge follows
/// both. Without this a search could drop the way that wins in the end.
#[test]
fn an_edge_that_follows_both_does_not_turn_two_paths_around() {
    let edges = [0.0, -1.0, 0.3, 0.8, 1.0, 1.5];
    let pairs = || {
        edges
            .iter()
            .flat_map(|a| edges.iter().map(move |b| [*a, *b]))
    };
    for order in [
        order("steps", 0.8),
        order("score", 0.8),
        order("score", 0.0),
    ] {
        for one in pairs() {
            for other in pairs() {
                let (a, b) = (worth(order, &one), worth(order, &other));
                let before = order.compare((a, 2), (b, 2));
                for next in edges {
                    let then = |worth: PathWorth| (worth.then(order.factor(next)), 3);
                    assert_eq!(
                        order.compare(then(a), then(b)),
                        before,
                        "{one:?} {other:?} and {next}"
                    );
                }
            }
        }
    }
}
