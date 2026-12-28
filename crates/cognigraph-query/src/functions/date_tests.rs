//! Results recorded with the previous `chrono` 0.4.45 implementation.

use super::*;

/// What is read from a text, with the offset it has there; the functions for
/// the parts give those of the moment in UTC.
fn parts(input: &str) -> Option<[i64; 7]> {
    parse_datetime(&json!(input)).map(|d| {
        [
            i64::from(d.year()),
            i64::from(u8::from(d.month())),
            i64::from(d.day()),
            i64::from(d.hour()),
            i64::from(d.minute()),
            i64::from(d.second()),
            fn_date_timestamp(&[json!(input)]).as_i64().unwrap(),
        ]
    })
}

fn add_one_and_a_half_seconds(input: &str) -> Value {
    fn_date_add(&[json!(input), json!(1.5), json!("seconds")])
}

#[test]
fn documented_inputs_match_the_chrono_results() {
    let cases: [(&str, [i64; 7], &str); 11] = [
        (
            "2026-12-03T19:45:07Z",
            [2026, 12, 3, 19, 45, 7, 1_796_327_107_000],
            "2026-12-03T19:45:08.500+00:00",
        ),
        (
            "2026-12-03T19:45:07.471276841+00:00",
            [2026, 12, 3, 19, 45, 7, 1_796_327_107_471],
            "2026-12-03T19:45:08.971276841+00:00",
        ),
        (
            "2026-12-03t19:45:07z",
            [2026, 12, 3, 19, 45, 7, 1_796_327_107_000],
            "2026-12-03T19:45:08.500+00:00",
        ),
        (
            "2026-12-03 19:45:07Z",
            [2026, 12, 3, 19, 45, 7, 1_796_327_107_000],
            "2026-12-03T19:45:08.500+00:00",
        ),
        (
            "2026-12-03T19:45:07+02:00",
            [2026, 12, 3, 19, 45, 7, 1_796_319_907_000],
            "2026-12-03T19:45:08.500+02:00",
        ),
        (
            "2026-12-03T19:45:07-00:00",
            [2026, 12, 3, 19, 45, 7, 1_796_327_107_000],
            "2026-12-03T19:45:08.500+00:00",
        ),
        (
            "2026-12-03T19:45:07+23:59",
            [2026, 12, 3, 19, 45, 7, 1_796_240_767_000],
            "2026-12-03T19:45:08.500+23:59",
        ),
        (
            "2026-12-03T19:45:07.1234567891Z",
            [2026, 12, 3, 19, 45, 7, 1_796_327_107_123],
            "2026-12-03T19:45:08.623456789+00:00",
        ),
        (
            "1969-12-31T23:59:59.999Z",
            [1969, 12, 31, 23, 59, 59, -1],
            "1970-01-01T00:00:01.499+00:00",
        ),
        (
            "2026-12-03",
            [2026, 12, 3, 0, 0, 0, 1_796_256_000_000],
            "2026-12-03T00:00:01.500+00:00",
        ),
        (
            "0000-01-01",
            [0, 1, 1, 0, 0, 0, -62_167_219_200_000],
            "0000-01-01T00:00:01.500+00:00",
        ),
    ];
    for (input, expected_parts, expected_add) in cases {
        assert_eq!(parts(input), Some(expected_parts), "{input}");
        assert_eq!(
            add_one_and_a_half_seconds(input),
            json!(expected_add),
            "{input}"
        );
    }
    assert_eq!(
        parts("9999-12-31T23:59:59Z"),
        Some([9999, 12, 31, 23, 59, 59, 253_402_300_799_000])
    );
}

#[test]
fn inputs_outside_the_grammar_stay_null() {
    for input in [
        "not a date",
        "2026-12-03T19:45:07+0200",
        "2026-12-03T19:45:07",
        "2026-12-03T19:45Z",
        "2026-02-30",
        "20261203",
        "2026-12-03T24:00:00Z",
        "2026-12-03 ",
        "2026-12-03T19:45:07,5Z",
        "2026-12-03T19:45:07+24:00",
    ] {
        assert_eq!(parts(input), None, "{input}");
        assert_eq!(add_one_and_a_half_seconds(input), Value::Null, "{input}");
    }
}

/// A deliberate tightening.
#[test]
fn lenient_chrono_forms_and_range_edges_changed_on_purpose() {
    // chrono's `%Y-%m-%d` accepted these; the documented grammar does not.
    for input in ["2026-2-3", "2026-12-3", "+2026-12-03", " 2026-12-03"] {
        assert_eq!(parts(input), None, "{input}");
    }
    // chrono returned "+10000-01-01T00:00:00.500+00:00"; the range now ends at 9999.
    assert_eq!(
        add_one_and_a_half_seconds("9999-12-31T23:59:59Z"),
        Value::Null
    );
    // A leap second reads as the last nanosecond of :59 (chrono: the next
    // second's millisecond, 1_483_228_800_000).
    assert_eq!(
        parts("2016-12-31T23:59:60Z"),
        Some([2016, 12, 31, 23, 59, 59, 1_483_228_799_999])
    );
}
