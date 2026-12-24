//! An `OR` of equalities on one field is a list of values: the scan applies
//! it as it applies `IN`, and it keeps the rows the comparisons keep.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

fn data() -> InMemoryDataset {
    let keys = [
        json!("a"),
        json!("b"),
        json!(1),
        json!(1.0),
        json!(null),
        json!([1]),
        json!(true),
    ];
    let mut rows: Vec<Value> = keys
        .iter()
        .enumerate()
        .map(|(i, k)| json!({"_key": format!("r{i}"), "k": k, "m": {"k": k}, "n": i}))
        .collect();
    rows.push(json!({"_key": "r9", "n": 9}));
    InMemoryDataset::new().with_collection("c", rows)
}

fn run(query: &str, binds: Value) -> Vec<Value> {
    let binds: HashMap<String, Value> = serde_json::from_value(binds).unwrap();
    parse_and_execute(query, &data(), &binds).unwrap_or_else(|e| panic!("{query}: {e}"))
}

/// The pushdown of the only source of `FOR d IN c FILTER <filter> RETURN d`.
fn pushed(filter: &str) -> Value {
    let query = format!("EXPLAIN FOR d IN c FILTER {filter} RETURN d");
    run(&query, json!({}))[0]["sources"][0]["pushdown"].clone()
}

#[test]
fn equalities_on_one_field_become_one_list() {
    for (filter, predicates) in [
        (r#"d.k == "a" OR d.k == "b""#, json!([r#".k IN ["a","b"]"#])),
        (
            r#""a" == d.k OR d.k == @b OR d.k == -1"#,
            json!([r#".k IN ["a",@b,-1]"#]),
        ),
        (
            r#"d.k IN ["a", "b"] OR d.k == null"#,
            json!([r#".k IN ["a","b",null]"#]),
        ),
        (
            r#"d.k == "a" OR (d.k IN [@b, 1] OR d.k == [1])"#,
            json!([r#".k IN ["a",@b,1,[1]]"#]),
        ),
        (
            r#"(d.m.k == 1 OR d.m.k == 2) AND d.n > 1"#,
            json!([".m.k IN [1,2]", ".n > 1"]),
        ),
    ] {
        let pushdown = pushed(filter);
        assert_eq!(pushdown["predicates"], predicates, "{filter}");
        assert_eq!(pushdown["all_filters_pushed"], json!(true), "{filter}");
    }
}

#[test]
fn any_other_or_stays_with_the_query() {
    for filter in [
        r#"d.k == "a" OR d.n == 1"#,
        r#"d.k == "a" OR d.k > "b""#,
        r#"d.k == "a" OR d.k != "b""#,
        r#"d.k == "a" OR LOWER(d.k) == "b""#,
        r#"d.k == "a" OR d.k == d.n"#,
        r#"d.k == "a" OR NOT d.k == "b""#,
        r#"d.k == "a" OR d.m.k == "a""#,
        r#"d.k == "a" OR (d.k == "b" AND d.n == 1)"#,
        // Whether the bound value is a list is not known here.
        r#"d.k == "a" OR d.k IN @list"#,
        r#"d.k == "a" OR "b" IN d.k"#,
    ] {
        let pushdown = pushed(filter);
        assert_eq!(pushdown["predicates"], json!([]), "{filter}");
        assert_eq!(pushdown["all_filters_pushed"], json!(false), "{filter}");
    }
}

#[test]
fn the_rows_are_those_of_the_comparisons() {
    for (filter, kept) in [
        (r#"d.k == "a" OR d.k == "b""#, json!(["r0", "r1"])),
        ("d.k == 1 OR d.k == @t", json!(["r2", "r3", "r6"])),
        // A missing field reads as null.
        ("d.k == null OR d.k == [1.0]", json!(["r4", "r5", "r9"])),
        (r#"d.k == "x" OR d.k == "y""#, json!([])),
    ] {
        let query = format!("FOR d IN c FILTER {filter} RETURN d._key");
        let binds = if filter.contains("@t") {
            json!({"t": true})
        } else {
            json!({})
        };
        assert_eq!(json!(run(&query, binds)), kept, "{filter}");
    }
}

/// A long chain is flattened in one pass; the parser reads one this long.
#[test]
fn a_long_chain_is_one_list() {
    let terms: Vec<String> = (0..60).map(|i| format!("d.n == {i}")).collect();
    let pushdown = pushed(&terms.join(" OR "));
    let list: Vec<String> = (0..60).map(|i| i.to_string()).collect();
    assert_eq!(
        pushdown["predicates"],
        json!([format!(".n IN [{}]", list.join(","))])
    );
}
