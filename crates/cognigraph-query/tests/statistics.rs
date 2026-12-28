//! `MEDIAN`, `PERCENTILE`, the variances and the standard deviations, as array
//! functions and in `AGGREGATE`.

use std::collections::HashMap;

use cognigraph_query::{
    InMemoryDataset, PlanError, ValidationError, parse_and_execute, parse_and_plan,
};
use serde_json::{Value, json};

fn run(query: &str, binds: Value) -> Value {
    let binds: HashMap<String, Value> = serde_json::from_value(binds).unwrap();
    let rows = parse_and_execute(query, &InMemoryDataset::new(), &binds);
    Value::Array(rows.unwrap_or_else(|e| panic!("{query}: {e}")))
}

/// The function over a list, as JSON text, which tells `2` from `2.0`.
fn text(call: &str) -> String {
    run(&format!("RETURN {call}"), json!({}))[0].to_string()
}

#[track_caller]
fn all(cases: &[(&str, &str)]) {
    for (call, wanted) in cases {
        assert_eq!(text(call), *wanted, "{call}");
    }
}

/// The same numbers in the same order for the same `seed`.
fn numbers(seed: u64) -> impl FnMut(u64) -> u64 {
    let mut state = seed;
    move |n| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) % n
    }
}

#[test]
fn the_median_is_the_middle_number_or_between_the_middle_two() {
    all(&[
        ("MEDIAN([1, 2, 3])", "2"),
        ("MEDIAN([3, 1, 2])", "2"),
        ("MEDIAN([1, 2, 3, 4])", "2.5"),
        ("MEDIAN([4, 2, 3, 1])", "2.5"),
        ("MEDIAN([999, 80, 4, 4, 4, 3, 3, 3])", "4.0"),
        ("MEDIAN([7])", "7"),
        ("MEDIAN([2.5])", "2.5"),
        ("MEDIAN([-1, 1])", "0.0"),
        // The number itself, not a double near it.
        (
            "MEDIAN([1, 9007199254740993, 9007199254740999])",
            "9007199254740993",
        ),
        (
            "MEDIAN([9007199254740993, 9007199254740995])",
            "9007199254740994.0",
        ),
        (
            "MEDIAN([18446744073709551615, 18446744073709551615])",
            "1.8446744073709552e+19",
        ),
        // Between them lies no double: the nearest to the exact mean.
        (
            "MEDIAN([9007199254740993, 9007199254740994])",
            "9007199254740994.0",
        ),
        // Neither sum fits a double.
        ("MEDIAN([1.7e308, 1.7e308])", "1.7e+308"),
        ("MEDIAN([-1.7e308, 1.7e308])", "0.0"),
    ]);
}

#[test]
fn a_percentile_is_an_element_unless_it_is_interpolated() {
    all(&[
        ("PERCENTILE([1, 2, 3, 4], 50)", "2"),
        ("PERCENTILE([4, 3, 2, 1], 50, \"rank\")", "2"),
        ("PERCENTILE([1, 2, 3, 4], 51)", "3"),
        ("PERCENTILE([1, 2, 3, 4], 50, \"interpolation\")", "2.5"),
        ("PERCENTILE([1, 2, 3, 4], 50, \"Interpolation\")", "2.5"),
        ("PERCENTILE([1, 2, 3, 4], 30, \"interpolation\")", "1.5"),
        // The ends are the least and the largest.
        ("PERCENTILE([3, 1, 2], 0)", "1"),
        ("PERCENTILE([3, 1, 2], 100)", "3"),
        ("PERCENTILE([3, 1, 2], 0, \"interpolation\")", "1.0"),
        ("PERCENTILE([3, 1, 2], 1, \"interpolation\")", "1.0"),
        ("PERCENTILE([3, 1, 2], 99, \"interpolation\")", "3.0"),
        ("PERCENTILE([3, 1, 2], 100, \"interpolation\")", "3.0"),
        ("PERCENTILE([7], 13)", "7"),
        ("PERCENTILE([7], 13, \"interpolation\")", "7.0"),
        ("PERCENTILE([1, 2.5, 4], 50)", "2.5"),
        ("PERCENTILE(RANGE(1, 100), 95)", "95"),
        ("PERCENTILE(RANGE(1, 1000), 99.9)", "999"),
        ("PERCENTILE(RANGE(1, 1000), 99.91)", "1000"),
        (
            "PERCENTILE([9007199254740993, 9007199254740995], 50)",
            "9007199254740993",
        ),
        (
            "PERCENTILE([-1.7e308, 1.7e308], 50, \"interpolation\")",
            "0.0",
        ),
    ]);
    // The way from one to the other does not fit a double, a place on it does.
    all(&[(
        "ROUND(PERCENTILE([-1.7e308, 1.7e308], 40, \"interpolation\") / 1e306)",
        "-102.0",
    )]);
    // Of no share of the list, or by no known way.
    for rest in [
        "-1",
        "100.1",
        "null",
        "\"50\"",
        "true",
        "[50]",
        "50, null",
        "50, \"mean\"",
        "50, true",
        "50, \"\"",
    ] {
        assert_eq!(
            text(&format!("PERCENTILE([1, 2, 3], {rest})")),
            "null",
            "{rest}"
        );
    }
}

#[test]
fn variances_and_deviations_have_their_known_values() {
    all(&[
        ("ROUND(VARIANCE([1, 3, 6, 5, 2]) * 1e12)", "3440000000000.0"),
        (
            "ROUND(VARIANCE_SAMPLE([1, 3, 6, 5, 2]) * 1e12)",
            "4300000000000.0",
        ),
        ("VARIANCE([2, 4, 4, 4, 5, 5, 7, 9])", "4.0"),
        ("STDDEV([2, 4, 4, 4, 5, 5, 7, 9])", "2.0"),
        ("STDDEV_SAMPLE([2, 4])", "1.4142135623730951"),
        ("ROUND(STDDEV([1, 3, 6, 5, 2]) * 1e12)", "1854723699099.0"),
        (
            "ROUND(STDDEV_SAMPLE([1, 3, 6, 5, 2]) * 1e12)",
            "2073644135333.0",
        ),
        // One number does not vary, and says nothing of what it is a sample of.
        ("VARIANCE([5])", "0.0"),
        ("STDDEV([5])", "0.0"),
        ("VARIANCE_SAMPLE([5])", "null"),
        ("STDDEV_SAMPLE([5])", "null"),
        ("VARIANCE_SAMPLE([5, null, \"6\"])", "null"),
        // Large numbers close to each other.
        (
            "VARIANCE([1000000004, 1000000007, 1000000013, 1000000016])",
            "22.5",
        ),
        ("VARIANCE([9007199254740993, 9007199254740995])", "1.0"),
        (
            "STDDEV([18446744073709551615, 18446744073709551613])",
            "1.0",
        ),
        (
            "VARIANCE([-9223372036854775808, -9223372036854775806])",
            "1.0",
        ),
        ("VARIANCE([0.1, 0.1, 0.1])", "0.0"),
        // The square does not fit a double.
        ("VARIANCE([-1e300, 1e300])", "null"),
    ]);
}

#[test]
fn what_is_no_number_is_skipped() {
    let list = "[null, 4, \"9\", 1, true, [100], 2.0, { a: 7 }]";
    for (call, wanted) in [
        ("MEDIAN(#)", "2.0"),
        ("PERCENTILE(#, 100)", "4"),
        ("PERCENTILE(#, 1)", "1"),
        ("VARIANCE(#) == VARIANCE([4, 1, 2])", "true"),
        ("STDDEV_SAMPLE(#) == STDDEV_SAMPLE([4, 1, 2])", "true"),
    ] {
        assert_eq!(text(&call.replace('#', list)), wanted, "{call}");
    }
    let calls = [
        "MEDIAN(#)",
        "PERCENTILE(#, 50)",
        "PERCENTILE(#, 50, \"interpolation\")",
        "VARIANCE(#)",
        "VARIANCE_SAMPLE(#)",
        "STDDEV(#)",
        "STDDEV_SAMPLE(#)",
    ];
    for call in calls {
        for list in [
            "[]",
            "[null]",
            "[\"1\", true]",
            "null",
            "3",
            "\"3\"",
            "{ a: 3 }",
        ] {
            assert_eq!(text(&call.replace('#', list)), "null", "{call} of {list}");
        }
    }
}

/// Every statistic, over the list `xs`.
const OVER_A_LIST: &str = "[MEDIAN(xs), PERCENTILE(xs, @p), PERCENTILE(xs, @p, \"interpolation\"), \
     PERCENTILE(xs, 95, @m), VARIANCE(xs), VARIANCE_SAMPLE(xs), STDDEV(xs), STDDEV_SAMPLE(xs)]";

#[test]
fn each_equals_its_array_function_over_the_group() {
    let mut random = numbers(802);
    for round in 0..150 {
        let rows: Vec<Value> = (0..random(40))
            .map(|i| {
                let x = match random(8) {
                    0 => json!(null),
                    1 => json!(random(9) as f64),
                    2 => json!(random(9) as f64 / 4.0 - 1.0),
                    3 => json!("5"),
                    4 => json!(9_007_199_254_740_993_u64 + random(3)),
                    _ => json!(random(9) as i64 - 4),
                };
                json!({ "g": i % 3, "x": x })
            })
            .collect();
        for key in ["", "g = d.g"] {
            let query = format!(
                "FOR d IN @rows COLLECT {key} AGGREGATE a = MEDIAN(d.x), b = percentile(d.x, @p), \
                 c = PERCENTILE(d.x, @p, \"interpolation\"), e = PERCENTILE(d.x, 95, @m), \
                 f = VARIANCE(d.x), h = VARIANCE_SAMPLE(d.x), i = STDDEV(d.x), j = STDDEV_SAMPLE(d.x) \
                 INTO xs = d.x RETURN {{ grouped: [a, b, c, e, f, h, i, j], list: {OVER_A_LIST} }}"
            );
            let method = ["rank", "interpolation"][round % 2];
            let binds = json!({ "rows": rows, "p": random(101), "m": method });
            let found = run(&query, binds);
            for group in found.as_array().unwrap() {
                assert_eq!(
                    group["grouped"].to_string(),
                    group["list"].to_string(),
                    "{rows:?}"
                );
            }
        }
    }
}

#[test]
fn they_do_not_depend_on_the_order_of_the_rows() {
    // Equal numbers of both kinds: the answer names the same one each time.
    let mut list = vec![
        json!(2),
        json!(2.0),
        json!(-0.0),
        json!(0),
        json!(0.0),
        json!(3),
        json!(1),
    ];
    let mut answers = std::collections::BTreeSet::new();
    for turn in 0..list.len() * 2 {
        list.rotate_left(1);
        if turn == list.len() {
            list.reverse();
        }
        let query = "LET xs = @xs RETURN [MEDIAN(xs), PERCENTILE(xs, 30), PERCENTILE(xs, 70), PERCENTILE(xs, 80)]";
        answers.insert(run(query, json!({ "xs": list })).to_string());
    }
    assert_eq!(answers.len(), 1, "{answers:?}");
}

#[test]
fn they_agree_with_exact_arithmetic() {
    let mut random = numbers(17);
    for round in 0..300 {
        // From a few units to the whole of 32 bits, on either side of zero.
        let width = 1 << (3 + round % 30);
        let mut list: Vec<i64> = (0..1 + random(60))
            .map(|_| random(width) as i64 - (width / 3) as i64)
            .collect();
        let query = "LET xs = @xs RETURN [VARIANCE(xs), VARIANCE_SAMPLE(xs), MEDIAN(xs), PERCENTILE(xs, @p), \
                     PERCENTILE(xs, @p, \"interpolation\")]";
        let p = random(101);
        let found = &run(query, json!({ "xs": list, "p": p }))[0];
        let n = list.len() as i128;
        let sum: i128 = list.iter().map(|x| i128::from(*x)).sum();
        let squares: i128 = list.iter().map(|x| i128::from(*x) * i128::from(*x)).sum();
        // The sum of the squared distances from the mean, times n.
        let spread = (n * squares - sum * sum) as f64;
        let given = format!("{list:?}");
        let near = |found: &Value, wanted: f64| {
            let off = (found.as_f64().unwrap() - wanted).abs();
            assert!(off <= wanted.abs() * 1e-13, "{found} {wanted} {given}");
        };
        near(&found[0], spread / (n * n) as f64);
        if n > 1 {
            near(&found[1], spread / (n * (n - 1)) as f64);
        }
        list.sort_unstable();
        let half = list.len() / 2;
        if list.len() % 2 == 1 {
            assert_eq!(found[2], json!(list[half]));
        } else {
            assert_eq!(found[2], json!((list[half - 1] + list[half]) as f64 / 2.0));
        }
        // The first element with at least p percent of the list up to it.
        let share = |i: &usize| (*i + 1) as u64 * 100 >= p * list.len() as u64;
        let ranked = (0..list.len()).find(share).unwrap();
        assert_eq!(found[3], json!(list[ranked]), "{p} {list:?}");
        // Hundredths of a place, from one before the first to one past the last.
        let place = (p * (list.len() as u64 + 1)).clamp(100, list.len() as u64 * 100);
        let (at, rest) = ((place / 100) as usize, place % 100);
        let low = list[at - 1];
        let step = if rest == 0 { 0 } else { list[at] - low };
        near(&found[4], low as f64 + step as f64 * rest as f64 / 100.0);
    }
}

#[test]
fn only_a_percentile_takes_more_than_the_value() {
    let of = |aggregate: &str| {
        parse_and_plan(&format!(
            "FOR d IN c COLLECT g = d.g AGGREGATE a = {aggregate} RETURN a"
        ))
    };
    for good in [
        "PERCENTILE(d.x, 95)",
        "PERCENTILE(d.x, 99.9, \"interpolation\")",
        "PERCENTILE(d.x, @p, @m)",
        "PERCENTILE(d.x * 2, null)",
        "MEDIAN(d.x)",
        "stddev(d.x)",
    ] {
        assert!(of(good).is_ok(), "{good}: {:?}", of(good));
    }
    for (bad, wanted) in [
        (
            "PERCENTILE(d.x)",
            "function `PERCENTILE` expects 2..3 argument(s), got 1",
        ),
        (
            "percentile(d.x, 1, \"rank\", 2)",
            "function `PERCENTILE` expects 2..3 argument(s), got 4",
        ),
        (
            "MEDIAN(d.x, 2)",
            "function `MEDIAN` expects 1 argument(s), got 2",
        ),
        (
            "SUM(d.x, d.y)",
            "function `SUM` expects 1 argument(s), got 2",
        ),
        (
            "COUNT(d.x, 2)",
            "function `COUNT` expects 1 argument(s), got 2",
        ),
        (
            "Count_Distinct(d.x, 2)",
            "function `COUNT_DISTINCT` expects 1 argument(s), got 2",
        ),
    ] {
        assert_eq!(of(bad).unwrap_err().to_string(), wanted, "{bad}");
    }
    // One share for the whole group, so nothing that a row could change.
    for bad in [
        "d.p",
        "d",
        "g",
        "missing",
        "50 + 1",
        "LENGTH(d.x)",
        "(FOR e IN c RETURN e.p)",
        "[50]",
    ] {
        let query = format!("PERCENTILE(d.x, {bad})");
        assert!(
            matches!(
                of(&query),
                Err(PlanError::Validation(
                    ValidationError::AggregateArgument { .. }
                ))
            ),
            "{query}: {:?}",
            of(&query)
        );
    }
    let message = of("PERCENTILE(d.x, d.p)").unwrap_err().to_string();
    assert_eq!(
        message,
        "`PERCENTILE` in AGGREGATE takes one value per row, its first argument; \
         the others are for the whole group: write a constant or a bind variable"
    );
}

#[test]
fn a_bind_variable_of_an_aggregate_is_asked_for() {
    let query = "FOR x IN [1, 2, 3] COLLECT AGGREGATE a = PERCENTILE(x, @p) RETURN a";
    assert_eq!(run(query, json!({ "p": 100 })), json!([3]));
    let missing = parse_and_execute(query, &InMemoryDataset::new(), &HashMap::new());
    assert!(missing.unwrap_err().to_string().contains('p'));
}

#[test]
fn over_no_rows_there_is_no_statistic() {
    let query = "FOR x IN [] COLLECT AGGREGATE a = MEDIAN(x), b = PERCENTILE(x, 95), c = VARIANCE(x), \
                 d = STDDEV_SAMPLE(x), e = SUM(x) RETURN [a, b, c, d, e]";
    assert_eq!(
        run(query, json!({})),
        json!([[null, null, null, null, 0.0]])
    );
}
