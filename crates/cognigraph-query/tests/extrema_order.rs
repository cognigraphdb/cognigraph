//! `MIN` and `MAX` choose the first and the last non-null value in the order
//! `SORT` uses, so they answer for strings (ISO dates among them), booleans,
//! arrays, objects and mixed lists as well as for numbers. The grouped
//! aggregate and the function over an array agree. `SUM` and `AVG` still read
//! numbers only.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

fn run(query: &str, data: &InMemoryDataset) -> Vec<Value> {
    parse_and_execute(query, data, &HashMap::new()).unwrap_or_else(|e| panic!("{query}: {e}"))
}

fn one(query: &str) -> Value {
    run(query, &InMemoryDataset::new()).remove(0)
}

#[test]
fn the_extremes_of_strings_are_the_first_and_last_in_order() {
    for (list, least, most) in [
        (
            r#"["2026-03-01", "2025-12-31", "2026-02-10"]"#,
            json!("2025-12-31"),
            json!("2026-03-01"),
        ),
        (r#"["b", null, "a"]"#, json!("a"), json!("b")),
        (r#"["", "a"]"#, json!(""), json!("a")),
        // Code-point order, as SORT without COLLATE.
        (r#"["é", "z", "Z"]"#, json!("Z"), json!("é")),
        ("[true, false]", json!(false), json!(true)),
        ("[[2], [1, 5], [1]]", json!([1]), json!([2])),
        // Across types: bool < number < string < array < object.
        (r#"["a", 7, true, [0], {}]"#, json!(true), json!({})),
        (r#"["n/a", 3, 12]"#, json!(3), json!("n/a")),
        ("[null, null]", json!(null), json!(null)),
        ("[]", json!(null), json!(null)),
    ] {
        assert_eq!(one(&format!("RETURN MIN({list})")), least, "MIN({list})");
        assert_eq!(one(&format!("RETURN MAX({list})")), most, "MAX({list})");
        let ends = one(&format!(
            "LET kept = (FOR x IN {list} FILTER x != null SORT x RETURN x) \
             RETURN [FIRST(kept), LAST(kept)]"
        ));
        assert_eq!(ends, json!([least, most]), "SORT of {list}");
    }
    assert_eq!(one("RETURN MAX(\"text\")"), json!(null));
}

#[test]
fn a_group_reports_its_latest_date() {
    let data = InMemoryDataset::new().with_collection(
        "events",
        vec![
            json!({"kind": "a", "at": "2026-01-05T10:00:00Z"}),
            json!({"kind": "a", "at": "2026-03-01T00:00:00Z"}),
            json!({"kind": "a"}),
            json!({"kind": "b", "at": null}),
        ],
    );
    assert_eq!(
        run(
            "FOR e IN events COLLECT kind = e.kind \
             AGGREGATE first = MIN(e.at), last = MAX(e.at), total = SUM(e.at), mean = AVG(e.at) \
             INTO all = e.at SORT kind \
             RETURN [kind, first, last, first == MIN(all), last == MAX(all), total, mean]",
            &data,
        ),
        vec![
            json!([
                "a",
                "2026-01-05T10:00:00Z",
                "2026-03-01T00:00:00Z",
                true,
                true,
                0.0,
                null
            ]),
            json!(["b", null, null, true, true, 0.0, null]),
        ]
    );
}
