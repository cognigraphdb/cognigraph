//! `SORT` over a key whose values are of different kinds orders them on the
//! ladder `SORTED` uses — null < bool < number < string < array < object —
//! instead of comparing them as equal, which is not an order and made the
//! sort panic. Within a kind numbers, strings and booleans keep their order,
//! arrays compare element-wise and objects by key list then values, as in
//! `SORTED`; values the sort cannot tell apart keep their input order.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

fn rank(value: &Value) -> u8 {
    match value {
        Value::Null => 0,
        Value::Bool(_) => 1,
        Value::Number(_) => 2,
        Value::String(_) => 3,
        Value::Array(_) => 4,
        Value::Object(_) => 5,
    }
}

fn mixed(len: usize) -> Vec<Value> {
    let mut seed = 11u64;
    (0..len)
        .map(|i| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let r = seed >> 33;
            let v = match r % 7 {
                0 => json!(r % 5),
                1 => json!(format!("s{}", r % 4)),
                2 => json!(null),
                3 => json!(r.is_multiple_of(2)),
                4 => json!((r % 9) as f64 / 2.0),
                5 => json!([r % 3]),
                _ => json!({"k": r % 3}),
            };
            // Every other row leaves the key out: missing reads as null.
            if r.is_multiple_of(11) {
                json!({"i": i})
            } else {
                json!({"i": i, "v": v})
            }
        })
        .collect()
}

fn sorted(len: usize, direction: &str) -> (Vec<Value>, Vec<(usize, Value)>) {
    let docs = mixed(len);
    let data = InMemoryDataset::new().with_collection("c", docs.clone());
    let order = parse_and_execute(
        &format!("FOR d IN c SORT d.v {direction} RETURN d.i"),
        &data,
        &HashMap::new(),
    )
    .unwrap();
    let keyed = order
        .iter()
        .map(|i| {
            let i = i.as_u64().unwrap() as usize;
            (i, docs[i].get("v").cloned().unwrap_or(Value::Null))
        })
        .collect();
    (order, keyed)
}

/// The number inside a generated array `[n]` or object `{"k": n}`.
fn inner(value: &Value) -> f64 {
    value
        .get(0)
        .or_else(|| value.get("k"))
        .and_then(Value::as_f64)
        .unwrap()
}

fn in_order(left: &(usize, Value), right: &(usize, Value)) -> bool {
    let (li, l) = left;
    let (ri, r) = right;
    if rank(l) != rank(r) {
        return rank(l) < rank(r);
    }
    match (l, r) {
        (Value::Bool(a), Value::Bool(b)) if a != b => a < b,
        (Value::Number(_), Value::Number(_)) if l.as_f64() != r.as_f64() => l.as_f64() < r.as_f64(),
        (Value::String(a), Value::String(b)) if a != b => a < b,
        // The rows hold `[n]` and `{"k": n}`: by that number.
        (Value::Array(_), Value::Array(_)) | (Value::Object(_), Value::Object(_)) if l != r => {
            inner(l) < inner(r)
        }
        // Equal for the sort: input order.
        _ => li < ri,
    }
}

#[test]
fn a_mixed_key_sorts_on_the_kind_ladder_then_within_the_kind() {
    for len in [2, 20, 21, 64, 1_000] {
        let (order, keyed) = sorted(len, "ASC");
        assert_eq!(order.len(), len);
        for pair in keyed.windows(2) {
            assert!(in_order(&pair[0], &pair[1]), "len {len}: {pair:?}");
        }
    }
}

#[test]
fn descending_reverses_the_ladder_and_keeps_ties_in_input_order() {
    for len in [2, 21, 1_000] {
        let (_, keyed) = sorted(len, "DESC");
        for pair in keyed.windows(2) {
            let (li, l) = &pair[0];
            let (ri, r) = &pair[1];
            let tied = rank(l) == rank(r)
                && match (l, r) {
                    (Value::Number(_), Value::Number(_)) => l.as_f64() == r.as_f64(),
                    (Value::Bool(_) | Value::String(_), _) => l == r,
                    (Value::Array(_) | Value::Object(_), _) => l == r,
                    _ => true,
                };
            if tied {
                assert!(li < ri, "len {len}: ties keep input order: {pair:?}");
            } else {
                assert!(
                    in_order(&(0, r.clone()), &(1, l.clone())),
                    "len {len}: {pair:?}"
                );
            }
        }
    }
}

#[test]
fn sort_agrees_with_sorted_on_scalars() {
    agrees_with_sorted(json!([
        3, "b", null, true, 1.5, "a", false, 0, null, "", -2
    ]));
}

#[test]
fn sort_agrees_with_sorted_on_arrays_and_objects() {
    agrees_with_sorted(json!([
        [2], {"b": 1}, [1, 3], [], {"a": 2}, [1], {"a": 1, "b": 0}, {"a": 1}, ["x"], [1, 2], {}
    ]));
}

fn agrees_with_sorted(values: Value) {
    let data = InMemoryDataset::new().with_collection(
        "c",
        values
            .as_array()
            .unwrap()
            .iter()
            .map(|v| json!({"v": v}))
            .collect(),
    );
    let by_clause =
        parse_and_execute("FOR d IN c SORT d.v RETURN d.v", &data, &HashMap::new()).unwrap();
    let by_function = parse_and_execute(
        "RETURN SORTED(@values)",
        &data,
        &HashMap::from([("values".to_string(), values)]),
    )
    .unwrap();
    assert_eq!(Value::Array(by_clause), by_function[0]);
}
