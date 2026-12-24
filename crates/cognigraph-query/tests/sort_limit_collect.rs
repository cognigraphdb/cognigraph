//! `SORT … LIMIT` keeps only the rows it returns and `COLLECT … AGGREGATE`
//! keeps one running value per group, and both answer exactly what the
//! full sort and the array functions answer: ties in input order, every
//! direction, several keys, keys of mixed kinds, offsets and empty limits.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

/// A small deterministic generator, so the cases need no random crate.
fn sequence(len: usize, mut seed: u64) -> impl Iterator<Item = u64> {
    (0..len).map(move |_| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        seed >> 33
    })
}

fn rows(len: usize) -> Vec<Value> {
    sequence(len, 7)
        .enumerate()
        .map(|(i, r)| {
            // Few distinct values, so most keys tie.
            let mixed = match r % 6 {
                0 => json!(r % 4),
                1 => json!(format!("s{}", r % 3)),
                2 => json!(null),
                3 => json!(r % 2 == 0),
                4 => json!(2.5),
                _ => json!([r % 2]),
            };
            json!({"i": i, "a": r % 4, "b": format!("t{}", (r >> 3) % 3),
                   "f": (r % 7) as f64 / 4.0, "mixed": mixed, "flag": r % 3 == 0})
        })
        .collect()
}

fn run(query: &str, data: &InMemoryDataset) -> Vec<Value> {
    parse_and_execute(query, data, &HashMap::new()).unwrap_or_else(|e| panic!("{query}: {e:?}"))
}

#[test]
fn a_limited_sort_returns_the_slice_of_the_full_sort() {
    for len in [0, 1, 2, 7, 64, 500] {
        let data = InMemoryDataset::new().with_collection("c", rows(len));
        for order in [
            "d.a",
            "d.a DESC",
            "d.a, d.b DESC",
            "d.b DESC, d.f",
            "d.f DESC, d.a",
            "d.flag, d.a DESC",
            "d.mixed",
            "d.a, d.mixed DESC",
            "d.missing",
            "LENGTH(d.b) DESC",
        ] {
            let full = run(&format!("FOR d IN c SORT {order} RETURN d.i"), &data);
            // LIMIT 0 is refused by validation, so counts start at one.
            for (offset, count) in [
                (0, 1),
                (0, 3),
                (2, 5),
                (0, len.max(1)),
                (len, 2),
                (1, len + 4),
            ] {
                let limited = run(
                    &format!("FOR d IN c SORT {order} LIMIT {offset}, {count} RETURN d.i"),
                    &data,
                );
                let expected: Vec<Value> = full.iter().skip(offset).take(count).cloned().collect();
                assert_eq!(
                    limited, expected,
                    "len {len} SORT {order} LIMIT {offset}, {count}"
                );
            }
        }
    }
}

#[test]
fn grouped_aggregates_equal_the_functions_over_the_group() {
    let mut docs = rows(400);
    // Values the aggregates skip, and sums whose float result depends on
    // the order of addition.
    docs.extend([
        json!({"a": 9, "v": "12"}),
        json!({"a": 9, "v": null}),
        json!({"a": 9, "v": [1]}),
        json!({"a": 8, "v": 0.1}),
        json!({"a": 8, "v": 0.2}),
        json!({"a": 8, "v": 0.3}),
        json!({"a": 8, "v": -0.0}),
        json!({"a": 7, "v": 1e308}),
        json!({"a": 7, "v": 1e308}),
        json!({"a": 7, "v": -1e308}),
    ]);
    let data = InMemoryDataset::new().with_collection("c", docs);
    for value in ["d.v", "d.f", "d.i", "d.mixed", "d.a"] {
        let query = format!(
            "FOR d IN c COLLECT g = d.a \
             AGGREGATE s = SUM({value}), m = AVG({value}), lo = MIN({value}), hi = MAX({value}) \
             INTO items = {value} \
             RETURN [g, s, m, lo, hi, SUM(items), AVG(items), MIN(items), MAX(items)]"
        );
        let groups = run(&query, &data);
        assert!(!groups.is_empty(), "{value}");
        for group in groups {
            let cells = group.as_array().unwrap();
            assert_eq!(cells[1..5], cells[5..9], "{value}: {group}");
        }
    }
}

#[test]
fn an_aggregate_over_text_only_is_what_the_function_gives() {
    // SUM and AVG find no number; MIN finds the one text.
    let data = InMemoryDataset::new().with_collection(
        "c",
        vec![json!({"g": 1, "v": "x"}), json!({"g": 1, "v": null})],
    );
    let rows = run(
        "FOR d IN c COLLECT g = d.g AGGREGATE s = SUM(d.v), m = AVG(d.v), lo = MIN(d.v) \
         RETURN [s, m, lo, SUM([]), AVG([]), MIN([\"x\", null])]",
        &data,
    );
    let cells = rows[0].as_array().unwrap();
    // Compared as text: a zero sum keeps the sign the function gives it.
    let text = |cells: &[Value]| serde_json::to_string(cells).unwrap();
    assert_eq!(text(&cells[0..3]), text(&cells[3..6]));
    assert_eq!(cells[1], Value::Null);
}

#[test]
fn a_sum_with_no_numbers_is_a_positive_zero() {
    let data = InMemoryDataset::new().with_collection("c", vec![json!({"g": 1, "v": "x"})]);
    let rows = run(
        "FOR d IN c COLLECT g = d.g AGGREGATE s = SUM(d.v) RETURN [s, SUM([]), SUM([\"x\"])]",
        &data,
    );
    // Compared as text, where a negative zero shows its sign.
    assert_eq!(serde_json::to_string(&rows).unwrap(), "[[0.0,0.0,0.0]]");
}

#[test]
fn a_sum_or_average_of_negative_zeros_is_a_positive_zero() {
    let data = InMemoryDataset::new().with_collection(
        "c",
        vec![json!({"g": 1, "v": -0.0}), json!({"g": 1, "v": -0.0})],
    );
    let rows = run(
        "FOR d IN c COLLECT g = d.g AGGREGATE s = SUM(d.v), m = AVG(d.v) \
         RETURN [s, m, SUM([-0.0]), AVG([-0.0, -0.0]), SUM([-1, 1])]",
        &data,
    );
    assert_eq!(
        serde_json::to_string(&rows).unwrap(),
        "[[0.0,0.0,0.0,0.0,0.0]]"
    );
    // A sum that is not zero keeps its sign.
    let rows = run("RETURN [SUM([-0.0, -2]), AVG([-0.0, -2])]", &data);
    assert_eq!(serde_json::to_string(&rows).unwrap(), "[[-2.0,-1.0]]");
    // The smallest negative number divided by three rounds to zero: the
    // average is a positive zero, not a negative one.
    let tiny = InMemoryDataset::new().with_collection(
        "t",
        vec![
            json!({"g": 1, "v": -5e-324}),
            json!({"g": 1, "v": 0}),
            json!({"g": 1, "v": 0}),
        ],
    );
    let grouped = run(
        "FOR d IN t COLLECT g = d.g AGGREGATE m = AVG(d.v) RETURN m",
        &tiny,
    );
    let listed = run("RETURN AVG((FOR d IN t RETURN d.v))", &tiny);
    assert_eq!(serde_json::to_string(&grouped).unwrap(), "[0.0]");
    assert_eq!(serde_json::to_string(&listed).unwrap(), "[0.0]");
}
