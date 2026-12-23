//! `FILTER` and `LET` may follow a `COLLECT`, in any order and number. They
//! see the names the `COLLECT` makes and those bound after it, never the
//! variables of the rows it grouped, even where a name is used for both.

use std::collections::HashMap;

use cognigraph_query::planner::PlanOp;
use cognigraph_query::{
    ExecutionError, InMemoryDataset, ValidationError, parse_and_execute, parse_and_plan,
    parse_query, validate_query,
};
use serde_json::{Value, json};

fn data() -> InMemoryDataset {
    let doc = |key: &str, lang: Value, size: i64| json!({"_key": key, "_id": format!("docs/{key}"), "lang": lang, "size": size});
    InMemoryDataset::new()
        .with_collection("none", vec![])
        .with_collection(
            "docs",
            vec![
                doc("a", json!("en"), 5),
                doc("b", json!("de"), 1),
                doc("c", json!("en"), 7),
                doc("d", json!("fr"), 4),
                doc("e", json!("de"), 2),
                doc("f", json!("en"), 1),
                doc("g", json!(null), 9),
            ],
        )
        .with_collection(
            "langs",
            vec![
                json!({"_key": "en", "_id": "langs/en", "name": "English", "rank": 2}),
                json!({"_key": "de", "_id": "langs/de", "name": "Deutsch", "rank": 1}),
                json!({"_key": "fr", "_id": "langs/fr", "name": "Français", "rank": 3}),
            ],
        )
}

fn try_run(query: &str) -> Result<Vec<Value>, ExecutionError> {
    parse_and_execute(query, &data(), &HashMap::new())
}

fn run(query: &str) -> Value {
    Value::Array(try_run(query).unwrap_or_else(|e| panic!("{query}: {e}")))
}

fn invalid(query: &str) -> ValidationError {
    let parsed = parse_query(query).unwrap_or_else(|e| panic!("{query}: {e}"));
    validate_query(&parsed).expect_err(query)
}

#[test]
fn a_filter_keeps_the_groups_that_pass() {
    for (clauses, expected) in [
        (
            "COLLECT l = d.lang WITH COUNT INTO n FILTER n > 1 RETURN [l, n]",
            json!([["en", 3], ["de", 2]]),
        ),
        (
            "COLLECT l = d.lang AGGREGATE s = SUM(d.size) FILTER s < 5 RETURN l",
            json!(["de", "fr"]),
        ),
        (
            "COLLECT l = d.lang FILTER l != null RETURN l",
            json!(["en", "de", "fr"]),
        ),
        (
            "COLLECT l = d.lang INTO g = d.size FILTER 7 IN g RETURN g",
            json!([[5, 7, 1]]),
        ),
        (
            "COLLECT l = d.lang INTO g FILTER LENGTH(g) == 1 RETURN g[0].d._key",
            json!(["d", "g"]),
        ),
        (
            "COLLECT l = d.lang WITH COUNT INTO n FILTER n > 1 FILTER l > \"df\" RETURN l",
            json!(["en"]),
        ),
        (
            "COLLECT l = d.lang WITH COUNT INTO n FILTER n > 9 RETURN l",
            json!([]),
        ),
    ] {
        assert_eq!(
            run(&format!("FOR d IN docs {clauses}")),
            expected,
            "{clauses}"
        );
    }
}

#[test]
fn a_filter_answers_what_a_subquery_around_the_grouping_answers() {
    for condition in [
        "g.n > 1",
        "g.s / g.n >= 4",
        "g.l == null OR g.s == 3",
        "NOT g.l IN [\"en\", \"fr\"]",
        "g.missing == null",
        "g.l",
    ] {
        let around = format!(
            "FOR g IN (FOR d IN docs COLLECT l = d.lang AGGREGATE s = SUM(d.size) \
             WITH COUNT INTO n RETURN {{ l, s, n }}) FILTER {condition} RETURN [g.l, g.s, g.n]"
        );
        let after = format!(
            "FOR d IN docs COLLECT l = d.lang AGGREGATE s = SUM(d.size) WITH COUNT INTO n \
             LET g = {{ l, s, n }} FILTER {condition} RETURN [l, s, n]"
        );
        match (try_run(&around), try_run(&after)) {
            (Ok(around), Ok(after)) => assert_eq!(after, around, "{condition}"),
            (Err(around), Err(after)) => assert_eq!(after, around, "{condition}"),
            (around, after) => panic!("{condition}: {around:?} {after:?}"),
        }
    }
}

#[test]
fn a_let_is_computed_per_group_and_read_by_everything_after_it() {
    assert_eq!(
        run(
            "FOR d IN docs COLLECT l = d.lang AGGREGATE s = SUM(d.size) WITH COUNT INTO n \
             LET mean = s / n LET label = CONCAT(l, \"!\") FILTER mean > 1.5 \
             LET twice = mean * 2 FILTER twice < 18 SORT twice DESC, label \
             RETURN [label, mean, twice]"
        ),
        json!([["en!", 13.0 / 3.0, 26.0 / 3.0], ["fr!", 4.0, 8.0]])
    );
}

#[test]
fn a_filter_reads_only_what_is_bound_above_it() {
    assert_eq!(
        invalid("FOR d IN docs COLLECT l = d.lang FILTER x > 1 LET x = 2 RETURN l"),
        ValidationError::UnknownIdentifier("x".into())
    );
    assert_eq!(
        invalid("FOR d IN docs COLLECT l = d.lang LET l = 2 RETURN l"),
        ValidationError::DuplicateVariable("l".into())
    );
}

#[test]
fn the_one_group_of_a_grouping_without_a_key_can_be_dropped() {
    for source in ["FOR d IN none", "FOR d IN docs FILTER d.size > 100"] {
        let head = format!("{source} COLLECT AGGREGATE s = SUM(d.size) WITH COUNT INTO n");
        assert_eq!(run(&format!("{head} FILTER n > 0 RETURN s")), json!([]));
        assert_eq!(run(&format!("{head} FILTER n == 0 RETURN s")), json!([0.0]));
        assert_eq!(run(&format!("{head} LET m = n + 1 RETURN m")), json!([1]));
    }
    assert_eq!(
        run("FOR d IN docs COLLECT WITH COUNT INTO n FILTER n > 0 RETURN n"),
        json!([7])
    );
}

#[test]
fn a_condition_that_is_null_drops_the_group_and_one_of_another_kind_fails() {
    assert_eq!(
        run("FOR d IN docs COLLECT l = d.lang INTO g FILTER g.none RETURN l"),
        json!([])
    );
    assert_eq!(
        try_run("FOR d IN docs COLLECT l = d.lang WITH COUNT INTO n FILTER n RETURN l"),
        Err(ExecutionError::ExpectedBool)
    );
}

#[test]
fn sort_limit_and_distinct_come_after_the_filter() {
    let head = "FOR d IN docs COLLECT l = d.lang WITH COUNT INTO n FILTER l != null LET k = n == 2";
    assert_eq!(
        run(&format!("{head} SORT l LIMIT 1, 1 RETURN l")),
        json!(["en"])
    );
    assert_eq!(
        run(&format!("{head} RETURN DISTINCT k")),
        json!([false, true])
    );
}

/// The name of a row and that of a group are two variables, whatever the
/// condition on the group looks like.
#[test]
fn a_group_may_take_the_name_of_the_rows() {
    for (query, expected) in [
        (
            "FOR d IN docs COLLECT d = d.lang FILTER d == \"en\" RETURN d",
            json!(["en"]),
        ),
        (
            "FOR d IN docs FILTER d.size > 4 COLLECT d = { size: d.size } FILTER d.size == 5 RETURN d",
            json!([{"size": 5}]),
        ),
        (
            "FOR d IN docs COLLECT d = { size: d.size - d.size } WITH COUNT INTO n FILTER d.size == 0 RETURN n",
            json!([7]),
        ),
        (
            "FOR d IN docs COLLECT l = d.lang WITH COUNT INTO d FILTER d == 2 RETURN [l, d]",
            json!([["de", 2]]),
        ),
        // One bound after the COLLECT, too.
        (
            "FOR d IN docs COLLECT l = d.lang LET d = { size: 5 } FILTER d.size == 5 AND l == \"fr\" RETURN d",
            json!([{"size": 5}]),
        ),
        (
            "FOR a IN docs FOR b IN langs FILTER b._key == a.lang \
             COLLECT a = b.name, b = { _key: a.size } FILTER b._key == 5 RETURN a",
            json!(["English"]),
        ),
    ] {
        assert_eq!(run(query), expected, "{query}");
    }
}

#[test]
fn a_variable_of_the_rows_is_refused_by_name() {
    let head = "FOR d IN docs LET x = d.size COLLECT l = d.lang WITH COUNT INTO n";
    for (clauses, name) in [
        ("FILTER d.size > 1 RETURN l", "d"),
        ("LET y = x RETURN l", "x"),
        ("SORT x RETURN l", "x"),
        ("RETURN [l, d]", "d"),
        (
            "LET s = (FOR e IN langs FILTER e._key == d.lang RETURN e) RETURN s",
            "d",
        ),
        ("RETURN LENGTH((FOR e IN langs RETURN x))", "x"),
        // Not the collection of that name either: nobody means that.
        ("LET s = (FOR e IN d RETURN e) RETURN s", "d"),
    ] {
        let query = format!("{head} {clauses}");
        let error = invalid(&query);
        assert_eq!(
            error,
            ValidationError::EndedAtCollect(name.into()),
            "{query}"
        );
        assert_eq!(
            error.to_string(),
            format!(
                "variable `{name}` ends at the COLLECT; after it only the names the COLLECT \
                 makes are in scope, so take the value along as a key, an aggregate or with INTO"
            )
        );
    }
    // A name nobody bound is reported as before.
    assert_eq!(
        invalid(&format!("{head} FILTER z > 1 RETURN l")),
        ValidationError::UnknownIdentifier("z".into())
    );
}

#[test]
fn in_a_subquery_the_enclosing_variables_end_there_as_well() {
    assert_eq!(
        invalid(
            "FOR a IN langs LET s = (FOR d IN docs COLLECT l = d.lang FILTER l == a._key RETURN l) \
             RETURN s"
        ),
        ValidationError::EndedAtCollect("a".into())
    );
    // Taken along it can be compared, and each enclosing row has its own.
    assert_eq!(
        run(
            "FOR a IN langs LET s = (FOR d IN docs COLLECT l = d.lang, own = a._key WITH COUNT INTO n \
             FILTER l == own LET m = n * 10 RETURN m) SORT a._key RETURN [a._key, s]"
        ),
        json!([["de", [20]], ["en", [30]], ["fr", [10]]])
    );
}

#[test]
fn a_subquery_runs_for_each_group() {
    let by_name = "(FOR x IN langs FILTER x._key == l RETURN x.name)";
    let head = "FOR d IN docs COLLECT l = d.lang WITH COUNT INTO n";
    for (clauses, expected) in [
        (
            format!("LET names = {by_name} FILTER l != null SORT l RETURN [names, n]"),
            json!([[["Deutsch"], 2], [["English"], 3], [["Français"], 1]]),
        ),
        (
            format!("FILTER LENGTH({by_name}) == 0 RETURN [l, n]"),
            json!([[null, 1]]),
        ),
        (
            format!("SORT FIRST({by_name}) DESC RETURN l"),
            json!(["fr", "en", "de", null]),
        ),
        (
            format!("SORT l LIMIT 1, 2 RETURN {{ n, name: FIRST({by_name}) }}"),
            json!([{"n": 2, "name": "Deutsch"}, {"n": 3, "name": "English"}]),
        ),
        // One that reads no group.
        (
            "FILTER l == \"fr\" RETURN LENGTH((FOR x IN langs RETURN 1))".into(),
            json!([3]),
        ),
        // A name that ended may be bound again.
        (
            "FILTER l == \"fr\" RETURN (FOR d IN langs FILTER d.rank > n SORT d.rank RETURN d.name)"
                .into(),
            json!([["English", "Français"]]),
        ),
        // Grouping inside it, and a filter on those groups.
        (
            "FILTER l == \"en\" LET big = (FOR e IN docs FILTER e.lang == l \
             COLLECT size = e.size FILTER size > 1 SORT size RETURN size) RETURN big"
                .into(),
            json!([[5, 7]]),
        ),
    ] {
        assert_eq!(run(&format!("{head} {clauses}")), expected, "{clauses}");
    }
}

#[test]
fn a_bare_into_after_a_collect_captures_only_what_is_in_scope() {
    assert_eq!(
        run("FOR d IN docs FILTER d.lang == \"fr\" COLLECT l = d.lang \
             LET s = (FOR x IN [1] COLLECT k = x INTO m RETURN m) RETURN s"),
        json!([[[{"l": "fr", "x": 1}]]])
    );
}

#[test]
fn a_document_is_looked_up_for_each_group() {
    assert_eq!(
        run(
            "FOR d IN docs COLLECT l = d.lang LET known = DOCUMENT(CONCAT(\"langs/\", l)) \
             FILTER known.rank > 1 SORT known.rank RETURN known.name"
        ),
        json!(["English", "Français"])
    );
}

#[test]
fn bind_variables_after_a_collect_are_required_like_any_other() {
    let query = "FOR d IN docs COLLECT l = d.lang WITH COUNT INTO n \
                 FILTER n >= @least LET x = @tag RETURN [l, x]";
    let bound = |binds: Value| {
        let binds: HashMap<String, Value> = serde_json::from_value(binds).unwrap();
        parse_and_execute(query, &data(), &binds)
    };
    assert_eq!(
        bound(json!({"least": 3, "tag": "t"})),
        Ok(vec![json!(["en", "t"])])
    );
    assert_eq!(
        bound(json!({})),
        Err(ExecutionError::MissingBindVariables("least, tag".into()))
    );
}

#[test]
fn subqueries_after_a_collect_nest_no_deeper_than_before_it() {
    let nested = |levels: usize| {
        (0..levels).fold("RETURN 1".to_string(), |inner, at| {
            format!("FOR a{at} IN [1] COLLECT k = a{at} LET s = ({inner}) RETURN s")
        })
    };
    assert_eq!(run(&nested(4)), json!([[[[[1]]]]]));
    assert_eq!(invalid(&nested(5)), ValidationError::SubqueryTooDeep(4));
    let search = "FOR d IN docs COLLECT l = d.lang \
                  LET s = (FOR h IN TEXT_SEARCH(docs, \"x\", [\"lang\"]) RETURN h) RETURN s";
    assert_eq!(
        invalid(search),
        ValidationError::SpecialSourceNotFirst("TEXT_SEARCH")
    );
}

#[test]
fn neither_for_nor_collect_can_follow() {
    for (clause, found) in [
        ("FOR x IN langs", "FOR"),
        ("COLLECT m = l", "COLLECT"),
        ("LET y = 1 FOR x IN langs", "FOR"),
        ("FILTER l == 1 COLLECT m = l", "COLLECT"),
    ] {
        let query = format!("FOR d IN docs COLLECT l = d.lang {clause} RETURN 1");
        let error = parse_query(&query).expect_err(&query).message;
        assert!(
            error.starts_with(&format!("unexpected `{found}`")),
            "{error}"
        );
        assert!(
            error.ends_with("LET, FILTER, SORT, LIMIT or RETURN"),
            "{query}: {error}"
        );
    }
    let error = parse_query("FOR d IN docs COLLECT l = d.lang FLITER l == 1 RETURN 1").unwrap_err();
    assert!(error.message.ends_with("did you mean `FILTER`?"), "{error}");
    // Nor a FILTER what comes after it.
    for clause in ["SORT l FILTER l == 1", "LIMIT 1 LET x = 1"] {
        let query = format!("FOR d IN docs COLLECT l = d.lang {clause} RETURN 1");
        assert!(parse_query(&query).is_err(), "{query}");
    }
}

/// The condition compares two groups. As one that joins the rows it would
/// leave only the documents of size 1.
#[test]
fn a_condition_on_two_groups_does_not_join_the_rows() {
    assert_eq!(
        run("FOR x IN [5, 1] FOR d IN docs \
             COLLECT d = { size: d.lang == \"en\" ? 1 : 0 }, x = x WITH COUNT INTO n \
             FILTER d.size == x RETURN n"),
        json!([3])
    );
}

/// A bare `INTO` keeps the variables it can see. Behind a `COLLECT` those are
/// the groups, so the subquery around it still runs once for all rows.
#[test]
fn a_bare_into_behind_a_collect_does_not_tie_the_subquery_to_the_row() {
    let inner = "(FOR x IN langs COLLECT k = x.name INTO g RETURN g)";
    for (body, expected) in [
        (
            format!("COLLECT l = d.lang LET y = {inner} RETURN y"),
            false,
        ),
        (format!("LET y = {inner} COLLECT l = y RETURN l"), true),
    ] {
        let query = format!("FOR p IN docs LET s = (FOR d IN docs {body}) RETURN [p, s]");
        let plan = parse_and_plan(&query).unwrap();
        let found = plan.body.iter().find_map(|op| match op {
            PlanOp::LetSubquery { correlated, .. } => Some(*correlated),
            _ => None,
        });
        assert_eq!(found, Some(expected), "{query}");
    }
}

/// What only decorates the result is worked out for the groups that are left.
#[test]
fn a_let_that_only_the_return_reads_runs_after_the_limit() {
    let query = "FOR d IN docs COLLECT l = d.lang WITH COUNT INTO n \
                 LET shown = CONCAT(l, \"?\") \
                 LET names = (FOR x IN langs FILTER x._key == l RETURN x.name) \
                 LET key = n * 10 SORT key DESC LIMIT 1 RETURN [shown, names, key]";
    assert_eq!(run(query), json!([["en?", ["English"], 30]]));
    let report = run(&format!("EXPLAIN ANALYZE {query}"));
    let stages: Vec<(String, Value)> = report[0]["stages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|stage| stage["depth"] == 0)
        .map(|stage| {
            (
                stage["stage"].as_str().unwrap().to_string(),
                stage["rows"].clone(),
            )
        })
        .collect();
    let named = |label: &str| {
        let found = stages.iter().find(|(stage, _)| stage.starts_with(label));
        found
            .unwrap_or_else(|| panic!("no {label}: {stages:?}"))
            .1
            .clone()
    };
    assert_eq!(named("COLLECT"), 4);
    assert_eq!(named("LET key"), 4);
    assert_eq!(named("LET shown"), 1);
    assert_eq!(named("LET names"), 1);
    // What the COLLECT itself reads, and everything before it, stays put.
    let plan = parse_and_plan(
        "FOR d IN docs LET unread = d.size COLLECT l = d.lang INTO g SORT l LIMIT 1 RETURN g",
    )
    .unwrap();
    assert_eq!(plan.deferred_start, None);
}
