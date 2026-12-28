//! `MERGE`, `UNSET` and `KEEP` make an object out of others: together, without
//! some fields, or with only some. None of them changes what it is given.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

fn run(expression: &str, binds: Value) -> Value {
    let binds: HashMap<String, Value> = serde_json::from_value(binds).unwrap();
    let rows = parse_and_execute(
        &format!("RETURN {expression}"),
        &InMemoryDataset::new(),
        &binds,
    );
    let mut rows = rows.unwrap_or_else(|e| panic!("{expression}: {e}"));
    assert_eq!(rows.len(), 1, "{expression}");
    rows.remove(0)
}

/// One value of every kind that is not an object.
fn not_objects() -> [Value; 7] {
    [
        json!(null),
        json!(true),
        json!(0),
        json!(1.5),
        json!("a"),
        json!([]),
        json!([{"a": 1}]),
    ]
}

#[test]
fn merge_takes_the_last_value_of_a_field() {
    for (expression, wanted) in [
        (
            "MERGE({a: 1, b: 1}, {b: 2, c: 3})",
            json!({"a": 1, "b": 2, "c": 3}),
        ),
        (
            "MERGE({b: 2, c: 3}, {a: 1, b: 1})",
            json!({"a": 1, "b": 1, "c": 3}),
        ),
        (
            "MERGE({a: 1}, {a: 2}, {b: 1}, {a: 3})",
            json!({"a": 3, "b": 1}),
        ),
        // A null is a value like any other: it does not remove the field.
        ("MERGE({a: 1}, {a: null})", json!({"a": null})),
        ("MERGE({a: null}, {b: 1})", json!({"a": null, "b": 1})),
        ("MERGE({a: 1})", json!({"a": 1})),
        ("MERGE({a: 1}, {})", json!({"a": 1})),
        ("MERGE({}, {})", json!({})),
        ("merge({a: 1}, {b: 2})", json!({"a": 1, "b": 2})),
    ] {
        assert_eq!(run(expression, json!({})), wanted, "{expression}");
    }
}

/// Only the fields of the objects themselves are merged: an object inside is
/// replaced whole, as `UPDATE` replaces it.
#[test]
fn merge_replaces_what_is_inside_a_field() {
    assert_eq!(
        run(
            "MERGE({a: {x: 1, y: 2}, l: [1, 2]}, {a: {x: 3}, l: [9]})",
            json!({})
        ),
        json!({"a": {"x": 3}, "l": [9]})
    );
}

#[test]
fn merge_of_one_list_merges_its_objects() {
    for (list, wanted) in [
        (
            json!([{"a": 1}, {"b": 2}, {"a": 3}]),
            json!({"a": 3, "b": 2}),
        ),
        (json!([{"a": 1}]), json!({"a": 1})),
        (json!([]), json!({})),
        (json!([{"a": 1}, null]), json!(null)),
        (json!([{"a": 1}, 2]), json!(null)),
        (json!([[{"a": 1}]]), json!(null)),
    ] {
        assert_eq!(
            run("MERGE(@l)", json!({"l": list.clone()})),
            wanted,
            "{list}"
        );
        // Beside another argument a list is not an object.
        assert_eq!(run("MERGE(@l, {z: 1})", json!({"l": list})), json!(null));
    }
}

#[test]
fn merge_with_anything_but_objects_is_null() {
    for other in not_objects() {
        for expression in [
            "MERGE(@x, {a: 1})",
            "MERGE({a: 1}, @x)",
            "MERGE({a: 1}, @x, {b: 1})",
        ] {
            assert_eq!(
                run(expression, json!({"x": other.clone()})),
                json!(null),
                "{expression} with {other}"
            );
        }
        if !other.is_array() {
            assert_eq!(run("MERGE(@x)", json!({"x": other})), json!(null));
        }
    }
}

const WHOLE: &str = "{a: 1, b: null, c: {a: 1}, \"a.b\": 2, \"\": 3}";

/// For every choice of the five fields, `KEEP` has those and `UNSET` the
/// others, however the names are given; merged they are the object again.
#[test]
fn keep_and_unset_divide_an_object() {
    let whole = run(WHOLE, json!({}));
    let fields = ["a", "b", "c", "a.b", ""];
    assert_eq!(whole.as_object().unwrap().len(), fields.len());
    for choice in 0..1u32 << fields.len() {
        let names: Vec<&str> = (0..fields.len())
            .filter(|i| choice & 1 << i != 0)
            .map(|i| fields[i])
            .collect();
        let part = |chosen: bool| {
            let mut part = whole.clone();
            part.as_object_mut()
                .unwrap()
                .retain(|name, _| names.contains(&name.as_str()) == chosen);
            part
        };
        let binds = json!({"o": whole.clone(), "names": names.clone()});
        assert_eq!(
            run("KEEP(@o, @names)", binds.clone()),
            part(true),
            "{names:?}"
        );
        assert_eq!(
            run("UNSET(@o, @names)", binds.clone()),
            part(false),
            "{names:?}"
        );
        assert_eq!(
            run("MERGE(KEEP(@o, @names), UNSET(@o, @names))", binds),
            whole,
            "{names:?}"
        );
        if names.is_empty() {
            continue;
        }
        let listed: Vec<String> = names.iter().map(|name| format!("{name:?}")).collect();
        let listed = listed.join(", ");
        assert_eq!(
            run(&format!("KEEP({WHOLE}, {listed})"), json!({})),
            part(true)
        );
        assert_eq!(
            run(&format!("UNSET({WHOLE}, {listed})"), json!({})),
            part(false)
        );
    }
}

#[test]
fn names_may_repeat_be_absent_and_come_in_lists() {
    for (names, kept) in [
        (r#""a", "a""#, json!({"a": 1})),
        (r#""zz""#, json!({})),
        (r#""zz", "b""#, json!({"b": 2})),
        (r#"["a"], "b""#, json!({"a": 1, "b": 2})),
        (r#""b", ["a", "zz"], []"#, json!({"a": 1, "b": 2})),
        ("[]", json!({})),
        // Names are compared as they are written.
        (r#""A""#, json!({})),
        // A name is a field of the object itself, never a path.
        (r#""c.x""#, json!({})),
    ] {
        let object = json!({"a": 1, "b": 2, "c": {"x": 1}});
        let binds = json!({"o": object.clone()});
        assert_eq!(
            run(&format!("KEEP(@o, {names})"), binds.clone()),
            kept,
            "{names}"
        );
        let mut rest = object;
        rest.as_object_mut()
            .unwrap()
            .retain(|name, _| kept.get(name).is_none());
        assert_eq!(run(&format!("UNSET(@o, {names})"), binds), rest, "{names}");
    }
}

/// A name that is not text answers null and not the object as it was: a
/// field that was to be removed must not come back unnoticed.
#[test]
fn a_name_that_is_not_text_is_null() {
    let names = [
        json!(null),
        json!(true),
        json!(1),
        json!({"a": 1}),
        json!([null]),
        json!(["a", 1]),
        json!([["a"]]),
    ];
    for function in ["KEEP", "UNSET"] {
        for name in &names {
            for expression in ["(@o, @name)", "(@o, \"a\", @name)", "(@o, @name, \"a\")"] {
                let binds = json!({"o": {"a": 1, "1": 1}, "name": name});
                assert_eq!(
                    run(&format!("{function}{expression}"), binds),
                    json!(null),
                    "{function}{expression} with {name}"
                );
            }
        }
        for other in not_objects() {
            assert_eq!(
                run(
                    &format!("{function}(@x, \"a\")"),
                    json!({"x": other.clone()})
                ),
                json!(null),
                "{function} of {other}"
            );
        }
    }
}

#[test]
fn what_they_are_given_stays_as_it_was() {
    let rows = parse_and_execute(
        "LET o = {a: 1, b: 2} LET m = MERGE(o, {a: 9, c: 3}) LET u = UNSET(o, \"a\") \
         LET k = KEEP(o, \"a\") RETURN [o, m, u, k]",
        &InMemoryDataset::new(),
        &HashMap::new(),
    )
    .unwrap();
    assert_eq!(
        rows,
        [json!([{"a": 1, "b": 2}, {"a": 9, "b": 2, "c": 3}, {"b": 2}, {"a": 1}])]
    );
}

/// The names are not reserved.
#[test]
fn the_names_may_name_other_things() {
    let data =
        InMemoryDataset::new().with_collection("merge", vec![json!({"keep": 1, "unset": 2})]);
    let rows = parse_and_execute(
        "FOR keep IN merge LET unset = keep.unset RETURN MERGE(KEEP(keep, \"keep\"), {merge: unset})",
        &data,
        &HashMap::new(),
    )
    .unwrap();
    assert_eq!(rows, [json!({"keep": 1, "merge": 2})]);
}

#[test]
fn an_object_and_a_name_are_needed() {
    for (call, takes) in [
        ("MERGE()", "1+"),
        ("UNSET({a: 1})", "2+"),
        ("KEEP({a: 1})", "2+"),
    ] {
        let error = parse_and_execute(
            &format!("RETURN {call}"),
            &InMemoryDataset::new(),
            &HashMap::new(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains(&format!("expects {takes} ")),
            "{call}: {error}"
        );
    }
}

#[test]
fn attributes_and_values_are_in_one_order() {
    let object = "{ b: 1, _key: \"k\", a: [2], _c: null }";
    for (expression, wanted) in [
        (
            format!("ATTRIBUTES({object})"),
            json!(["_c", "_key", "a", "b"]),
        ),
        (format!("VALUES({object})"), json!([null, "k", [2], 1])),
        (format!("ATTRIBUTES({object}, true)"), json!(["a", "b"])),
        (format!("VALUES({object}, true)"), json!([[2], 1])),
        (
            format!("ATTRIBUTES({object}, false)"),
            json!(["_c", "_key", "a", "b"]),
        ),
        (
            format!("VALUES({object}, false)"),
            json!([null, "k", [2], 1]),
        ),
        // They are sorted whether that is asked for or not.
        (
            format!("ATTRIBUTES({object}, true, true)"),
            json!(["a", "b"]),
        ),
        (
            format!("ATTRIBUTES({object}, true, false)"),
            json!(["a", "b"]),
        ),
        ("ATTRIBUTES({})".into(), json!([])),
        ("VALUES({})".into(), json!([])),
        ("ATTRIBUTES({ _a: 1 }, true)".into(), json!([])),
        ("attributes({ a: { b: 1 } })".into(), json!(["a"])),
        // Only a name that starts with an underscore is the store's own.
        (
            "ATTRIBUTES({ a_b: 1, b_: 2 }, true)".into(),
            json!(["a_b", "b_"]),
        ),
    ] {
        assert_eq!(run(&expression, json!({})), wanted, "{expression}");
    }
}

#[test]
fn zip_makes_an_object_of_names_and_values() {
    for (expression, wanted) in [
        (
            "ZIP([\"name\", \"active\"], [\"some user\", [true, null]])",
            json!({"name": "some user", "active": [true, null]}),
        ),
        ("ZIP([\"a\"], [null])", json!({"a": null})),
        ("ZIP([], [])", json!({})),
        // The last value of a name, as MERGE takes it.
        (
            "ZIP([\"a\", \"b\", \"a\"], [1, 2, 3])",
            json!({"a": 3, "b": 2}),
        ),
        ("ZIP([\"\"], [1])", json!({"": 1})),
        // Each name needs a value and each value a name.
        ("ZIP([\"a\", \"b\"], [1])", json!(null)),
        ("ZIP([\"a\"], [1, 2])", json!(null)),
        ("ZIP([1], [1])", json!(null)),
        ("ZIP([\"a\", null], [1, 2])", json!(null)),
    ] {
        assert_eq!(run(expression, json!({})), wanted, "{expression}");
    }
    let made = run(
        "ZIP(ATTRIBUTES(@o), VALUES(@o)) == @o",
        json!({"o": {"z": 1, "_a": [2], "b": {"c": null}}}),
    );
    assert_eq!(made, json!(true));
}

#[test]
fn what_is_no_object_has_no_attributes() {
    for value in not_objects() {
        for expression in ["ATTRIBUTES(@v)", "VALUES(@v)", "ATTRIBUTES(@v, true, true)"] {
            let found = run(expression, json!({"v": value}));
            assert_eq!(found, json!(null), "{expression} of {value}");
        }
        if !value.is_array() {
            for expression in ["ZIP(@v, [])", "ZIP([], @v)"] {
                let found = run(expression, json!({"v": value}));
                assert_eq!(found, json!(null), "{expression} of {value}");
            }
        }
        if !value.is_boolean() {
            for expression in [
                "ATTRIBUTES({ a: 1 }, @v)",
                "VALUES({ a: 1 }, @v)",
                "ATTRIBUTES({ a: 1 }, true, @v)",
            ] {
                let found = run(expression, json!({"v": value}));
                assert_eq!(found, json!(null), "{expression} of {value}");
            }
        }
    }
}
