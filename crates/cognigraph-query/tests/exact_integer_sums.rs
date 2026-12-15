//! `SUM` and `AVG` add the integers among their inputs exactly and round the
//! total once, so integers above 2^53 that cancel leave the right rest, in
//! any order. The result is still a double, sums of doubles are what they
//! were, and the grouped aggregate and the function over an array agree.

use cognigraph_query::{InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

fn run(query: &str, data: &InMemoryDataset) -> Vec<Value> {
    parse_and_execute(query, data, &Default::default()).unwrap_or_else(|e| panic!("{query}: {e}"))
}

/// `[SUM, AVG]` of a list as JSON text, which tells `3` from `3.0` and shows
/// a negative zero: the functions over the array, having checked that the
/// grouped aggregates over the same values agree.
fn sum_and_average(list: &str) -> String {
    let data = InMemoryDataset::new();
    let over_array = run(&format!("RETURN [SUM({list}), AVG({list})]"), &data);
    let grouped = run(
        &format!("FOR n IN {list} COLLECT k = 1 AGGREGATE s = SUM(n), a = AVG(n) RETURN [s, a]"),
        &data,
    );
    let text = serde_json::to_string(&over_array[0]).unwrap();
    // An empty list has no group.
    if let Some(row) = grouped.first() {
        assert_eq!(serde_json::to_string(row).unwrap(), text, "{list}");
    }
    text
}

#[test]
fn integers_that_cancel_leave_their_exact_rest() {
    for (list, expected) in [
        ("[9007199254740993, -9007199254740992]", "[1.0,0.5]"),
        ("[-9007199254740992, 9007199254740993]", "[1.0,0.5]"),
        ("[-9007199254740993, 9007199254740992]", "[-1.0,-0.5]"),
        // Each unit on its own is lost in a running double.
        ("[9007199254740992, 1, 1, -9007199254740992]", "[2.0,0.5]"),
        // The ends of the unsigned and the signed range together.
        (
            "[18446744073709551615, -9223372036854775808, -9223372036854775806]",
            "[1.0,0.3333333333333333]",
        ),
        (
            "[-9223372036854775808, -9223372036854775806, 18446744073709551615]",
            "[1.0,0.3333333333333333]",
        ),
        // The total is rounded once, at the end.
        (
            "[9007199254740992, 1, 1]",
            "[9007199254740994.0,3002399751580331.5]",
        ),
        // Past 64 bits on the way, and in the result.
        (
            "[18446744073709551615, 18446744073709551615, -9223372036854775808, \
              -9223372036854775808, -9223372036854775808, -9223372036854775807]",
            "[-1.0,-0.16666666666666666]",
        ),
        (
            "[18446744073709551615, 18446744073709551615]",
            "[3.6893488147419103e+19,1.8446744073709552e+19]",
        ),
        // Doubles among them are added to the exact integer total.
        ("[9007199254740993, 0.5, -9007199254740992]", "[1.5,0.5]"),
        // What is not a number is skipped and not counted.
        (
            "[\"a\", 9007199254740993, null, true, [1], -9007199254740992, {}]",
            "[1.0,0.5]",
        ),
    ] {
        assert_eq!(sum_and_average(list), expected, "{list}");
    }
}

#[test]
fn results_stay_doubles_and_zero_stays_positive() {
    for (list, expected) in [
        ("[]", "[0.0,null]"),
        ("[\"a\", null, true, [1]]", "[0.0,null]"),
        ("[1, 2]", "[3.0,1.5]"),
        ("[5, -5]", "[0.0,0.0]"),
        ("[-3, 1]", "[-2.0,-1.0]"),
        ("[-0.0]", "[0.0,0.0]"),
        ("[-0.0, 0]", "[0.0,0.0]"),
        ("[-0.0, -5, 5]", "[0.0,0.0]"),
        // Doubles alone are added one after the other, as before.
        (
            "[0.1, 0.2, 0.3]",
            "[0.6000000000000001,0.20000000000000004]",
        ),
        ("[0.3, 0.2, 0.1]", "[0.6,0.19999999999999998]"),
        (
            "[9007199254740992.0, 1.0, -9007199254740992.0]",
            "[0.0,0.0]",
        ),
    ] {
        assert_eq!(sum_and_average(list), expected, "{list}");
    }
}

#[test]
fn grouped_sums_of_stored_numbers_match_the_same_sum_over_their_list() {
    let mut data = InMemoryDataset::new();
    data.insert_collection(
        "ledger",
        vec![
            json!({"account": "a", "amount": 9007199254740993_i64}),
            json!({"account": "b", "amount": 18446744073709551615_u64}),
            json!({"account": "a", "amount": -9007199254740992_i64}),
            json!({"account": "b", "amount": i64::MIN}),
            json!({"account": "b", "amount": i64::MIN + 2}),
            json!({"account": "a"}),
        ],
    );
    let rows = run(
        "FOR d IN ledger COLLECT account = d.account \
         AGGREGATE total = SUM(d.amount), mean = AVG(d.amount) INTO amounts = d.amount \
         SORT account RETURN [account, total, mean, SUM(amounts), AVG(amounts)]",
        &data,
    );
    assert_eq!(
        rows,
        [
            json!(["a", 1.0, 0.5, 1.0, 0.5]),
            json!(["b", 1.0, 1.0 / 3.0, 1.0, 1.0 / 3.0]),
        ]
    );
}
