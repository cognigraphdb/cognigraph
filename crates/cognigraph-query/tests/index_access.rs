//! `expr[index]`: an element of an array by position, a field of an object by
//! name. What is not there is null, as for a missing field.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, MAX_EXPRESSION_DEPTH, parse_and_execute, parse_query};
use serde_json::{Value, json};

fn data() -> InMemoryDataset {
    InMemoryDataset::new()
        .with_collection(
            "c",
            vec![
                json!({"_key": "a", "_id": "c/a", "tags": ["x", "y", "z"], "at": 1, "field": "tags", "m": {"k-1": [10, 20]}}),
                json!({"_key": "b", "tags": ["q"], "at": 0, "field": "at", "m": null}),
                json!({"_key": "d", "at": "0"}),
            ],
        )
        .with_collection(
            "t",
            vec![json!({"tag": "x", "n": 1}), json!({"tag": "q", "n": 2})],
        )
}

fn binds() -> HashMap<String, Value> {
    HashMap::from([
        ("i".to_string(), json!(-1)),
        ("key".to_string(), json!("tags")),
        ("list".to_string(), json!([5, 6])),
        ("map".to_string(), json!({"a-b": 9})),
    ])
}

/// Bind variables are matched strictly, so only the ones named are passed.
fn run(query: &str) -> Vec<Value> {
    let named = parse_query(query).unwrap_or_else(|e| panic!("{query}: {e}"));
    let mut given = binds();
    given.retain(|name, _| named.bind_vars.contains(name));
    parse_and_execute(query, &data(), &given).unwrap_or_else(|e| panic!("{query}: {e}"))
}

#[test]
fn an_element_is_read_by_position() {
    for (expr, expected) in [
        ("[1, 2, 3][0]", json!(1)),
        ("[1, 2, 3][2]", json!(3)),
        ("[1, 2, 3][3]", json!(null)),
        ("[1, 2, 3][-1]", json!(3)),
        ("[1, 2, 3][-3]", json!(1)),
        ("[1, 2, 3][-4]", json!(null)),
        ("[][0]", json!(null)),
        // A fraction is cut off, as in SLICE and SUBSTRING.
        ("[1, 2, 3][1.9]", json!(2)),
        ("[1, 2, 3][-0.5]", json!(1)),
        ("[1, 2, 3][2.0]", json!(3)),
        ("[1, 2, 3][9223372036854775807]", json!(null)),
        ("[1, 2, 3][18446744073709551615]", json!(null)),
        ("[1, 2, 3][-9223372036854775808]", json!(null)),
        ("[1, 2, 3][1 + 1]", json!(3)),
        ("[[1], [2, 3]][1][-1]", json!(3)),
        ("SPLIT(\"a,b\", \",\")[1]", json!("b")),
        ("(true ? [7] : [8])[0]", json!(7)),
        ("@list[@i]", json!(6)),
        ("[9007199254740993, 1.0][0]", json!(9007199254740993u64)),
    ] {
        let query = format!("RETURN {expr}");
        let rows = run(&query);
        assert_eq!(rows[0].to_string(), expected.to_string(), "{query}");
    }
}

#[test]
fn a_field_is_read_by_name() {
    for (expr, expected) in [
        ("{ a: 1 }[\"a\"]", json!(1)),
        ("{ a: 1 }[\"b\"]", json!(null)),
        ("{ a: { b: 2 } }[\"a\"][\"b\"]", json!(2)),
        ("{ a: { b: 2 } }[\"a\"].b", json!(2)),
        ("{ ab: 3 }[CONCAT(\"a\", \"b\")]", json!(3)),
        ("@map[\"a-b\"]", json!(9)),
        ("{ \"0\": 1 }[\"0\"]", json!(1)),
    ] {
        let query = format!("RETURN {expr}");
        assert_eq!(run(&query), [expected], "{query}");
    }
}

#[test]
fn a_mismatch_of_types_is_null() {
    for expr in [
        "[1, 2][\"0\"]",
        "[1, 2][null]",
        "[1, 2][true]",
        "[1, 2][[0]]",
        "{ \"0\": 1 }[0]",
        "{ a: 1 }[null]",
        "\"text\"[0]",
        "5[0]",
        "null[0]",
        "null[\"a\"]",
    ] {
        let query = format!("RETURN {expr}");
        assert_eq!(run(&query), [json!(null)], "{query}");
    }
}

#[test]
fn an_index_reads_the_row() {
    for (query, expected) in [
        (
            "FOR d IN c SORT d._key RETURN d.tags[0]",
            json!(["x", "q", null]),
        ),
        (
            "FOR d IN c SORT d._key RETURN d.tags[d.at]",
            json!(["y", "q", null]),
        ),
        (
            "FOR d IN c SORT d._key RETURN d[d.field]",
            json!([["x", "y", "z"], 0, null]),
        ),
        (
            "FOR d IN c SORT d._key RETURN d[@key][@i]",
            json!(["z", "q", null]),
        ),
        (
            "FOR d IN c FILTER d.m[\"k-1\"][1] == 20 RETURN d._key",
            json!(["a"]),
        ),
        (
            "FOR d IN c FOR t IN t FILTER t.tag == d.tags[0] SORT t.n RETURN [d._key, t.n]",
            json!([["a", 1], ["b", 2]]),
        ),
        (
            "FOR d IN c SORT d.tags[-1] RETURN d._key",
            json!(["d", "b", "a"]),
        ),
        (
            "FOR d IN c COLLECT n = d.tags[0] INTO g = d.tags[1] SORT n RETURN [n, g]",
            json!([[null, [null]], ["q", [null]], ["x", ["y"]]]),
        ),
        (
            "FOR d IN c LET hits = (FOR t IN t FILTER t.tag == d.tags[0] RETURN t.n) SORT d._key \
             RETURN hits[0]",
            json!([1, 2, null]),
        ),
        (
            "FOR d IN c SORT d._key RETURN d.tags[LENGTH((FOR t IN t RETURN 1))]",
            json!(["z", null, null]),
        ),
        (
            "FOR d IN c SORT d._key RETURN (FOR t IN t SORT t.n DESC RETURN t)[0].tag",
            json!(["q", "q", "q"]),
        ),
        (
            "RETURN DOCUMENT(\"c/a\").tags[DOCUMENT(\"c/a\").at]",
            json!(["y"]),
        ),
        ("RETURN DOCUMENT(\"c/a\")[\"m\"][\"k-1\"][0]", json!([10])),
    ] {
        // `t` names both the collection and its row above; the row needs its own.
        let query = query
            .replace("FOR t IN t", "FOR u IN t")
            .replace("t.tag", "u.tag")
            .replace("t.n", "u.n")
            .replace("RETURN t)", "RETURN u)");
        assert_eq!(Value::Array(run(&query)), expected, "{query}");
    }
}

/// An error in the index is an error of the query, whatever the base is.
#[test]
fn an_index_is_always_evaluated() {
    for expr in ["null[\"a\" + 1]", "[1][\"a\" - 1]"] {
        let query = format!("RETURN {expr}");
        assert!(
            parse_and_execute(&query, &data(), &HashMap::new()).is_err(),
            "{query}"
        );
    }
}

#[test]
fn an_unknown_name_in_an_index_is_refused() {
    for query in [
        "FOR d IN c RETURN d.tags[x]",
        "FOR d IN c RETURN x[0]",
        "FOR d IN c RETURN d.tags[NO_SUCH(1)]",
        "FOR d IN c COLLECT k = d.at RETURN k[d.at]",
        "RETURN [1][]",
        "RETURN [1][0, 1]",
        "RETURN [1][0",
    ] {
        assert!(
            parse_and_execute(query, &data(), &HashMap::new()).is_err(),
            "{query}"
        );
    }
}

#[test]
fn a_chain_of_accesses_is_bounded() {
    let deepest = MAX_EXPRESSION_DEPTH - 2;
    let query = |n: usize| format!("RETURN [1]{}", "[0]".repeat(n));
    assert!(parse_query(&query(deepest)).is_ok());
    assert!(parse_query(&query(MAX_EXPRESSION_DEPTH + 1)).is_err());
}
