//! `RANGE`, `REVERSE` and `POSITION`.

use serde_json::Value;

use super::numeric::{exact_integer, integer_value, json_number, number};
use super::value::flag;

/// What a number takes in a list.
const NUMBER_BYTES: u64 = 32;

/// The numbers `start + place * step` for so many places.
#[derive(Debug, PartialEq)]
struct Range {
    numbers: Numbers,
    /// As many as there can be when it is more.
    len: u64,
}

#[derive(Debug, PartialEq)]
enum Numbers {
    Whole { start: i128, step: i128 },
    Doubles { start: f64, step: f64 },
}

impl Range {
    /// Whole numbers from `start` as far as `stop`, none if it lies the other
    /// way.
    fn whole(start: i128, stop: i128, step: i128) -> Option<Self> {
        let ahead = if step > 0 {
            stop.saturating_sub(start)
        } else {
            start.saturating_sub(stop)
        };
        let steps = ahead.checked_div(step.abs())?;
        Some(Self {
            numbers: Numbers::Whole { start, step },
            len: if ahead < 0 {
                0
            } else {
                u64::try_from(steps.saturating_add(1)).unwrap_or(u64::MAX)
            },
        })
    }

    fn doubles(start: f64, stop: f64, step: f64) -> Option<Self> {
        // Not a number for a step of zero, infinite for ends too far apart.
        let steps = ((stop - start) / step).floor();
        if step == 0.0 || !(stop - start).is_finite() {
            return None;
        }
        // The division is rounded, so the last place may be one off.
        let within = |place: f64| {
            let reached = start + place * step;
            if step > 0.0 {
                reached <= stop
            } else {
                reached >= stop
            }
        };
        let steps = if within(steps + 1.0) {
            steps + 1.0
        } else if within(steps) {
            steps
        } else {
            steps - 1.0
        };
        Some(Self {
            numbers: Numbers::Doubles { start, step },
            // Less than none is none, and too many are the most there can be.
            len: (steps + 1.0) as u64,
        })
    }

    fn of(args: &[Value]) -> Option<Self> {
        let Some(step) = args.get(2) else {
            return Self::whole(cut(&args[0])?, cut(&args[1])?, 1);
        };
        let stop = number(&args[1])?;
        if let (Some(start), Some(step)) = (exact_integer(&args[0]), exact_integer(step)) {
            let stop = exact_integer(&args[1]).unwrap_or_else(|| {
                let nearer = if step > 0 { stop.floor() } else { stop.ceil() };
                nearer as i128
            });
            return Self::whole(start, stop, step);
        }
        Self::doubles(number(&args[0])?, stop, number(step)?)
    }

    fn at(&self, place: u64) -> Value {
        match self.numbers {
            Numbers::Whole { start, step } => {
                let reached = start + i128::from(place) * step;
                integer_value(reached).unwrap_or_else(|| json_number(reached as f64))
            }
            Numbers::Doubles { start, step } => json_number(start + place as f64 * step),
        }
    }
}

/// A number without its fraction, when 64 bits hold it.
fn cut(value: &Value) -> Option<i128> {
    exact_integer(value).or_else(|| {
        let whole = number(value)?.trunc();
        (whole >= i64::MIN as f64 && whole < u64::MAX as f64).then_some(whole as i128)
    })
}

/// `RANGE(start, stop [, step])`: the numbers from `start` to `stop`, both
/// included, and none when `start` lies past `stop`. Without a step the ends
/// are cut to whole numbers; with one they are taken as they are. A step of
/// zero leads nowhere: null.
pub(super) fn fn_range(args: &[Value], limit: u64) -> Option<Value> {
    let Some(range) = Range::of(args) else {
        return Some(Value::Null);
    };
    if range.len > limit / NUMBER_BYTES {
        return None;
    }
    Some((0..range.len).map(|place| range.at(place)).collect())
}

/// `REVERSE(list_or_text)`: the elements, or the characters, last to first.
pub(super) fn fn_reverse(mut args: Vec<Value>) -> Value {
    match args.pop() {
        Some(Value::Array(mut items)) => {
            items.reverse();
            Value::Array(items)
        }
        Some(Value::String(text)) => Value::String(text.chars().rev().collect()),
        _ => Value::Null,
    }
}

/// `POSITION(list, value [, as_index])`: whether the list holds the value, or
/// where the first one equal to it stands, -1 for nowhere.
pub(super) fn fn_position(args: &[Value]) -> Value {
    let (Some(items), Some(as_index)) = (args[0].as_array(), flag(args, 2)) else {
        return Value::Null;
    };
    let found = items
        .iter()
        .position(|item| cognigraph_core::values_equal(item, &args[1]));
    match (as_index, found) {
        (false, found) => Value::Bool(found.is_some()),
        (true, Some(place)) => Value::from(place),
        (true, None) => Value::from(-1),
    }
}

#[cfg(test)]
#[path = "list_tests.rs"]
mod tests;
