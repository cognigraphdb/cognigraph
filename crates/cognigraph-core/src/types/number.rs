//! Exact comparison of JSON numbers, the one rule CGQL `==`, ordering,
//! grouping and membership share. A JSON number here is an `i64`, a `u64`
//! or a finite `f64`. Integers compare by value; an integer and a float
//! compare as the exact mathematical values they denote, so an integer
//! equals a float only when the float is that integer; floats compare as
//! doubles (`-0.0 == 0.0`).

use std::cmp::Ordering;

use serde_json::Number;

/// 2^127 as a double: every integral double below it in magnitude is an
/// `i128` exactly.
const I128_BOUND: f64 = 170_141_183_460_469_231_731_687_303_715_884_105_728.0;

/// The value of an integer number, or `None` for a float.
fn integer(number: &Number) -> Option<i128> {
    number
        .as_i64()
        .map(i128::from)
        .or_else(|| number.as_u64().map(i128::from))
}

fn float(number: &Number) -> f64 {
    // Not an integer, so a finite double.
    number.as_f64().unwrap_or(0.0)
}

/// `integer` against the double `x`, exactly.
fn integer_against_float(integer: i128, x: f64) -> Ordering {
    if x >= I128_BOUND {
        return Ordering::Less;
    }
    if x < -I128_BOUND {
        return Ordering::Greater;
    }
    let floor = x.floor();
    // In range, so the cast is exact.
    match integer.cmp(&(floor as i128)) {
        Ordering::Equal if x > floor => Ordering::Less,
        other => other,
    }
}

/// The double that a number is exactly, or `None` for an integer that may
/// not be one: up to 2^53 each is. Nearly all numbers are, and two of them
/// compare without a wider integer.
fn double(number: &Number) -> Option<f64> {
    match number.as_i64() {
        Some(small) => (small.unsigned_abs() <= 1 << 53).then_some(small as f64),
        None => number.is_f64().then(|| float(number)),
    }
}

/// Total order of two JSON numbers by their exact values.
pub fn number_cmp(left: &Number, right: &Number) -> Ordering {
    if let (Some(l), Some(r)) = (double(left), double(right)) {
        return l.partial_cmp(&r).unwrap_or(Ordering::Equal);
    }
    match (integer(left), integer(right)) {
        (Some(l), Some(r)) => l.cmp(&r),
        (Some(l), None) => integer_against_float(l, float(right)),
        (None, Some(r)) => integer_against_float(r, float(left)).reverse(),
        (None, None) => float(left)
            .partial_cmp(&float(right))
            .unwrap_or(Ordering::Equal),
    }
}

/// What a number is under [`number_cmp`] equality: two numbers have the same
/// identity exactly when they compare equal. Integral values (integers, and
/// floats without a fraction below 2^127 in magnitude) are their integer;
/// other floats are their bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NumberIdentity {
    Integral(i128),
    Float(u64),
}

pub fn number_identity(number: &Number) -> NumberIdentity {
    if let Some(value) = integer(number) {
        return NumberIdentity::Integral(value);
    }
    let x = float(number);
    if x.fract() == 0.0 && x.abs() < I128_BOUND {
        // `-0.0` lands on 0 with `0`.
        NumberIdentity::Integral(x as i128)
    } else {
        NumberIdentity::Float(x.to_bits())
    }
}

/// The JSON spellings of the numbers equal to `number`: the integer (when it
/// fits an `i64` or `u64`), the double (when it is exact) and, for zero,
/// `-0.0`. A stored value equals `number` exactly when its spelling is one
/// of these.
pub fn equal_numbers(number: &Number) -> Vec<Number> {
    let mut out = vec![number.clone()];
    if let NumberIdentity::Integral(value) = number_identity(number) {
        if let Ok(small) = i64::try_from(value) {
            out.push(Number::from(small));
        } else if let Ok(large) = u64::try_from(value) {
            out.push(Number::from(large));
        }
        let x = value as f64;
        if x.abs() < I128_BOUND && x as i128 == value {
            out.extend(Number::from_f64(x));
            if value == 0 {
                out.extend(Number::from_f64(-0.0));
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|n| seen.insert(n.to_string()));
    out
}

#[cfg(test)]
#[path = "number_tests.rs"]
mod number_tests;
