use std::cmp::Ordering;

use serde_json::Value;

use super::total_order;
use super::value::Distinct;

pub(super) fn fn_cosine_similarity(args: &[Value]) -> Value {
    let (Some(a), Some(b)) = (
        args[0]
            .as_array()
            .and_then(|v| v.iter().map(Value::as_f64).collect::<Option<Vec<_>>>()),
        args[1]
            .as_array()
            .and_then(|v| v.iter().map(Value::as_f64).collect::<Option<Vec<_>>>()),
    ) else {
        return Value::Null;
    };
    if a.is_empty() || a.len() != b.len() {
        return Value::Null;
    }
    let dot: f64 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
    let na = a.iter().map(|v| v * v).sum::<f64>().sqrt();
    let nb = b.iter().map(|v| v * v).sum::<f64>().sqrt();
    if na == 0.0 || nb == 0.0 {
        return Value::Null;
    }
    json_number(dot / (na * nb))
}

pub(super) fn number(value: &Value) -> Option<f64> {
    value.as_f64()
}

/// An integer, signed or unsigned, widened so that any two of them combine
/// without overflow (a product of two 64-bit values is checked).
pub(crate) fn exact_integer(value: &Value) -> Option<i128> {
    value
        .as_i64()
        .map(i128::from)
        .or_else(|| value.as_u64().map(i128::from))
}

/// An exact result as a JSON integer, when one of the 64-bit kinds holds it.
pub(crate) fn integer_value(value: i128) -> Option<Value> {
    i64::try_from(value)
        .map(Value::from)
        .or_else(|_| u64::try_from(value).map(Value::from))
        .ok()
}

pub(super) fn json_number(value: f64) -> Value {
    serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
}

/// Every magnitude of a 64-bit integer is a 64-bit integer, `i64::MIN`'s
/// included, so an integer stays exact.
pub(super) fn fn_abs(args: &[Value]) -> Value {
    if let Some(integer) = exact_integer(&args[0]) {
        return integer_value(integer.abs()).unwrap_or(Value::Null);
    }
    number(&args[0]).map_or(Value::Null, |n| json_number(n.abs()))
}

/// An integer is already rounded and comes back as itself; a double goes
/// through `round` and stays a double.
fn rounded(value: &Value, round: fn(f64) -> f64) -> Value {
    if exact_integer(value).is_some() {
        return value.clone();
    }
    number(value).map_or(Value::Null, |n| json_number(round(n)))
}

pub(super) fn fn_floor(args: &[Value]) -> Value {
    rounded(&args[0], f64::floor)
}

pub(super) fn fn_ceil(args: &[Value]) -> Value {
    rounded(&args[0], f64::ceil)
}

pub(super) fn fn_round(args: &[Value]) -> Value {
    rounded(&args[0], f64::round)
}

/// The functions `AGGREGATE` takes.
pub(crate) const AGGREGATES: [&str; 7] = [
    "SUM",
    "AVG",
    "MIN",
    "MAX",
    "COUNT",
    "COUNT_DISTINCT",
    "UNIQUE",
];

/// One of [`AGGREGATES`] fed one value at a time. The array functions `SUM`,
/// `AVG`, `MIN` and `MAX` are built on it, so a grouped aggregate and the
/// function over the group's list cannot differ.
///
/// `MIN` and `MAX` skip nulls and keep the first and the last value in the
/// order `SORT` uses, whatever its type, as it was given: an ISO date is
/// compared as the text it is, an integer beyond 2^53 is not rounded, and an
/// integer stays an integer. Of equal values the first is kept. `SUM` and
/// `AVG` skip what is not a number and return a double: see [`Total`].
///
/// The others take a null for the value it is: `COUNT` is the `LENGTH` of the
/// list, `UNIQUE` what the array function of that name returns, and
/// `COUNT_DISTINCT` the `LENGTH` of that.
#[derive(Debug, Clone)]
pub(crate) enum Running {
    Sum(Total),
    Avg { total: Total, count: usize },
    Min(Option<Value>),
    Max(Option<Value>),
    Count(usize),
    CountDistinct(Distinct),
    Unique { met: Distinct, first: Vec<Value> },
}

/// What an accumulator keeps of the value it was just given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kept {
    Nothing,
    /// A copy, in place of the one it held.
    Instead,
    /// A key of so many bytes, and a copy as well if `copy`, besides all it
    /// holds.
    Besides {
        key: usize,
        copy: bool,
    },
}

/// A running sum. Integers are added exactly and apart from the doubles, so
/// large ones that cancel leave the right rest whatever their order; the
/// integer total becomes a double once, at the end. (Overflowing it would
/// take 2^63 values.)
///
/// The doubles start at a positive zero: a sum with nothing to add is 0, and
/// since 0.0 + -0.0 is 0.0 under IEEE 754, no sum is ever a negative zero.
/// (`Iterator::sum` starts from -0.0.)
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Total {
    integers: i128,
    doubles: f64,
}

impl Total {
    fn add(&mut self, value: &Value, double: f64) {
        match exact_integer(value) {
            Some(integer) => self.integers += integer,
            None => self.doubles += double,
        }
    }

    fn value(self) -> f64 {
        // Combine an integral double subtotal before rounding the integers.
        // In particular, (2^53 + 1) + -2^53.0 must keep the one. Outside
        // i128, or with a fractional subtotal, use ordinary double addition.
        if self.integers != 0
            && self.doubles != 0.0
            && self.doubles >= i128::MIN as f64
            && self.doubles < (1_u128 << 127) as f64
            && self.doubles.fract() == 0.0
            && let Some(combined) = self.integers.checked_add(self.doubles as i128)
        {
            return combined as f64;
        }
        self.integers as f64 + self.doubles
    }
}

impl Running {
    /// The accumulator for an aggregate function name, any case.
    pub(crate) fn new(function: &str) -> Option<Self> {
        Some(match function.to_ascii_uppercase().as_str() {
            "SUM" => Running::Sum(Total::default()),
            "AVG" => Running::Avg {
                total: Total::default(),
                count: 0,
            },
            "MIN" => Running::Min(None),
            "MAX" => Running::Max(None),
            "COUNT" => Running::Count(0),
            "COUNT_DISTINCT" => Running::CountDistinct(Distinct::default()),
            "UNIQUE" => Running::Unique {
                met: Distinct::default(),
                first: Vec::new(),
            },
            _ => return None,
        })
    }

    pub(crate) fn push(&mut self, value: &Value) -> Kept {
        match self {
            Running::Sum(total) => {
                if let Some(n) = value.as_f64() {
                    total.add(value, n);
                }
                Kept::Nothing
            }
            Running::Avg { total, count } => {
                if let Some(n) = value.as_f64() {
                    total.add(value, n);
                    *count += 1;
                }
                Kept::Nothing
            }
            Running::Min(kept) => keep(kept, value, Ordering::Less),
            Running::Max(kept) => keep(kept, value, Ordering::Greater),
            Running::Count(count) => {
                *count += 1;
                Kept::Nothing
            }
            Running::CountDistinct(met) => match met.add(value) {
                Some(key) => Kept::Besides { key, copy: false },
                None => Kept::Nothing,
            },
            Running::Unique { met, first } => match met.add(value) {
                Some(key) => {
                    first.push(value.clone());
                    Kept::Besides { key, copy: true }
                }
                None => Kept::Nothing,
            },
        }
    }

    pub(crate) fn finish(self) -> Value {
        match self {
            Running::Sum(total) => json_number(total.value()),
            Running::Avg { count: 0, .. } => Value::Null,
            // A tiny negative total divided by the count can round to -0.0;
            // adding 0.0 turns that into 0.0 and changes no other value.
            Running::Avg { total, count } => json_number(total.value() / count as f64 + 0.0),
            Running::Min(found) | Running::Max(found) => found.unwrap_or(Value::Null),
            Running::Count(count) => Value::from(count),
            Running::CountDistinct(met) => Value::from(met.len()),
            Running::Unique { first, .. } => Value::Array(first),
        }
    }
}

/// Keep `value` when it stands on the `wanted` side of what is kept. A null is
/// the absence of a value, not the least one.
fn keep(kept: &mut Option<Value>, value: &Value, wanted: Ordering) -> Kept {
    let better = !value.is_null()
        && kept
            .as_ref()
            .is_none_or(|held| total_order(value, held) == wanted);
    if !better {
        return Kept::Nothing;
    }
    *kept = Some(value.clone());
    Kept::Instead
}

/// An aggregate over an array argument; anything else is null.
fn aggregate(args: &[Value], function: &str) -> Value {
    let (Some(items), Some(mut running)) = (args[0].as_array(), Running::new(function)) else {
        return Value::Null;
    };
    for item in items {
        running.push(item);
    }
    running.finish()
}

pub(super) fn fn_min(args: &[Value]) -> Value {
    aggregate(args, "MIN")
}

pub(super) fn fn_max(args: &[Value]) -> Value {
    aggregate(args, "MAX")
}

pub(super) fn fn_sum(args: &[Value]) -> Value {
    aggregate(args, "SUM")
}

pub(super) fn fn_avg(args: &[Value]) -> Value {
    aggregate(args, "AVG")
}
