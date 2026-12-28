//! The parts of a time, its day of the week and the start of its month or
//! week are those of the moment in UTC, however the time is written.

use std::collections::HashMap;

use cognigraph_query::{InMemoryDataset, parse_and_execute, parse_and_plan};
use serde_json::{Value, json};

fn run(expression: &str, binds: Value) -> Value {
    let binds: HashMap<String, Value> = serde_json::from_value(binds).unwrap();
    let query = format!("RETURN {expression}");
    parse_and_execute(&query, &InMemoryDataset::new(), &binds)
        .unwrap_or_else(|e| panic!("{expression}: {e}"))
        .remove(0)
}

const PARTS: &str = "[DATE_YEAR(@d), DATE_MONTH(@d), DATE_DAY(@d), DATE_HOUR(@d), \
                      DATE_MINUTE(@d), DATE_SECOND(@d), DATE_DAYOFWEEK(@d)]";

fn parts(date: &str) -> Value {
    run(PARTS, json!({ "d": date }))
}

fn start(date: &str, unit: &str) -> Value {
    run("DATE_TRUNC(@d, @u)", json!({ "d": date, "u": unit }))
}

#[test]
fn one_moment_has_the_same_parts_however_it_is_written() {
    for (dates, wanted) in [
        // The hour, the day and the month differ from what is written.
        (
            [
                "2026-02-28T23:00:00-05:00",
                "2026-03-01T04:00:00Z",
                "2026-03-01T09:30:00+05:30",
            ],
            json!([2026, 3, 1, 4, 0, 0, 0]),
        ),
        // The year, forwards and backwards.
        (
            [
                "2026-12-31T22:15:30-08:00",
                "2027-01-01T06:15:30Z",
                "2027-01-01T20:15:30+14:00",
            ],
            json!([2027, 1, 1, 6, 15, 30, 5]),
        ),
        (
            [
                "2027-01-01T01:00:00+02:00",
                "2026-12-31T23:00:00Z",
                "2026-12-31T11:00:00-12:00",
            ],
            json!([2026, 12, 31, 23, 0, 0, 4]),
        ),
        // Before 1970, and the 29th of a February.
        (
            [
                "1968-03-01T00:30:00+01:00",
                "1968-02-29T23:30:00Z",
                "1968-02-29T20:30:00-03:00",
            ],
            json!([1968, 2, 29, 23, 30, 0, 4]),
        ),
    ] {
        for date in dates {
            assert_eq!(parts(date), wanted, "{date}");
            for unit in [
                "year", "quarter", "month", "week", "day", "hour", "minute", "second",
            ] {
                assert_eq!(start(date, unit), start(dates[1], unit), "{date} {unit}");
            }
        }
    }
    // A date alone is the start of its day in UTC.
    assert_eq!(parts("2026-12-28"), json!([2026, 12, 28, 0, 0, 0, 1]));
}

#[test]
fn a_time_is_cut_to_the_start_of_its_unit() {
    let date = "2026-08-19T17:45:59.987654321+02:00";
    for (units, wanted) in [
        (["year", "years"], "2026-01-01T00:00:00+00:00"),
        (["quarter", "quarters"], "2026-07-01T00:00:00+00:00"),
        (["month", "months"], "2026-08-01T00:00:00+00:00"),
        (["week", "weeks"], "2026-08-17T00:00:00+00:00"),
        (["day", "days"], "2026-08-19T00:00:00+00:00"),
        (["hour", "hours"], "2026-08-19T15:00:00+00:00"),
        (["minute", "minutes"], "2026-08-19T15:45:00+00:00"),
        (["second", "seconds"], "2026-08-19T15:45:59+00:00"),
        (
            ["millisecond", "MilliSeconds"],
            "2026-08-19T15:45:59.987+00:00",
        ),
    ] {
        for unit in units {
            assert_eq!(start(date, unit), json!(wanted), "{unit}");
            // Cut once is cut for good.
            assert_eq!(start(wanted, unit), json!(wanted), "{unit} again");
            assert_eq!(start(date, &unit.to_uppercase()), json!(wanted), "{unit}");
        }
    }
}

#[test]
fn every_day_of_eight_years_is_in_its_week_month_and_quarter() {
    let rows = parse_and_execute(
        "FOR i IN RANGE(0, 2922) \
         LET d = DATE_ADD(\"2023-01-01T23:59:59Z\", i, \"days\") \
         LET w = DATE_TRUNC(d, \"week\") LET m = DATE_TRUNC(d, \"month\") LET q = DATE_TRUNC(d, \"quarter\") \
         LET since = FLOOR(DATE_DIFF(w, d, \"days\")) \
         FILTER DATE_DAYOFWEEK(w) != 1 OR since != (i + 6) % 7 OR DATE_DAYOFWEEK(d) != i % 7 \
             OR m != CONCAT(SUBSTRING(d, 0, 7), \"-01T00:00:00+00:00\") \
             OR DATE_YEAR(q) != DATE_YEAR(d) OR DATE_DAY(q) != 1 \
             OR DATE_MONTH(q) != 1 + 3 * FLOOR((DATE_MONTH(d) - 1) / 3) \
         RETURN [d, w, m, q]",
        &InMemoryDataset::new(),
        &HashMap::new(),
    )
    .unwrap();
    // The first of them was a Sunday.
    assert_eq!(rows, [] as [Value; 0]);
}

#[test]
fn rows_are_grouped_by_the_month_of_the_moment() {
    let rows = [
        ("2026-02-28T23:00:00-05:00", 1),
        ("2026-03-01T04:00:00Z", 2),
        ("2026-02-28T23:59:59Z", 4),
        ("2026-03-31T23:59:59.999Z", 8),
    ];
    let rows = rows.map(|(at, n)| json!({ "at": at, "n": n })).to_vec();
    let found = parse_and_execute(
        "FOR d IN c COLLECT month = DATE_TRUNC(d.at, \"month\") AGGREGATE n = SUM(d.n) \
         SORT month RETURN [month, n]",
        &InMemoryDataset::new().with_collection("c", rows),
        &HashMap::new(),
    )
    .unwrap();
    assert_eq!(
        found,
        [
            json!(["2026-02-01T00:00:00+00:00", 4.0]),
            json!(["2026-03-01T00:00:00+00:00", 11.0]),
        ]
    );
}

#[test]
fn the_ends_of_the_calendar_have_no_neighbours() {
    // The moment lies in a year that cannot be written.
    for date in ["9999-12-31T23:59:59-05:00", "0000-01-01T00:00:00+05:00"] {
        assert_eq!(
            parts(date),
            json!([null, null, null, null, null, null, null]),
            "{date}"
        );
        assert_eq!(start(date, "day"), json!(null), "{date}");
        assert!(
            run("DATE_TIMESTAMP(@d)", json!({ "d": date })).is_i64(),
            "{date}"
        );
    }
    assert_eq!(
        parts("9999-12-31T23:59:59Z"),
        json!([9999, 12, 31, 23, 59, 59, 5])
    );
    assert_eq!(parts("0000-01-01"), json!([0, 1, 1, 0, 0, 0, 6]));
    assert_eq!(
        start("0000-01-05", "year"),
        json!("0000-01-01T00:00:00+00:00")
    );
    assert_eq!(
        start("0000-01-03", "week"),
        json!("0000-01-03T00:00:00+00:00")
    );
    // Its Monday was in the year before.
    assert_eq!(start("0000-01-02", "week"), json!(null));
}

#[test]
fn what_is_no_date_or_no_unit_is_null() {
    for value in [
        json!(null),
        json!(true),
        json!(1_796_327_107_000_i64),
        json!([]),
        json!({}),
        json!(""),
        json!("yesterday"),
        json!("2026-02-30"),
        json!("2026-12-03T19:45:07"),
    ] {
        let binds = json!({ "v": value });
        for expression in [
            "DATE_TRUNC(@v, \"day\")",
            "DATE_DAYOFWEEK(@v)",
            "DATE_MONTH(@v)",
        ] {
            assert_eq!(
                run(expression, binds.clone()),
                json!(null),
                "{expression} {value}"
            );
        }
        let unit = run("DATE_TRUNC(\"2026-12-28\", @v)", binds);
        assert_eq!(unit, json!(null), "unit {value}");
    }
    for unit in ["m", "decade", "dayss", "s", "day ", "isoweek"] {
        assert_eq!(start("2026-12-28", unit), json!(null), "{unit}");
    }
}

#[test]
fn a_shifted_date_keeps_the_offset_it_had() {
    let shifted = run(
        "DATE_ADD(\"2026-02-28T23:00:00-05:00\", 1, \"hours\")",
        json!({}),
    );
    assert_eq!(shifted, json!("2026-03-01T00:00:00-05:00"));
}

#[test]
fn the_number_of_arguments_is_checked_before_the_query_runs() {
    for call in [
        "DATE_TRUNC(\"2026-12-28\")",
        "DATE_DAYOFWEEK()",
        "DATE_TRUNC(1, 2, 3)",
    ] {
        assert!(parse_and_plan(&format!("RETURN {call}")).is_err(), "{call}");
    }
}
