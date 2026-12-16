//! CGQL date functions.
//!
//! Inputs follow the documented grammar: an RFC 3339 date-time (`T`, `t` or a
//! space between date and time, `Z`/`z` or a `±HH:MM` offset, any number of
//! fraction digits, of which nine are kept) or a zero-padded `YYYY-MM-DD`
//! date, read as UTC midnight. Anything else is null. Results use the stored
//! RFC 3339 layout of [`cognigraph_core::timestamp`].

use cognigraph_core::timestamp::{Duration, OffsetDateTime, format_rfc3339, now_rfc3339};
use serde_json::{Value, json};
use time::format_description::well_known::Rfc3339;
use time::macros::format_description;
use time::{Date, Time};

use super::numeric::json_number;

pub(super) fn parse_datetime(value: &Value) -> Option<OffsetDateTime> {
    let s = value.as_str()?;
    OffsetDateTime::parse(s, &Rfc3339).ok().or_else(|| {
        Date::parse(
            s,
            format_description!("[year repr:full sign:automatic]-[month]-[day]"),
        )
        .ok()
        .filter(|_| s.len() == 10 && s.as_bytes()[0].is_ascii_digit())
        .map(|date| date.with_time(Time::MIDNIGHT).assume_utc())
    })
}

pub(super) fn date_part(args: &[Value], part: fn(&OffsetDateTime) -> i64) -> Value {
    parse_datetime(&args[0]).map_or(Value::Null, |d| json!(part(&d)))
}

/// Epoch milliseconds, rounded toward negative infinity.
pub(super) fn timestamp_millis(value: &OffsetDateTime) -> i64 {
    value.unix_timestamp_nanos().div_euclid(1_000_000) as i64
}

#[cfg(test)]
thread_local! {
    static CLOCK_TICK: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
#[test]
fn one_clock_sample_per_execution_including_analyze() {
    use crate::{InMemoryDataset, parse_and_execute};
    let data = InMemoryDataset::new();
    CLOCK_TICK.set(Some(0));
    for (prefix, expected) in [("", 1), ("EXPLAIN ANALYZE ", 2)] {
        let q = format!(r#"{prefix}FOR i IN [1,2] RETURN DOCUMENT(CONCAT("c/", NOW()))"#);
        let rows = parse_and_execute(&q, &data, &Default::default()).unwrap();
        if prefix.is_empty() {
            assert_eq!(rows, [Value::Null, Value::Null]);
        }
        assert_eq!(CLOCK_TICK.get(), Some(expected));
    }
    CLOCK_TICK.set(None);
}

pub(super) fn fn_now(_args: &[Value]) -> Value {
    #[cfg(test)]
    if let Some(tick) = CLOCK_TICK.get() {
        CLOCK_TICK.set(Some(tick + 1));
        return json!(format!("2026-01-01T00:00:{tick:02}Z"));
    }
    json!(now_rfc3339())
}

pub(super) fn fn_date_diff(args: &[Value]) -> Value {
    let (Some(from), Some(to), Some(unit)) = (
        parse_datetime(&args[0]),
        parse_datetime(&args[1]),
        args[2].as_str(),
    ) else {
        return Value::Null;
    };
    let seconds = (to - from).whole_milliseconds() as f64 / 1000.0;
    let factor = match unit.to_ascii_lowercase().as_str() {
        "days" => 86_400.0,
        "hours" => 3_600.0,
        "minutes" => 60.0,
        "seconds" => 1.0,
        _ => return Value::Null,
    };
    json_number(seconds / factor)
}

/// `DATE_ADD(date, amount, unit)` → RFC 3339 string.
///
/// Units match `DATE_DIFF` exactly (days/hours/minutes/seconds) so the two are
/// inverses. Calendar units (months, years) are deliberately absent: they are
/// not a fixed number of seconds, so "+1 month" needs a documented convention
/// for month-end that this registry has no way to express yet.
pub(super) fn fn_date_add(args: &[Value]) -> Value {
    let (Some(base), Some(amount), Some(unit)) =
        (parse_datetime(&args[0]), args[1].as_f64(), args[2].as_str())
    else {
        return Value::Null;
    };
    let seconds = match unit.to_ascii_lowercase().as_str() {
        "days" => amount * 86_400.0,
        "hours" => amount * 3_600.0,
        "minutes" => amount * 60.0,
        "seconds" => amount,
        _ => return Value::Null,
    };
    if !seconds.is_finite() {
        return Value::Null;
    }
    let delta = Duration::milliseconds((seconds * 1000.0).round() as i64);
    match base.checked_add(delta) {
        // RFC 3339 has four-digit years only.
        Some(shifted) if (0..=9999).contains(&shifted.year()) => json!(format_rfc3339(shifted)),
        _ => Value::Null,
    }
}

#[cfg(test)]
#[path = "date_tests.rs"]
mod tests;
