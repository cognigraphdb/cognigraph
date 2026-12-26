//! A join whose bounds come from the rows before it reads only the documents
//! within them, and pairs each row with those of its own bounds:
//! `EXPLAIN ANALYZE` reports how many were read, for how many ranges, through
//! which index, and how many pairs were made.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend, IndexDef, IndexType};
use cognigraph_native::NativeBackend;
use cognigraph_query::{ExecutionBudget, QueryMode, parse_and_execute_backend_with_options};
use serde_json::{Value, json};

/// 50 of them may be read one by one.
const ORDERS: usize = 400;

fn index(fields: &[&str], unique: bool, sparse: bool) -> IndexDef {
    IndexDef {
        index_type: IndexType::Persistent,
        fields: fields.iter().map(ToString::to_string).collect(),
        unique,
        sparse,
        name: Some(format!("by_{}", fields.join("_"))),
    }
}

/// Order `n` has the total `n`, a day of its own as text and the team
/// `n % 4`; person `n` has the totals from `100 n` up to `100 n + 5`.
async fn seeded() -> NativeBackend {
    let backend = NativeBackend::new();
    for name in ["people", "orders", "shifts"] {
        backend
            .ensure_collection(name, CollectionType::Document)
            .await
            .unwrap();
    }
    for def in [
        index(&["t"], false, false),
        index(&["day"], false, true),
        index(&["code"], true, false),
        index(&["team", "u"], false, false),
    ] {
        backend.ensure_index("orders", &def).await.unwrap();
    }
    let people = (0..200)
        .map(|i| {
            json!({"_key": format!("p{i:03}"), "n": i, "low": i * 100, "high": i * 100 + 5,
                   "from": format!("d{:03}", i * 100), "until": format!("d{:03}", i * 100 + 5),
                   "none": null, "text": "a", "flag": true, "list": [1], "zero": 0,
                   "name": format!("name {i}"),
                   "spans": [{"a": i, "b": i + 2}, {"a": 300, "b": 301}]})
        })
        .collect();
    let orders = (0..ORDERS)
        .map(|i| {
            json!({"_key": format!("o{i:03}"), "t": i, "w": i, "u": i, "team": i % 4,
                   "day": format!("d{i:03}"), "code": i, "m": {"t": i}})
        })
        .collect();
    let shifts = (0..100)
        .map(|i| json!({"_key": format!("s{i:03}"), "starts": i, "ends": i + 3}))
        .collect();
    backend.bulk_insert("people", people).unwrap();
    backend.bulk_insert("orders", orders).unwrap();
    backend.bulk_insert("shifts", shifts).unwrap();
    backend
}

async fn run(backend: &NativeBackend, query: &str) -> Vec<Value> {
    backend
        .query(query, HashMap::new())
        .await
        .unwrap_or_else(|e| panic!("{query}: {e}"))
}

/// What the report says of the source `var` and of the rows its `FOR` made.
#[derive(Debug, PartialEq)]
struct Told {
    read: u64,
    pairs: u64,
    ranges: Value,
    lookup: Value,
}

async fn told(backend: &NativeBackend, var: &str, query: &str) -> Told {
    let report = run(backend, &format!("EXPLAIN ANALYZE {query}")).await;
    let part = |of: &str, is: &dyn Fn(&Value) -> bool| {
        let parts = report[0][of].as_array().unwrap();
        let found = parts.iter().find(|part| is(part));
        found
            .unwrap_or_else(|| panic!("{query}: no {var} in {parts:?}"))
            .clone()
    };
    let source = part("sources", &|source| source["var"] == json!(var));
    let stage = part("stages", &|stage| {
        stage["stage"]
            .as_str()
            .is_some_and(|name| name.trim().starts_with(&format!("FOR {var}")))
    });
    Told {
        read: source["rows"].as_u64().unwrap(),
        pairs: stage["rows"].as_u64().unwrap(),
        ranges: source.get("join_ranges").cloned().unwrap_or(Value::Null),
        lookup: source.get("lookup").cloned().unwrap_or(Value::Null),
    }
}

fn by(field: &str) -> Value {
    json!({"index": format!("by_{field}"), "field": field})
}

fn read_by(read: u64, pairs: u64, field: &str, ranges: u64) -> Told {
    Told {
        read,
        pairs,
        ranges: json!({ field: ranges }),
        lookup: by(field),
    }
}

/// Three people have five orders each; the query names them as `p`.
async fn of_three(backend: &NativeBackend, condition: &str) -> (Told, usize) {
    let query =
        format!("FOR p IN people FILTER p.n < 3 FOR o IN orders FILTER {condition} RETURN o.t");
    let rows = run(backend, &query).await.len();
    (told(backend, "o", &query).await, rows)
}

#[tokio::test]
async fn only_the_entries_within_the_bounds_are_read() {
    let backend = seeded().await;
    for (condition, field, rows) in [
        ("o.t >= p.low AND o.t < p.high", "t", 15),
        ("p.low <= o.t AND p.high > o.t", "t", 15),
        ("o.t > p.low AND o.t <= p.high", "t", 15),
        ("o.t >= p.low AND o.t <= p.high", "t", 18),
        ("o.t > p.low AND o.t < p.high", "t", 12),
        // Texts, and a sparse index: a document without the field is in no range.
        ("o.day >= p.from AND o.day < p.until", "day", 15),
        // A unique index is in order as well.
        ("o.code >= p.low AND o.code < p.high", "code", 15),
        // Bounds that are computed, and more than one on a side.
        ("o.t >= p.n * 100 AND o.t < p.n * 100 + 5", "t", 15),
        (
            "o.t >= p.low AND o.t >= p.low + 2 AND o.t < p.high AND o.t < 1000",
            "t",
            9,
        ),
    ] {
        let (told, found) = of_three(&backend, condition).await;
        assert_eq!(told, read_by(rows, rows, field, 3), "{condition}");
        assert_eq!(found as u64, rows, "{condition}");
    }
}

#[tokio::test]
async fn keys_are_read_between_bounds_too() {
    let backend = seeded().await;
    let query = r#"FOR x IN [{a: "o010", b: "o013"}, {a: "o390", b: "o392"}, {a: "o011", b: "o014"}]
        FOR o IN orders FILTER o._key >= x.a AND o._key < x.b RETURN o.t"#;
    let expected = Told {
        read: 6,
        pairs: 8,
        ranges: json!({"_key": 2}),
        lookup: json!({"index": "primary", "field": "_key"}),
    };
    assert_eq!(told(&backend, "o", query).await, expected);
    let rows = run(&backend, query).await;
    assert_eq!(json!(rows), json!([10, 11, 12, 390, 391, 11, 12, 13]));
}

/// The ranges of all the rows are joined where they meet, and a document that
/// several rows want is read once.
#[tokio::test]
async fn ranges_that_meet_are_one() {
    let backend = seeded().await;
    for (spans, ranges, read, pairs) in [
        (
            "[{a: 10, b: 20}, {a: 15, b: 25}, {a: 11, b: 12}]",
            1,
            15,
            21,
        ),
        ("[{a: 10, b: 20}, {a: 20, b: 25}]", 1, 15, 15),
        ("[{a: 10, b: 20}, {a: 21, b: 25}]", 2, 14, 14),
        ("[{a: 30, b: 32}, {a: 10, b: 12}, {a: 10, b: 12}]", 2, 4, 6),
    ] {
        let query =
            format!("FOR x IN {spans} FOR o IN orders FILTER o.t >= x.a AND o.t < x.b RETURN o.t");
        let expected = read_by(read, pairs, "t", ranges);
        assert_eq!(told(&backend, "o", &query).await, expected, "{spans}");
    }
    // An open bound on both sides leaves the value between them out.
    let query = "FOR x IN [{a: 10, b: 20}, {a: 20, b: 25}] FOR o IN orders FILTER o.t > x.a AND o.t < x.b RETURN o.t";
    assert_eq!(told(&backend, "o", query).await, read_by(13, 13, "t", 2));
}

#[tokio::test]
async fn one_bound_is_enough() {
    let backend = seeded().await;
    for (condition, read, pairs) in [
        ("o.t >= 390 + p.n", 10, 27),
        ("o.t < p.n", 2, 3),
        ("390 + p.n < o.t", 9, 24),
    ] {
        let (told, found) = of_three(&backend, condition).await;
        assert_eq!(told, read_by(read, pairs, "t", 1), "{condition}");
        assert_eq!(found as u64, pairs, "{condition}");
    }
}

/// A row whose bounds leave nothing reads nothing: the comparison is false
/// for every document.
#[tokio::test]
async fn a_row_without_a_range_reads_nothing() {
    let backend = seeded().await;
    for condition in [
        "o.t >= p.none AND o.t < p.high",
        "o.t >= p.low AND o.t < p.missing",
        "o.t >= p.text AND o.t < p.high",
        "o.t >= p.flag",
        "o.t >= p.list",
        "o.t < p.spans[0]",
        // Reversed, and equal with an open end.
        "o.t >= p.high AND o.t < p.low",
        "o.t >= p.low AND o.t < p.low",
        "o.t > p.low AND o.t <= p.low",
    ] {
        let (told, found) = of_three(&backend, condition).await;
        assert_eq!(told, read_by(0, 0, "t", 0), "{condition}");
        assert_eq!(found, 0, "{condition}");
    }
    let (told, found) = of_three(&backend, "o.t >= p.low AND o.t <= p.low").await;
    assert_eq!((told, found), (read_by(3, 3, "t", 3), 3));
}

/// Past an eighth of the collection it is scanned, and only what is within the
/// bounds of some row leaves the store. So it is without an index.
#[tokio::test]
async fn a_scan_leaves_out_what_no_row_wants() {
    let backend = seeded().await;
    for (query, read, pairs, ranges) in [
        // 45 documents in five ranges are 50 reads, 46 are too many.
        (
            "FOR x IN [0, 1, 2, 3, 4] FOR o IN orders FILTER o.t >= x * 50 AND o.t < x * 50 + 9 RETURN o.t",
            45,
            45,
            json!({"t": 5}),
        ),
        (
            "FOR x IN [0, 1, 2, 3, 4] FOR o IN orders FILTER o.t >= x * 50 AND o.t < x * 50 + 9 + FLOOR(x / 4) RETURN o.t",
            46,
            46,
            json!({"t": 5}),
        ),
        (
            "FOR p IN people FILTER p.n < 3 FOR o IN orders FILTER o.w >= p.low AND o.w < p.high RETURN o.t",
            15,
            15,
            json!({"w": 3}),
        ),
        (
            "FOR p IN people FILTER p.n < 3 FOR o IN orders FILTER o.m.t >= p.low AND o.m.t < p.high RETURN o.t",
            15,
            15,
            json!({"m.t": 3}),
        ),
    ] {
        let told = told(&backend, "o", query).await;
        assert_eq!((told.read, told.pairs), (read, pairs), "{query}");
        assert_eq!(told.ranges, ranges, "{query}");
        let lookup = if read == 45 { by("t") } else { Value::Null };
        assert_eq!(told.lookup, lookup, "{query}");
        assert_eq!(run(&backend, query).await.len() as u64, pairs, "{query}");
    }
    // 51 ranges are more than 400 orders allow: all are read, and every row
    // still gets those within its bounds only.
    let query = "FOR p IN people FILTER p.n <= 50 FOR o IN orders FILTER o.t >= p.n * 2 AND o.t < p.n * 2 + 1 RETURN o.t";
    let expected = Told {
        read: 400,
        pairs: 51,
        ranges: Value::Null,
        lookup: Value::Null,
    };
    assert_eq!(told(&backend, "o", query).await, expected);
}

/// The other conditions of the query go on narrowing what is read.
#[tokio::test]
async fn other_conditions_count_as_well() {
    let backend = seeded().await;
    // An index that has the field after one with `==`.
    let query = "FOR p IN people FILTER p.n < 3 FOR o IN orders FILTER o.team == 1 AND o.u >= p.low AND o.u < p.high RETURN o.t";
    let expected = Told {
        read: 3,
        pairs: 3,
        ranges: json!({"u": 3}),
        lookup: json!({"index": "by_team_u", "field": "team, u"}),
    };
    assert_eq!(told(&backend, "o", query).await, expected);
    // Constants on the same field, and on another.
    for (condition, read) in [
        ("o.t >= p.low AND o.t < p.high AND o.t > 102", 7),
        ("o.t >= p.low AND o.t < p.high AND o.w != 101", 14),
        ("o.t >= p.low AND o.t < p.high AND p.n != 1", 10),
    ] {
        let (told, found) = of_three(&backend, condition).await;
        assert_eq!((told.read, told.pairs), (read, read), "{condition}");
        assert_eq!(told.lookup, by("t"), "{condition}");
        assert_eq!(found as u64, read, "{condition}");
    }
    // Two fields: shifts that are on at a time.
    let query =
        "FOR at IN [10, 50] FOR s IN shifts FILTER s.starts <= at AND s.ends > at RETURN s.starts";
    let told = told(&backend, "s", query).await;
    assert_eq!((told.read, told.pairs), (43, 6));
    assert_eq!(told.ranges, json!({"starts": 1, "ends": 1}));
    let rows = run(&backend, query).await;
    assert_eq!(json!(rows), json!([8, 9, 10, 48, 49, 50]));
}

/// The rows a subquery, a list and a page bring have bounds too.
#[tokio::test]
async fn bounds_come_from_wherever_rows_do() {
    let backend = seeded().await;
    for (query, read, pairs, ranges) in [
        (
            "FOR p IN people FILTER p.n < 3 LET found = (FOR o IN orders FILTER o.t >= p.low AND o.t < p.high RETURN o.t) RETURN found",
            15,
            15,
            3,
        ),
        // The subquery decorates a page: only its rows count.
        (
            "FOR p IN people LET found = (FOR o IN orders FILTER o.t >= p.low AND o.t < p.high RETURN o.t) SORT p.n LIMIT 2 RETURN found",
            10,
            10,
            2,
        ),
        (
            "FOR p IN people FILTER p.n < 3 FOR s IN p.spans FOR o IN orders FILTER o.t >= s.a AND o.t < s.b RETURN o.t",
            5,
            9,
            2,
        ),
        (
            "FOR p IN people FILTER p.n < 3 LET low = p.low + 1 FOR o IN orders FILTER o.t >= low AND o.t < p.high RETURN o.t",
            12,
            12,
            3,
        ),
    ] {
        let expected = read_by(read, pairs, "t", ranges);
        assert_eq!(told(&backend, "o", query).await, expected, "{query}");
    }
}

/// Of two bounds one may be known before the query runs: it limits what is
/// read, and both which documents a row is paired with.
#[tokio::test]
async fn a_bound_known_late_leaves_the_other() {
    let backend = seeded().await;
    let query = "FOR p IN people FILTER p.n == 3 LET d = DOCUMENT(p._id) \
         FOR o IN orders FILTER o.t >= p.low + 60 AND o.t < d.high + 60 RETURN o.t";
    assert_eq!(told(&backend, "o", query).await, read_by(40, 5, "t", 1));
}

/// A bound that is known only when the query runs says nothing of what to
/// read, and still which documents a row is paired with.
#[tokio::test]
async fn a_bound_known_late_pairs_all_the_same() {
    let backend = seeded().await;
    for query in [
        "FOR p IN people FILTER p.n < 3 LET d = DOCUMENT(p._id) FOR o IN orders FILTER o.t >= d.low AND o.t < d.high RETURN o.t",
        "FOR p IN people FILTER p.n < 3 LET lows = (FOR q IN people FILTER q.n == p.n RETURN q.low) FOR o IN orders FILTER o.t >= lows[0] AND o.t < lows[0] + 5 RETURN o.t",
    ] {
        let expected = Told {
            read: 400,
            pairs: 15,
            ranges: Value::Null,
            lookup: Value::Null,
        };
        assert_eq!(told(&backend, "o", query).await, expected, "{query}");
        assert_eq!(run(&backend, query).await.len(), 15, "{query}");
    }
}

/// What a join is charged for is the pairs that match, not every pair there
/// is.
#[tokio::test]
async fn a_join_is_charged_for_the_pairs_within_the_bounds() {
    let backend = seeded().await;
    let budget = |rows| ExecutionBudget {
        max_intermediate_rows: Some(rows),
        ..ExecutionBudget::default()
    };
    // 200 people, of whom four have orders, and 400 orders: 220 rows, where
    // all pairs would be 80,200.
    let query = "FOR p IN people FOR o IN orders FILTER o.w >= p.low AND o.w < p.high RETURN o.t";
    let ask = async |rows| {
        let none = HashMap::new();
        let mode = QueryMode::ReadOnly;
        parse_and_execute_backend_with_options(query, &backend, &none, mode, budget(rows)).await
    };
    assert_eq!(ask(220).await.unwrap().len(), 20);
    ask(219).await.unwrap_err();
}

/// A condition before the bounds keeps them from being computed for a row, as
/// it does where every pair is tested. A bound nothing guards still fails.
#[tokio::test]
async fn a_bound_that_cannot_be_computed_is_left_to_the_filter() {
    let backend = seeded().await;
    let rows = r#"[{n: "x"}, {n: 1}, {n: 3}]"#;
    for condition in [
        r#"x.n != "x" AND o.t >= x.n * 2 AND o.t < x.n * 2 + 1"#,
        r#"x.n != "x" AND o.t == x.n * 2"#,
        r#"x.n != "x" AND o.w == x.n * 2"#,
        r#"x.n != "x" AND o.t IN [x.n * 2]"#,
    ] {
        let query = format!("FOR x IN {rows} FOR o IN orders FILTER {condition} RETURN o.t");
        let found = run(&backend, &query).await;
        assert_eq!(json!(found), json!([2, 6]), "{condition}");
    }
    for condition in ["o.t >= x.n * 2 AND o.t < x.n * 2 + 1", "o.t == x.n * 2"] {
        let query = format!("FOR x IN {rows} FOR o IN orders FILTER {condition} RETURN o.t");
        backend.query(&query, HashMap::new()).await.unwrap_err();
    }
}

#[tokio::test]
async fn explain_names_the_index_a_range_can_use() {
    let backend = seeded().await;
    for (condition, join, lookup) in [
        ("o.t >= p.low AND o.t < p.high", json!(["t"]), by("t")),
        ("o.t > p.low", json!(["t"]), by("t")),
        (
            "o._key > p.name",
            json!(["_key"]),
            json!({"index": "primary", "field": "_key"}),
        ),
        ("o.w > p.low", json!(["w"]), Value::Null),
        (
            "o.team == 1 AND o.u < p.high",
            json!(["u"]),
            json!({"index": "by_team_u", "field": "team, u"}),
        ),
        // An equality is looked up first.
        (
            "o.t > p.low AND o.code == p.n",
            json!(["code", "t"]),
            by("code"),
        ),
        ("o.t != p.low", Value::Null, Value::Null),
        ("o.t >= DOCUMENT(p._id).low", Value::Null, Value::Null),
    ] {
        let query = format!("EXPLAIN FOR p IN people FOR o IN orders FILTER {condition} RETURN o");
        let source = run(&backend, &query).await[0]["sources"][1].clone();
        let part = |name: &str| source.get(name).cloned().unwrap_or(Value::Null);
        assert_eq!(part("join"), join, "{condition}");
        assert_eq!(part("lookup"), lookup, "{condition}");
        assert_eq!(part("join_ranges"), Value::Null, "{condition}");
    }
}

/// A write reads what it joins the same way.
#[tokio::test]
async fn a_write_stores_what_is_within_the_bounds() {
    let backend = seeded().await;
    let query = "FOR p IN people FILTER p.n < 3 LET found = (FOR o IN orders FILTER o.t >= p.low AND o.t < p.high RETURN o.t) UPDATE p._key WITH { found } IN people RETURN NEW.found";
    let expected: Vec<Value> = (0..3).map(|n| (n * 100..n * 100 + 5).collect()).collect();
    let (none, mode) = (HashMap::new(), QueryMode::ReadWrite);
    let budget = ExecutionBudget::default();
    let written = parse_and_execute_backend_with_options(query, &backend, &none, mode, budget);
    assert_eq!(written.await.unwrap(), expected);
    let stored = "FOR p IN people FILTER p.found != null RETURN p.found";
    assert_eq!(run(&backend, stored).await, expected);
}
