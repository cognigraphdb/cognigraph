//! Which condition a row is paired by, and that the documents within its
//! bounds are found alike by going through them and by their order.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};

use super::{Found, JoinHint, PASSES, SiteIndex};
use crate::executor::run::RunCx;
use crate::executor::{Deadline, Env, ExecutionBudget};
use crate::planner::{LogicalPlan, parse_and_plan};

fn plan(condition: &str) -> LogicalPlan {
    let query =
        format!("FOR a IN a FOR b IN b FOR c IN c FILTER c.k == b.k AND ({condition}) RETURN b");
    parse_and_plan(&query).unwrap()
}

fn row(a: Value) -> Env {
    Env::from([("a".to_string(), a.into())])
}

/// The field looked up, and whether by a value.
fn chosen(condition: &str) -> Option<(String, bool)> {
    let plan = plan(condition);
    match JoinHint::of(&plan, "b", &row(json!({})))? {
        JoinHint::Equal(path, _) => Some((path.join("."), true)),
        JoinHint::Within(fields) => Some((fields[0].0.join("."), false)),
    }
}

#[test]
fn a_row_is_paired_by_the_condition_that_tells_most() {
    for (condition, expected) in [
        ("b.k == a.k", Some(("k", true))),
        ("a.k == b.k", Some(("k", true))),
        ("b.k >= a.low", Some(("k", false))),
        ("a.low <= b.m.k", Some(("m.k", false))),
        // A value of the row, then bounds, then a constant.
        ("b.t >= a.low AND b.k == a.k", Some(("k", true))),
        ("b.g == 1 AND b.t >= a.low", Some(("t", false))),
        ("b.g == 1 AND b.k == a.k", Some(("k", true))),
        ("b.g == 1", Some(("g", true))),
        // Bounds on both sides before bounds on one.
        (
            "b.s <= a.x AND b.t >= a.low AND b.t < a.high",
            Some(("t", false)),
        ),
        (
            "b.s <= a.x AND b.s <= a.y AND b.t >= a.low AND b.t < a.high",
            Some(("t", false)),
        ),
        // Bounds that are constant, of the document itself, of a later
        // variable, or in a part that need not hold.
        ("b.t >= 5", None),
        ("b.t >= b.s", None),
        ("b.t >= c.low", None),
        ("b.t >= a.low OR b.t < 3", None),
        ("b.t != a.low", None),
        ("NOT (b.t >= a.low)", None),
    ] {
        let expected = expected.map(|(field, equal)| (field.to_string(), equal));
        assert_eq!(chosen(condition), expected, "{condition}");
    }
}

/// Documents with values of every kind, equal ones among them.
fn docs() -> Vec<Arc<Value>> {
    let odd = [json!(null), json!(true), json!([4]), json!({"a": 4})];
    let doc = |i: usize| {
        let mut doc = json!({"n": i, "s": i % 7});
        match i % 5 {
            0 => doc["t"] = json!(i * 37 % 20),
            1 => doc["t"] = json!((i * 37 % 20) as f64),
            2 => doc["t"] = json!(format!("t{:02}", i * 37 % 20)),
            3 => doc["t"] = odd[i / 5 % odd.len()].clone(),
            _ => {}
        }
        Arc::new(doc)
    };
    (0..200).map(doc).collect()
}

/// Positions that are found for each row of `rows`, one at a time.
fn found(condition: &str, docs: &[Arc<Value>], rows: &[Value]) -> Vec<Option<Vec<usize>>> {
    let plan = plan(condition);
    let binds = HashMap::new();
    let cx = RunCx::new(&binds, Deadline::none(), &ExecutionBudget::unlimited());
    let hint = JoinHint::of(&plan, "b", &row(json!({}))).unwrap();
    let mut index = hint.index(docs, &cx.deadline).unwrap();
    let mut find = |a: &Value| {
        index.prepare(docs, 1, &cx.deadline).unwrap();
        let found = index.find(docs, &hint, &row(a.clone()), &cx, &mut 0);
        match found.unwrap() {
            Found::All => None,
            Found::These(places) => Some(places.into_owned()),
        }
    };
    rows.iter().map(&mut find).collect()
}

#[test]
fn the_order_of_a_field_finds_what_going_through_it_does() {
    let docs = docs();
    let mut rows = Vec::new();
    for low in [
        json!(-1),
        json!(3),
        json!(3.0),
        json!(19),
        json!("t05"),
        json!("t"),
        json!(null),
    ] {
        for high in [
            json!(3),
            json!(12.5),
            json!(40),
            json!("t05"),
            json!("u"),
            json!([1]),
        ] {
            rows.push(json!({"low": low, "high": high, "x": 4}));
        }
    }
    assert!(rows.len() > 2 * PASSES);
    for (condition, is_within) in [
        (
            "b.t >= a.low AND b.t < a.high",
            (|t, low, high, _| t >= low && t < high) as fn(f64, f64, f64, u64) -> bool,
        ),
        ("b.t > a.low AND b.t <= a.high", |t, low, high, _| {
            t > low && t <= high
        }),
        ("b.t >= a.low", |t, low, _, _| t >= low),
        ("b.t < a.high", |t, _, high, _| t < high),
        (
            "b.s <= a.x AND b.t >= a.low AND b.t < a.high",
            |t, low, high, s| t >= low && t < high && s <= 4,
        ),
    ] {
        // Of numbers and of texts by themselves: a text such as `t05` counts
        // as 5, `t` comes before all of them and `u` after.
        let rank = |value: &Value| match value {
            Value::Number(n) => Some((0, n.as_f64().unwrap())),
            Value::String(s) => Some((
                1,
                s[1..].parse().unwrap_or(if s == "u" { 99.0 } else { -1.0 }),
            )),
            _ => None,
        };
        let expected = |a: &Value| {
            let names = |bound: &str| condition.contains(&format!("a.{bound}"));
            let bounds = ["low", "high"].map(|bound| rank(&a[bound]));
            let in_kind = |kind| {
                let of = |bound: &str, at: usize| {
                    !names(bound) || bounds[at].is_some_and(|(of, _)| of == kind)
                };
                of("low", 0) && of("high", 1)
            };
            let [low, high] = bounds.map(|bound| bound.map_or(f64::NAN, |(_, rank)| rank));
            let wanted = |doc: &Value| {
                rank(&doc["t"]).is_some_and(|(kind, t)| {
                    in_kind(kind) && is_within(t, low, high, doc["s"].as_u64().unwrap())
                })
            };
            let places = (0..docs.len()).filter(|&at| wanted(&docs[at]));
            places.collect::<Vec<_>>()
        };
        // In both directions, so that each row is asked for before the order
        // is there and after.
        let mut both = rows.clone();
        both.extend(rows.iter().rev().cloned());
        let mut some = 0;
        for (a, found) in both.iter().zip(found(condition, &docs, &both)) {
            let expected = expected(a);
            some += usize::from(!expected.is_empty());
            assert_eq!(found, Some(expected), "{condition} for {a}");
        }
        assert!(some > 10, "{condition}: {some}");
    }
}

/// The order is made once it saves going through the documents again and
/// again, for as many rows as one step brings or for one at a time.
#[test]
fn few_rows_do_not_put_the_documents_in_order() {
    let docs = docs();
    let plan = plan("b.t >= a.low");
    let hint = JoinHint::of(&plan, "b", &row(json!({}))).unwrap();
    let ordered = |steps: &[usize]| {
        let mut index = hint.index(&docs, &Deadline::none()).unwrap();
        for &rows in steps {
            index.prepare(&docs, rows, &Deadline::none()).unwrap();
        }
        matches!(index, SiteIndex::Order(order) if order.by_value.is_some())
    };
    assert!(!ordered(&[PASSES]));
    assert!(ordered(&[PASSES + 1]));
    assert!(!ordered(&[1; PASSES]));
    assert!(ordered(&[1; PASSES + 1]));
}

#[test]
fn a_bound_that_cannot_be_computed_leaves_every_document() {
    let docs = docs();
    let rows = [json!({"x": 1}), json!({"x": "text"}), json!({"x": 2})];
    for condition in [
        "b.t >= a.x * 2",
        "b.s <= 9 - a.x AND b.t >= a.x",
        "b.s == a.x * 2",
    ] {
        let found = found(condition, &docs, &rows);
        assert_eq!(found[1], None, "{condition}");
        assert!(found[0].is_some() && found[2].is_some(), "{condition}");
    }
}

/// A row that wants every document is given them without a list of places.
#[test]
fn a_range_around_every_document_finds_all() {
    let docs: Vec<_> = (0..40).map(|t| Arc::new(json!({"t": t, "s": t}))).collect();
    let mut rows = vec![json!({"low": 1, "x": 9}); PASSES];
    rows.extend([json!({"low": 0, "x": 9}), json!({"low": 1, "x": 9})]);
    let last = |condition: &str| found(condition, &docs, &rows).split_off(PASSES);
    let after_the_first = Some((1..40).collect());
    assert_eq!(last("b.t >= a.low"), [None, after_the_first]);
    let both = "b.t >= a.low AND b.s <= a.x";
    assert_eq!(
        last(both),
        [Some((0..10).collect()), Some((1..10).collect())]
    );
}
