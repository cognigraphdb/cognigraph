//! Ranges against the comparisons they stand for: every pair of bounds over
//! every value, so no case of open, closed, equal or reversed ends is left
//! to a guess.

use serde_json::{Value, json};

use super::{ValueRange, ValueRanges};
use crate::types::{FieldPredicate, PredicateOp, PredicateSet};

const LOWER: [PredicateOp; 2] = [PredicateOp::Gt, PredicateOp::Ge];
const UPPER: [PredicateOp; 2] = [PredicateOp::Lt, PredicateOp::Le];

/// Values of every kind, equal ones in two spellings among them.
fn values() -> Vec<Value> {
    vec![
        json!(null),
        json!(false),
        json!(true),
        json!(-1),
        json!(0),
        json!(-0.0),
        json!(1),
        json!(1.0),
        json!(1.5),
        json!(2),
        json!(9_007_199_254_740_992_u64),
        json!(9_007_199_254_740_993_u64),
        json!(""),
        json!("a"),
        json!("ab"),
        json!("b"),
        json!([1]),
        json!({"a": 1}),
    ]
}

fn holds(op: PredicateOp, bound: &Value, value: &Value) -> bool {
    let predicate = FieldPredicate {
        path: vec!["v".into()],
        op,
        value: bound.clone(),
    };
    predicate.matches(&json!({ "v": value }))
}

type Comparison = (PredicateOp, Value);

/// Each range two comparisons make, with the two.
fn pairs() -> Vec<([Comparison; 2], Option<ValueRange>)> {
    let mut pairs = Vec::new();
    for low in values() {
        for high in values() {
            for lower in LOWER {
                for upper in UPPER {
                    let comparisons = [(lower, low.clone()), (upper, high.clone())];
                    pairs.push((comparisons.clone(), ValueRange::of(comparisons)));
                }
            }
        }
    }
    pairs
}

#[test]
fn a_range_holds_what_its_comparisons_let_through() {
    for (comparisons, range) in pairs() {
        let mut any = false;
        for value in values() {
            let expected = comparisons
                .iter()
                .all(|(op, bound)| holds(*op, bound, &value));
            let found = range.as_ref().is_some_and(|range| range.contains(&value));
            assert_eq!(found, expected, "{comparisons:?} on {value}");
            any |= expected;
        }
        // `None` is what lets nothing through; a range may still hold values
        // that are not among those tried, such as 1.2 between 1 and 1.5.
        assert!(range.is_some() || !any, "{comparisons:?}");
    }
    for op in LOWER.into_iter().chain(UPPER) {
        for bound in values() {
            let range = ValueRange::of([(op, bound.clone())]);
            for value in values() {
                let found = range.as_ref().is_some_and(|range| range.contains(&value));
                assert_eq!(
                    found,
                    holds(op, &bound, &value),
                    "{op:?} {bound} on {value}"
                );
            }
        }
    }
}

#[test]
fn a_range_that_can_hold_nothing_is_none() {
    for (from, low, to, high) in [
        (PredicateOp::Ge, json!(2), PredicateOp::Lt, json!(2)),
        (PredicateOp::Gt, json!(2), PredicateOp::Le, json!(2.0)),
        (PredicateOp::Gt, json!(2), PredicateOp::Lt, json!(2)),
        (PredicateOp::Ge, json!(3), PredicateOp::Le, json!(2)),
        (PredicateOp::Ge, json!(1), PredicateOp::Le, json!("a")),
        (PredicateOp::Ge, json!(null), PredicateOp::Le, json!(1)),
        (PredicateOp::Ge, json!([1]), PredicateOp::Le, json!([2])),
    ] {
        assert_eq!(ValueRange::of([(from, low), (to, high)]), None);
    }
    assert_eq!(ValueRange::of([]), None);
    for op in [PredicateOp::Eq, PredicateOp::Ne, PredicateOp::In] {
        assert_eq!(ValueRange::of([(op, json!(1))]), None, "{op:?}");
    }
    let one = ValueRange::of([(PredicateOp::Ge, json!(2)), (PredicateOp::Le, json!(2.0))]);
    assert!(one.unwrap().contains(&json!(2)));
}

/// Ranges of one comparison or two, any three of them joined and intersected
/// with others, hold what each does by itself.
#[test]
fn ranges_hold_what_any_of_them_holds() {
    let mut ranges: Vec<ValueRange> = pairs().into_iter().filter_map(|(_, range)| range).collect();
    for op in LOWER.into_iter().chain(UPPER) {
        ranges.extend(
            values()
                .into_iter()
                .filter_map(|v| ValueRange::of([(op, v)])),
        );
    }
    // A step that is coprime to the number of ranges meets them all.
    let pick = |at: usize| ranges[at % ranges.len()].clone();
    for at in 0..ranges.len() * 6 {
        let some = [pick(at), pick(at * 7 + 1), pick(at * 31 + 5)];
        let joined = ValueRanges::new(some.to_vec());
        let other = ValueRanges::new(vec![pick(at * 13 + 2), pick(at * 17 + 3)]);
        let both = joined.and(&other);
        let turned = other.and(&joined);
        assert_eq!(turned.as_slice().len(), both.as_slice().len());
        let written = ValueRanges::from_value(&joined.to_value()).unwrap();
        for value in values() {
            let expected = some.iter().any(|range| range.contains(&value));
            assert_eq!(joined.contains(&value), expected, "{some:?} on {value}");
            assert_eq!(
                both.contains(&value),
                expected && other.contains(&value),
                "{joined:?} and {other:?} on {value}"
            );
            assert_eq!(turned.contains(&value), both.contains(&value));
            assert_eq!(written.contains(&value), expected, "{joined:?} on {value}");
        }
        for ranges in [&joined, &both] {
            for next in ranges.as_slice().windows(2) {
                assert!(!next[0].meets(&next[1]), "{next:?} are one");
            }
        }
    }
}

#[test]
fn ranges_that_meet_are_joined() {
    let range = |from, low: i64, to, high: i64| {
        ValueRange::of([(from, json!(low)), (to, json!(high))]).unwrap()
    };
    use PredicateOp::{Ge, Gt, Le, Lt};
    for (first, second, joined) in [
        (
            range(Ge, 1, Lt, 5),
            range(Ge, 5, Lt, 9),
            json!([{">=": 1, "<": 9}]),
        ),
        (
            range(Ge, 1, Le, 5),
            range(Gt, 5, Lt, 9),
            json!([{">=": 1, "<": 9}]),
        ),
        (
            range(Ge, 1, Lt, 5),
            range(Gt, 5, Lt, 9),
            json!([{">=": 1, "<": 5}, {">": 5, "<": 9}]),
        ),
        // One within the other, whichever comes first.
        (
            range(Ge, 1, Lt, 9),
            range(Gt, 2, Le, 3),
            json!([{">=": 1, "<": 9}]),
        ),
        (
            range(Ge, 1, Lt, 3),
            range(Gt, 1, Le, 3),
            json!([{">=": 1, "<=": 3}]),
        ),
    ] {
        for ranges in [vec![first.clone(), second.clone()], vec![second, first]] {
            assert_eq!(ValueRanges::new(ranges).to_value(), joined);
        }
    }
    let of = |op, bound: Value| ValueRange::of([(op, bound)]).unwrap();
    let all = vec![
        of(Lt, json!("b")),
        of(Ge, json!(3)),
        of(Lt, json!(4)),
        of(Gt, json!("a")),
    ];
    let all = ValueRanges::new(all);
    assert_eq!(all.as_slice().len(), 2, "all numbers and all texts");
    let written = ValueRanges::from_value(&all.to_value()).unwrap();
    for value in values() {
        let expected = value.is_number() || value.is_string();
        assert_eq!(all.contains(&value), expected, "{value}");
        assert_eq!(written.contains(&value), expected, "{value}");
    }
    assert!(all.contains(&json!(-7)) && all.contains(&json!("zz")) && !all.contains(&json!(null)));
}

#[test]
fn a_predicate_is_within_any_of_the_ranges() {
    let within = |value: Value| FieldPredicate {
        path: vec!["a".into(), "b".into()],
        op: PredicateOp::Within,
        value,
    };
    let ranges = within(json!([{">=": 10, "<": 20}, {">": "x"}, {"<=": -5}]));
    for (value, expected) in [
        (json!(10), true),
        (json!(19.5), true),
        (json!(20), false),
        (json!(-5), true),
        (json!(0), false),
        (json!("y"), true),
        (json!("x"), false),
        (json!(null), false),
        (json!([10]), false),
    ] {
        let doc = json!({"a": {"b": value}});
        assert_eq!(ranges.matches(&doc), expected, "{doc}");
        let set = std::slice::from_ref(&ranges);
        assert_eq!(PredicateSet::new(set).matches(&doc), expected, "{doc}");
    }
    assert!(!ranges.matches(&json!({"a": 10})));
    // What is not a list of ranges holds nothing.
    for value in [
        json!([]),
        json!([{}]),
        json!([{">=": 20, "<": 10}]),
        json!([{">=": null}]),
        json!({">=": 1}),
        json!([1]),
        json!([{"==": 1}]),
        json!(1),
        json!(null),
    ] {
        let none = within(value);
        for doc in [json!({"a": {"b": 1}}), json!({})] {
            assert!(!none.matches(&doc), "{none:?} on {doc}");
            let set = std::slice::from_ref(&none);
            assert!(!PredicateSet::new(set).matches(&doc), "{none:?} on {doc}");
        }
    }
}
