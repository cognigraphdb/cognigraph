//! The aggregates: functions of a list that take it one value at a time.

use std::cmp::Ordering;

use serde_json::Value;

use super::numeric::{exact_integer, json_number};
use super::statistics::{Middle, Of, Spread};
use super::total_order;
use super::value::Distinct;

/// The functions `AGGREGATE` takes.
pub(crate) const AGGREGATES: [&str; 13] = [
    "SUM",
    "AVG",
    "MIN",
    "MAX",
    "MEDIAN",
    "PERCENTILE",
    "VARIANCE",
    "VARIANCE_SAMPLE",
    "STDDEV",
    "STDDEV_SAMPLE",
    "COUNT",
    "COUNT_DISTINCT",
    "UNIQUE",
];

/// The name of an aggregate given in any case.
pub(crate) fn aggregate_name(function: &str) -> Option<&'static str> {
    AGGREGATES
        .into_iter()
        .find(|name| name.eq_ignore_ascii_case(function))
}

/// One of [`AGGREGATES`] fed one value at a time. The array functions of the
/// same names are built on it (`COUNT` and `COUNT_DISTINCT` have none), so a
/// grouped aggregate and the function over the group's list cannot differ.
///
/// `MIN` and `MAX` skip nulls and keep the first and the last value in the
/// order `SORT` uses, whatever its type, as it was given: an ISO date is
/// compared as the text it is, an integer beyond 2^53 is not rounded, and an
/// integer stays an integer. Of equal values the first is kept. `SUM`, `AVG`
/// and the statistics skip what is not a number: see [`Total`], [`Spread`] and
/// [`Middle`].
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
    Middle(Middle),
    Variance(Spread, Of),
    Deviation(Spread, Of),
    Count(usize),
    CountDistinct(Distinct),
    Unique { met: Distinct, first: Vec<Value> },
}

/// What an accumulator keeps of the value it was just given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kept {
    Nothing,
    /// The number, until the result is known.
    Number,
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
    /// The accumulator for an aggregate function name, any case, and what the
    /// function is given besides the values.
    pub(crate) fn new(function: &str, rest: &[Value]) -> Option<Self> {
        Some(match aggregate_name(function)? {
            "SUM" => Running::Sum(Total::default()),
            "AVG" => Running::Avg {
                total: Total::default(),
                count: 0,
            },
            "MIN" => Running::Min(None),
            "MAX" => Running::Max(None),
            "MEDIAN" => Running::Middle(Middle::median()),
            "PERCENTILE" => Running::Middle(Middle::percentile(rest)),
            "VARIANCE" => Running::Variance(Spread::default(), Of::Population),
            "VARIANCE_SAMPLE" => Running::Variance(Spread::default(), Of::Sample),
            "STDDEV" => Running::Deviation(Spread::default(), Of::Population),
            "STDDEV_SAMPLE" => Running::Deviation(Spread::default(), Of::Sample),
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
            Running::Middle(numbers) => match numbers.add(value) {
                true => Kept::Number,
                false => Kept::Nothing,
            },
            Running::Variance(spread, _) | Running::Deviation(spread, _) => {
                spread.add(value);
                Kept::Nothing
            }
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
            Running::Middle(numbers) => numbers.found(),
            Running::Variance(spread, of) => spread.variance(of).map_or(Value::Null, json_number),
            Running::Deviation(spread, of) => spread
                .variance(of)
                .map_or(Value::Null, |variance| json_number(variance.sqrt())),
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
    let running = Running::new(function, &args[1..]);
    let (Some(items), Some(mut running)) = (args[0].as_array(), running) else {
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

pub(super) fn fn_median(args: &[Value]) -> Value {
    aggregate(args, "MEDIAN")
}

pub(super) fn fn_percentile(args: &[Value]) -> Value {
    aggregate(args, "PERCENTILE")
}

pub(super) fn fn_variance(args: &[Value]) -> Value {
    aggregate(args, "VARIANCE")
}

pub(super) fn fn_variance_sample(args: &[Value]) -> Value {
    aggregate(args, "VARIANCE_SAMPLE")
}

pub(super) fn fn_stddev(args: &[Value]) -> Value {
    aggregate(args, "STDDEV")
}

pub(super) fn fn_stddev_sample(args: &[Value]) -> Value {
    aggregate(args, "STDDEV_SAMPLE")
}
