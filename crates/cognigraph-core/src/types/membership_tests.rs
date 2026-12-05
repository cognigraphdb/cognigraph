//! A hashed membership list answers exactly as the linear CGQL `IN` does,
//! and prepared predicates exactly as `FieldPredicate::matches`.

use serde_json::{Value, json};

use super::{FieldPredicate, Membership, PredicateOp, PredicateSet, values_equal};

fn universe() -> Vec<Value> {
    vec![
        json!(null),
        json!(true),
        json!(false),
        json!(0),
        json!(0.0),
        json!(-0.0),
        json!(1),
        json!(1.0),
        json!(-1),
        json!(2.5),
        json!(9_007_199_254_740_993_u64),
        json!(9_007_199_254_740_992.0),
        json!(u64::MAX),
        json!(i64::MIN),
        json!(""),
        json!("a"),
        json!("A"),
        json!("1"),
        json!("null"),
        json!([]),
        json!([1, 2]),
        json!([1.0, 2.0]),
        json!([[1], "x"]),
        json!({}),
        json!({"k": 1}),
        json!({"k": 1.0}),
        json!({"k": [null]}),
    ]
}

#[test]
fn membership_agrees_with_the_linear_scan_for_every_value_and_list() {
    let all = universe();
    // Every contiguous window of the universe as a list, and the empty list.
    let mut lists: Vec<Vec<Value>> = vec![Vec::new()];
    for start in 0..all.len() {
        for end in start + 1..=all.len() {
            lists.push(all[start..end].to_vec());
        }
    }
    lists.push(all.iter().step_by(3).cloned().collect());
    for list in &lists {
        let set = Membership::new(list);
        for needle in &all {
            assert_eq!(
                set.contains(needle),
                list.iter().any(|item| values_equal(needle, item)),
                "{needle} in {list:?}"
            );
        }
    }
}

#[test]
fn prepared_predicates_match_like_the_plain_ones() {
    let docs = [
        json!({"n": 1, "s": "a", "tags": [1, 2]}),
        json!({"n": 1.0, "s": "b"}),
        json!({"n": -0.0, "s": null}),
        json!({"s": "a", "nested": {"x": 2}}),
        json!({"n": "1", "nested": {"x": 2.0}}),
        json!([1, 2]),
        json!("scalar"),
    ];
    let pred = |path: &str, op: PredicateOp, value: Value| FieldPredicate {
        path: path.split('.').map(str::to_string).collect(),
        op,
        value,
    };
    let sets = [
        vec![pred("n", PredicateOp::In, json!([1, 2, 3]))],
        vec![pred("n", PredicateOp::In, json!([0]))],
        vec![pred("s", PredicateOp::In, json!(["a", null]))],
        vec![pred("missing", PredicateOp::In, json!([null]))],
        vec![pred("tags", PredicateOp::In, json!([[1.0, 2.0], "x"]))],
        vec![pred("nested.x", PredicateOp::In, json!([2]))],
        vec![pred("n", PredicateOp::In, json!(1))],
        vec![pred("n", PredicateOp::In, json!([]))],
        vec![
            pred("n", PredicateOp::In, json!([1])),
            pred("s", PredicateOp::Eq, json!("b")),
        ],
        vec![
            pred("s", PredicateOp::Ne, json!("a")),
            pred("n", PredicateOp::Ge, json!(0)),
        ],
    ];
    for predicates in &sets {
        let prepared = PredicateSet::new(predicates);
        for doc in &docs {
            assert_eq!(
                prepared.matches(doc),
                predicates.iter().all(|p| p.matches(doc)),
                "{predicates:?} on {doc}"
            );
        }
    }
}
