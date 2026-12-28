use serde_json::Value;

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

/// A function of one number, whose result is null where it is not finite.
fn of_number(value: &Value, function: fn(f64) -> f64) -> Value {
    // Adding a zero turns a negative one into a plain one and no other value
    // into another.
    number(value).map_or(Value::Null, |n| json_number(function(n) + 0.0))
}

pub(super) fn fn_sqrt(args: &[Value]) -> Value {
    of_number(&args[0], f64::sqrt)
}

pub(super) fn fn_exp(args: &[Value]) -> Value {
    of_number(&args[0], f64::exp)
}

pub(super) fn fn_log(args: &[Value]) -> Value {
    of_number(&args[0], f64::ln)
}

pub(super) fn fn_log10(args: &[Value]) -> Value {
    of_number(&args[0], f64::log10)
}

/// `POW(base, exponent)`: of two integers the exact integer while 64 bits hold
/// it, as a product of integers is; anything else is computed as doubles.
pub(super) fn fn_pow(args: &[Value]) -> Value {
    if let (Some(base), Some(exponent)) = (exact_integer(&args[0]), exact_integer(&args[1]))
        && exponent >= 0
    {
        // Beyond 32 bits only 0, 1 and -1 have a power that fits, and it
        // depends on nothing but whether the exponent is odd.
        let exponent = u32::try_from(exponent).unwrap_or(if exponent % 2 == 0 {
            u32::MAX - 1
        } else {
            u32::MAX
        });
        if let Some(exact) = base.checked_pow(exponent).and_then(integer_value) {
            return exact;
        }
    }
    match (number(&args[0]), number(&args[1])) {
        (Some(base), Some(exponent)) => json_number(base.powf(exponent)),
        _ => Value::Null,
    }
}
