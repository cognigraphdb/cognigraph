//! `MIN` and `MAX` return one of their input numbers, chosen by the exact
//! numeric order `SORT` uses, never a rounded copy: an integer above 2^53
//! comes back as itself, and an integer stays an integer. The grouped
//! aggregate and the function over an array agree, and both match the ends
//! of a `SORT` over the same numbers.

use cognigraph_query::{InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

fn run(query: &str, data: &InMemoryDataset) -> Vec<Value> {
    parse_and_execute(query, data, &Default::default()).unwrap_or_else(|e| panic!("{query}: {e}"))
}

fn one(query: &str) -> Value {
    let mut rows = run(query, &InMemoryDataset::new());
    assert_eq!(rows.len(), 1, "{query}");
    rows.remove(0)
}

/// The JSON text, which tells `2` from `2.0` and keeps every digit.
fn text(value: &Value) -> String {
    serde_json::to_string(value).unwrap()
}

#[test]
fn an_extreme_is_the_input_number_itself() {
    assert_eq!(
        one("RETURN MIN([9007199254740993]) == 9007199254740993"),
        json!(true)
    );
    assert_eq!(
        one("RETURN MAX([9007199254740993]) == 9007199254740993"),
        json!(true)
    );
    for (query, expected) in [
        ("RETURN MIN([9007199254740993])", "9007199254740993"),
        ("RETURN MAX([9007199254740993])", "9007199254740993"),
        // Adjacent integers that one double cannot tell apart.
        (
            "RETURN MIN([9007199254740993, 9007199254740992])",
            "9007199254740992",
        ),
        (
            "RETURN MAX([9007199254740992, 9007199254740993])",
            "9007199254740993",
        ),
        (
            "RETURN MAX([9007199254740993, 9007199254740992.0])",
            "9007199254740993",
        ),
        (
            "RETURN MIN([9007199254740993, 9007199254740992.0])",
            "9007199254740992.0",
        ),
        // The ends of the 64-bit ranges.
        (
            "RETURN MAX([18446744073709551615, 1])",
            "18446744073709551615",
        ),
        (
            "RETURN MAX([18446744073709551615, 18446744073709551614])",
            "18446744073709551615",
        ),
        (
            "RETURN MIN([-9223372036854775808, -9223372036854775807])",
            "-9223372036854775808",
        ),
        // Floats and integers mixed: the winner keeps its own spelling.
        ("RETURN MIN([2, 1.5, 3])", "1.5"),
        ("RETURN MAX([2, 1.5, 3])", "3"),
        ("RETURN MIN([2, 3])", "2"),
        ("RETURN MAX([2.5, 7.25, 7])", "7.25"),
        // Equal values: the first one wins.
        ("RETURN MIN([2, 2.0])", "2"),
        ("RETURN MIN([2.0, 2])", "2.0"),
        ("RETURN MAX([-0.0, 0])", "-0.0"),
        // What is not a number is skipped; nothing left is null.
        ("RETURN MIN([\"a\", null, true, [1], 4, {}])", "4"),
        ("RETURN MAX([\"a\", null, true, [1], 4, {}])", "4"),
        ("RETURN MIN([\"a\", null])", "null"),
        ("RETURN MIN([])", "null"),
        ("RETURN MAX([])", "null"),
    ] {
        assert_eq!(text(&one(query)), expected, "{query}");
    }
}

#[test]
fn grouped_extrema_match_the_functions_and_the_sort() {
    let values = [
        json!(9007199254740993u64),
        json!(9007199254740992u64),
        json!(9007199254740992.0),
        json!(-9007199254740993i64),
        json!(-9007199254740992.0),
        json!(1.5),
        json!(18446744073709551615u64),
        json!("text"),
        json!(null),
    ];
    let mut docs = Vec::new();
    for (group, slice) in [(1, &values[..]), (2, &values[..3]), (3, &values[7..])] {
        for value in slice {
            docs.push(json!({"g": group, "x": value}));
        }
    }
    let data = InMemoryDataset::new().with_collection("c", docs);
    let groups = run(
        "FOR d IN c COLLECT g = d.g AGGREGATE lo = MIN(d.x), hi = MAX(d.x) INTO xs = d.x \
         SORT g RETURN [g, lo, hi, MIN(xs), MAX(xs)]",
        &data,
    );
    let texts: Vec<String> = groups.iter().map(text).collect();
    assert_eq!(
        texts,
        [
            "[1,-9007199254740993,18446744073709551615,-9007199254740993,18446744073709551615]",
            "[2,9007199254740992,9007199254740993,9007199254740992,9007199254740993]",
            // Only text and null: no number to choose.
            "[3,null,null,null,null]",
        ]
    );
    // The ends of an exact SORT over the same numbers, group by group.
    for group in [1, 2] {
        let sorted = run(
            &format!(
                "FOR d IN c FILTER d.g == {group} AND TYPENAME(d.x) == \"number\" SORT d.x RETURN d.x"
            ),
            &data,
        );
        let cells = groups[group - 1].as_array().unwrap();
        assert_eq!(text(&cells[1]), text(sorted.first().unwrap()), "{group}");
        assert_eq!(text(&cells[2]), text(sorted.last().unwrap()), "{group}");
    }
}
