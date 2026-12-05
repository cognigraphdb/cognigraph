//! `UNIQUE`, `INTERSECTION` and `MINUS` through hashed keys return exactly
//! what element-by-element scans under `==` return: same members, same
//! order, same first-seen spelling, for scalars, integers against floats at
//! the top and nested, signed zeros, nested arrays and objects in any key
//! order, and inputs whose encodings would run together without length
//! prefixes.

use cognigraph_core::values_equal as same_value;
use serde_json::{Value, json};

use super::{fn_intersection, fn_minus, fn_unique};

/// Quadratic scans under `==`, kept as the reference.
fn unique_by_scan(items: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for item in items {
        if !out.iter().any(|seen| same_value(seen, item)) {
            out.push(item.clone());
        }
    }
    out
}

fn intersection_by_scan(first: &[Value], others: &[&Vec<Value>]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for item in first {
        if others
            .iter()
            .all(|other| other.iter().any(|candidate| same_value(candidate, item)))
            && !out.iter().any(|seen| same_value(seen, item))
        {
            out.push(item.clone());
        }
    }
    out
}

fn minus_by_scan(first: &[Value], others: &[&Vec<Value>]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for item in first {
        if !others
            .iter()
            .any(|other| other.iter().any(|candidate| same_value(candidate, item)))
            && !out.iter().any(|seen| same_value(seen, item))
        {
            out.push(item.clone());
        }
    }
    out
}

fn universe() -> Vec<Value> {
    // Raw text so floats such as 1.0 and -0.0 keep their spelling.
    serde_json::from_str(
        r#"[1, 1.0, -1, -1.0, 0, 0.0, -0.0, 2.5, 18446744073709551615,
            -9223372036854775808, 9007199254740993, 9007199254740992.0,
            "1", "", "a", "A", true, false, null,
            [1], [1.0], [0], [-0.0], [0.0], [1, 2], [2, 1], [], [[1]], [[1.0]],
            {"a": 1, "b": 2}, {"b": 2, "a": 1}, {"a": 1.0, "b": 2}, {}, {"a": [1]},
            {"a": null}, {"a": {"b": 1}}, {"a": {"b": 1.0}},
            ["ab", "c"], ["a", "bc"], [[1], 2], [[1, 2]], [[], []], [[[]]],
            {"ab": "c"}, {"a": "bc"}, {"a": 1, "bc": 2}, {"ab": 1, "c": 2},
            [-1], [18446744073709551615], [1.8446744073709552e19],
            ["as", "b"], ["a", "sb"], {"a": null, "nn": null}, {"an": null, "n": null}]"#,
    )
    .unwrap()
}

/// Deterministic arrays drawn from the universe, with repeats.
fn samples() -> Vec<Vec<Value>> {
    let all = universe();
    let mut seed = 3u64;
    let mut next = move |bound: usize| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % bound
    };
    let mut out = vec![Vec::new(), all.clone(), all.iter().rev().cloned().collect()];
    for _ in 0..60 {
        let len = next(40);
        out.push((0..len).map(|_| all[next(all.len())].clone()).collect());
    }
    out
}

/// Equal as JSON text, so 1 and 1.0 or 0 and -0.0 are told apart.
fn text(value: &Value) -> String {
    serde_json::to_string(value).unwrap()
}

#[test]
fn unique_keeps_the_first_of_each_value_in_order() {
    for items in samples() {
        assert_eq!(
            text(&fn_unique(&[Value::Array(items.clone())])),
            text(&Value::Array(unique_by_scan(&items))),
            "{items:?}"
        );
    }
}

#[test]
fn intersection_and_minus_match_the_scans() {
    let samples = samples();
    for (i, first) in samples.iter().enumerate() {
        for others in [
            vec![&samples[(i + 1) % samples.len()]],
            vec![
                &samples[(i + 2) % samples.len()],
                &samples[(i + 5) % samples.len()],
            ],
            vec![first],
            vec![&samples[0]],
        ] {
            let mut args = vec![Value::Array(first.clone())];
            args.extend(others.iter().map(|other| Value::Array((*other).clone())));
            assert_eq!(
                text(&fn_intersection(&args)),
                text(&Value::Array(intersection_by_scan(first, &others))),
                "INTERSECTION {args:?}"
            );
            assert_eq!(
                text(&fn_minus(&args)),
                text(&Value::Array(minus_by_scan(first, &others))),
                "MINUS {args:?}"
            );
        }
    }
}

#[test]
fn a_non_array_argument_is_null() {
    let list = json!([1, 2]);
    for bad in [json!(null), json!("ab"), json!({"a": 1}), json!(3)] {
        assert_eq!(fn_unique(std::slice::from_ref(&bad)), Value::Null);
        for args in [[bad.clone(), list.clone()], [list.clone(), bad.clone()]] {
            assert_eq!(fn_intersection(&args), Value::Null, "{args:?}");
            assert_eq!(fn_minus(&args), Value::Null, "{args:?}");
        }
    }
}
