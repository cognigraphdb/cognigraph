//! `list[*]` and what follows it: the same as a subquery that reads each
//! element, wherever an expression may stand.

use std::collections::HashMap;

use cognigraph_query::{
    InMemoryDataset, MAX_EXPRESSION_DEPTH, parse_and_execute, parse_query, validate_query,
};
use serde_json::{Value, json};

fn data() -> InMemoryDataset {
    InMemoryDataset::new()
        .with_collection(
            "orders",
            vec![
                json!({"_key": "a", "_id": "orders/a", "at": 1, "items": [
                    {"name": "pen", "tags": ["x", "y"], "maker": {"name": "Ann"}, "of": [{"n": 1}, {"n": 2}]},
                    {"name": "ink", "tags": [], "maker": null, "of": []},
                    {"tags": null, "maker": "Bob", "of": [{}]},
                ]}),
                json!({"_key": "b", "at": 0, "items": []}),
                json!({"_key": "c", "at": 0}),
                json!({"_key": "d", "at": 0, "items": [1, "s", null, [{"name": "inner"}], {"name": null}]}),
                json!({"_key": "e", "at": 0, "items": null}),
            ],
        )
        .with_collection(
            "odd",
            vec![
                json!({"_key": "object", "items": {"name": "pen"}}),
                json!({"_key": "text", "items": "pen"}),
                json!({"_key": "number", "items": 5}),
                json!({"_key": "bool", "items": true}),
            ],
        )
        .with_collection(
            "stock",
            vec![json!({"name": "pen", "n": 3}), json!({"name": "cap", "n": 4})],
        )
}

/// Bind variables are matched strictly, so only the ones named are passed.
fn run(query: &str) -> Vec<Value> {
    let named = parse_query(query).unwrap_or_else(|e| panic!("{query}: {e}"));
    let mut given = HashMap::from([
        ("list".to_string(), json!([{"name": "pen"}, {"name": 7}, 1])),
        ("field".to_string(), json!("name")),
        ("i".to_string(), json!(-1)),
    ]);
    given.retain(|name, _| named.bind_vars.contains(name));
    parse_and_execute(query, &data(), &given).unwrap_or_else(|e| panic!("{query}: {e}"))
}

/// An expansion in a row `d` of `orders`, and the subquery it stands for.
const FORMS: [(&str, &str); 14] = [
    ("d.items[*]", "(FOR x IN d.items RETURN x)"),
    ("d.items[*].name", "(FOR x IN d.items RETURN x.name)"),
    ("d.items[ * ] . name", "(FOR x IN d.items RETURN x.name)"),
    (
        "d.items[*].maker.name",
        "(FOR x IN d.items RETURN x.maker.name)",
    ),
    ("d.items[*][\"name\"]", "(FOR x IN d.items RETURN x.name)"),
    ("d.items[*][@field]", "(FOR x IN d.items RETURN x[@field])"),
    ("d.items[*].tags[0]", "(FOR x IN d.items RETURN x.tags[0])"),
    (
        "d.items[*].tags[d.at]",
        "(FOR x IN d.items RETURN x.tags[d.at])",
    ),
    ("d.items[*][0]", "(FOR x IN d.items RETURN x[0])"),
    ("d[\"items\"][*].name", "(FOR x IN d.items RETURN x.name)"),
    (
        "d.items[*].of[*].n",
        "(FOR x IN d.items LET y = (FOR o IN x.of RETURN o.n) RETURN y)",
    ),
    (
        "d.items[*].of[*]",
        "(FOR x IN d.items LET y = (FOR o IN x.of RETURN o) RETURN y)",
    ),
    (
        "d.items[*].tags[LENGTH(d.items[*].name) - 2]",
        "(FOR x IN d.items LET n = LENGTH((FOR y IN d.items RETURN y.name)) RETURN x.tags[n - 2])",
    ),
    ("@list[*].name", "(FOR x IN @list RETURN x.name)"),
];

/// Rows whose `items` a subquery can read in every form.
const ROWS: &str = "FOR d IN orders FILTER d._key != \"d\"";

#[test]
fn an_expansion_gives_what_the_subquery_gives() {
    for (expansion, subquery) in FORMS {
        let expected = run(&format!("{ROWS} SORT d._key RETURN {subquery}"));
        assert_eq!(expected.len(), 4);
        let query = format!("{ROWS} SORT d._key RETURN {expansion}");
        assert_eq!(run(&query), expected, "{query}");
        let query = format!("{ROWS} LET all = {expansion} SORT d._key RETURN all");
        assert_eq!(run(&query), expected, "{query}");
    }
}

#[test]
fn it_stands_wherever_an_expression_does() {
    for (expansion, subquery) in FORMS {
        for around in [
            "FOR d IN orders FILTER d._key != \"d\" FILTER LENGTH(@@) > 1 SORT d._key RETURN d._key",
            "FOR d IN orders FILTER d._key != \"d\" FILTER \"pen\" IN @@ SORT d._key RETURN d._key",
            "FOR d IN orders FILTER d._key != \"d\" SORT LENGTH(@@) DESC, d._key RETURN d._key",
            "FOR d IN orders FILTER d._key != \"d\" COLLECT k = @@ WITH COUNT INTO n SORT n, LENGTH(k) RETURN [k, n]",
            "FOR d IN orders FILTER d._key != \"d\" COLLECT AGGREGATE m = MAX(LENGTH(@@)) RETURN m",
            "FOR d IN orders FILTER d._key != \"d\" LET v = @@ COLLECT k = d.at INTO g = v SORT k RETURN g",
            "FOR d IN orders FILTER d._key != \"d\" SORT d._key RETURN { all: @@, first: @@[0], n: [LENGTH(@@)] }",
            "FOR d IN orders FILTER d._key != \"d\" FOR y IN @@ SORT d._key RETURN [d._key, y]",
            "FOR d IN orders FILTER d._key != \"d\" SORT d._key RETURN LENGTH(@@) == 0 ? \"none\" : @@",
            "FOR d IN orders FILTER d._key != \"d\" LET s = (FOR u IN stock FILTER u.name IN @@ RETURN u.n) SORT d._key RETURN s",
            "FOR d IN orders FILTER d._key != \"d\" FOR u IN stock FILTER u.name IN @@ SORT d._key RETURN [d._key, u.n]",
        ] {
            let query = around.replace("@@[0]", &format!("({expansion})[0]"));
            let query = query.replace("@@", expansion);
            let expected = around.replace("@@", subquery);
            assert_eq!(run(&query), run(&expected), "{query}");
        }
    }
}

/// Where a subquery cannot stand.
#[test]
fn it_stands_in_into_and_beside_an_aggregate() {
    let query = "FOR d IN orders COLLECT k = d.at INTO g = d.items[*].name SORT k DESC RETURN g";
    let names = json!([["pen", "ink", null]]);
    assert_eq!(run(query)[0], names);
    let query =
        "FOR d IN orders COLLECT AGGREGATE all = UNIQUE(d.items[*].tags) RETURN LENGTH(all)";
    assert_eq!(run(query), [json!(3)]);
}

#[test]
fn elements_of_any_kind_are_read() {
    let of_d = |expr: &str| {
        run(&format!(
            "FOR d IN orders FILTER d._key == \"d\" RETURN {expr}"
        ))
    };
    assert_eq!(
        of_d("d.items[*]"),
        [json!([1, "s", null, [{"name": "inner"}], {"name": null}])]
    );
    assert_eq!(
        of_d("d.items[*].name"),
        [json!([null, null, null, null, null])]
    );
    assert_eq!(
        of_d("d.items[*][0].name"),
        [json!([null, null, null, "inner", null])]
    );
    // The inner list exists only where the element is one.
    assert_eq!(
        of_d("d.items[*][*].name"),
        [json!([[], [], [], ["inner"], []])]
    );
}

/// As `IN` finds nothing in it and an index gives null.
#[test]
fn what_is_no_array_expands_to_an_empty_one() {
    let query = "FOR d IN odd RETURN [d.items[*], d.items[*].name, d[*], d.none[*].name]";
    assert_eq!(run(query), vec![json!([[], [], [], []]); 4]);
    assert_eq!(
        run("RETURN [null[*], 5[*].a, \"s\"[*], true[*][0]]"),
        [json!([[], [], [], []])]
    );
}

#[test]
fn any_value_can_be_expanded() {
    for (expr, expected) in [
        ("[1, 2][*]", json!([1, 2])),
        ("[][*].a", json!([])),
        ("[{ a: 1 }, { a: [2] }][*].a", json!([1, [2]])),
        ("[[1, 2], [3], []][*][-1]", json!([2, 3, null])),
        ("[[1, 2], [3], []][*][@i]", json!([2, 3, null])),
        ("[[[1], [2, 3]], [[4]]][*][*][0]", json!([[1, 2], [4]])),
        ("SPLIT(\"a,b\", \",\")[*]", json!(["a", "b"])),
        ("(true ? [{ a: 1 }] : [])[*].a", json!([1])),
        (
            "DOCUMENT(\"orders/a\").items[*].name",
            json!(["pen", "ink", null]),
        ),
        (
            "DOCUMENT([\"orders/a\", \"orders/z\"])[*].at",
            json!([1, null]),
        ),
        (
            "(FOR s IN stock SORT s.n RETURN s)[*].name",
            json!(["pen", "cap"]),
        ),
        ("[1, 2][(FOR s IN stock RETURN s)[*].n[0]]", json!(null)),
        ("LENGTH([1, 2, 3][*]) * 2", json!(6)),
        // Parentheses end what is read of each element.
        ("([{ a: [1, 2] }, { a: [3] }][*].a)[0]", json!([1, 2])),
        ("([{ a: 1 }, { a: 2 }][*].a)[-1]", json!(2)),
        ("([{ a: 1 }, { a: 2 }][*]).a", json!(null)),
        ("([{ a: [1] }][*].a)[*][0]", json!([1])),
    ] {
        let query = format!("RETURN {expr}");
        assert_eq!(run(&query), [expected], "{query}");
    }
}

/// A list held once for the query, tested by every row.
#[test]
fn an_expanded_list_can_be_searched() {
    for list in [
        "allowed[*].name",
        "@list[*].name",
        "@list[*][@field]",
        "wrapped.list[*].name",
        "nested[*][*][0]",
        "(FOR q IN stock RETURN q)[*].name",
        "[{ name: \"pen\" }][*].name",
    ] {
        let query = format!(
            "LET allowed = (FOR a IN stock RETURN a) \
             LET wrapped = {{ list: (FOR w IN stock RETURN w) }} \
             LET nested = (FOR n IN stock RETURN [[n.name]]) \
             FOR s IN stock SORT s.n \
             RETURN [s.name IN {list}, \"cap\" IN {list}, 7 IN {list}, s.name NOT IN {list}]"
        );
        let expected = query.replace(list, &format!("({list})"));
        let names = run(&format!(
            "LET allowed = (FOR a IN stock RETURN a) \
             LET wrapped = {{ list: (FOR w IN stock RETURN w) }} \
             LET nested = (FOR n IN stock RETURN [[n.name]]) RETURN {list}"
        ));
        let holds = |name: Value| match &names[0] {
            Value::Array(all) if list.starts_with("nested") => all.contains(&json!([name])),
            Value::Array(all) => all.contains(&name),
            other => panic!("{other}"),
        };
        let rows: Vec<Value> = ["pen", "cap"]
            .map(|name| {
                let found = holds(json!(name));
                json!([found, holds(json!("cap")), holds(json!(7)), !found])
            })
            .to_vec();
        if !list.starts_with("nested") {
            assert_eq!(run(&query), rows, "{query}");
        }
        assert_eq!(run(&query), run(&expected), "{query}");
    }
}

/// The list differs from row to row, though it is one expression.
#[test]
fn a_searched_list_follows_its_row() {
    let query = "FOR d IN orders FILTER d._key IN [\"a\", \"b\"] LET own = d.items \
                 SORT d._key RETURN [\"pen\" IN own[*].name, \"pen\" IN d.items[*].name]";
    assert_eq!(run(query), [json!([true, true]), json!([false, false])]);
}

#[test]
fn names_in_and_under_it_are_checked() {
    for query in [
        "FOR d IN orders RETURN e.items[*]",
        "FOR d IN orders RETURN e[*].name",
        "FOR d IN orders RETURN d.items[*][e]",
        "FOR d IN orders RETURN d.items[*][NO_SUCH(1)]",
        "FOR d IN orders COLLECT k = d.at RETURN d.items[*].name",
    ] {
        let parsed = parse_query(query).unwrap_or_else(|e| panic!("{query}: {e}"));
        assert!(validate_query(&parsed).is_err(), "{query}");
    }
}

/// An error in what is read of an element is an error of the query.
#[test]
fn an_error_under_it_is_reported() {
    let query = "RETURN [1][*][\"a\" + 1]";
    assert!(parse_and_execute(query, &data(), &HashMap::new()).is_err());
}

#[test]
fn a_chain_of_expansions_is_bounded() {
    let query = |n: usize| format!("RETURN [1]{}", "[*]".repeat(n));
    assert!(parse_query(&query(MAX_EXPRESSION_DEPTH - 2)).is_ok());
    assert!(parse_query(&query(MAX_EXPRESSION_DEPTH + 1)).is_err());
}

/// As in the subquery, what no element asks for is not computed.
#[test]
fn an_index_after_it_is_computed_only_for_an_element() {
    let bad = "1 + \"x\"";
    for list in ["[]", "null", "5"] {
        let query = format!("LET list = {list} RETURN list[*][{bad}]");
        assert_eq!(run(&query), [json!([])], "{query}");
    }
    let query = format!("RETURN [[], []][*][*][{bad}]");
    assert_eq!(run(&query), [json!([[], []])]);
    let query = format!("RETURN [1][*][{bad}]");
    assert!(parse_and_execute(&query, &data(), &HashMap::new()).is_err());
}

/// Each index has its own value, also inside another one.
#[test]
fn several_indexes_after_it_are_told_apart() {
    let rows = "LET grid = [[[1, 2], [3, 4]], [[5, 6], [7, 8]]] FOR a IN [0, 1] FOR b IN [0, 1] ";
    for (expansion, expected) in [
        ("grid[*][a][b]", json!([[1, 5], [2, 6], [3, 7], [4, 8]])),
        (
            "[grid][*][a][*][b]",
            json!([[[1, 3]], [[2, 4]], [[5, 7]], [[6, 8]]]),
        ),
        (
            "grid[*][*][b]",
            json!([
                [[1, 3], [5, 7]],
                [[2, 4], [6, 8]],
                [[1, 3], [5, 7]],
                [[2, 4], [6, 8]]
            ]),
        ),
        (
            "grid[*][([[a, b], [b, a]][*][1])[0]][0]",
            json!([[1, 5], [3, 7], [1, 5], [3, 7]]),
        ),
    ] {
        let query = format!("{rows} RETURN {expansion}");
        assert_eq!(Value::Array(run(&query)), expected, "{query}");
    }
}
