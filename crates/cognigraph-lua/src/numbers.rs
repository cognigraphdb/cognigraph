//! JSON numbers across the Lua boundary.
//!
//! LuaJIT has one number type, a double, and mlua's serde bridge reads every
//! whole-valued number back as an integer. Two things would change silently
//! when a document is read into a script and written back:
//!
//! - an integer beyond ±2^53, which a double cannot hold exactly, would be
//!   rounded. It enters Lua as an [`ExactInteger`] instead: an opaque value
//!   that converts back to the same integer, compares with `==`, converts
//!   with `tostring` and `..`, and refuses arithmetic and ordering with an
//!   error that names it;
//! - a whole-valued float (`1.0`, the zeros of an embedding) would come back
//!   as an integer. Each table built from JSON records which of its keys held
//!   such a float, in a weak-keyed table in the Lua registry that scripts
//!   cannot reach, and a whole number under a recorded key is written back as
//!   a float. A value copied to a new table or key loses that record and is
//!   written the way Lua numbers always are.

use std::fmt;

use mlua::prelude::*;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Number, Value};

/// 2^53: every integer up to this magnitude has an exact double.
const EXACT_LIMIT: u64 = 1 << 53;

/// Registry name of the weak-keyed table: table -> set of keys whose JSON
/// value was a whole-valued float.
const WHOLE_FLOATS: &str = "cognigraph.whole_floats";

/// An integer beyond ±2^53, kept exact while a script holds it. Positive
/// values are always `Unsigned` and negative ones `Signed`, so equal integers
/// are equal values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExactInteger {
    Signed(i64),
    Unsigned(u64),
}

impl ExactInteger {
    /// The exact value for a JSON number a double cannot hold, if it is one.
    pub(crate) fn of(number: &Number) -> Option<Self> {
        if let Some(value) = number.as_u64() {
            (value > EXACT_LIMIT).then_some(Self::Unsigned(value))
        } else {
            let value = number.as_i64()?;
            (value.unsigned_abs() > EXACT_LIMIT).then_some(Self::Signed(value))
        }
    }

    fn refusal(&self) -> LuaError {
        LuaError::external(format!(
            "the integer {self} is beyond ±2^53 and has no exact Lua number: it can be \
             stored, compared with == and converted with tostring(), but not used in \
             arithmetic or ordering"
        ))
    }
}

impl fmt::Display for ExactInteger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Signed(value) => write!(f, "{value}"),
            Self::Unsigned(value) => write!(f, "{value}"),
        }
    }
}

impl Serialize for ExactInteger {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Signed(value) => serializer.serialize_i64(*value),
            Self::Unsigned(value) => serializer.serialize_u64(*value),
        }
    }
}

impl LuaUserData for ExactInteger {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(LuaMetaMethod::ToString, |_, this, ()| Ok(this.to_string()));
        methods.add_meta_method(LuaMetaMethod::Eq, |_, this, other: LuaAnyUserData| {
            Ok(other
                .borrow::<ExactInteger>()
                .is_ok_and(|other| *other == *this))
        });
        methods.add_meta_function(
            LuaMetaMethod::Concat,
            |lua, (left, right): (LuaValue, LuaValue)| {
                Ok(format!("{}{}", text(lua, &left)?, text(lua, &right)?))
            },
        );
        for method in [
            LuaMetaMethod::Add,
            LuaMetaMethod::Sub,
            LuaMetaMethod::Mul,
            LuaMetaMethod::Div,
            LuaMetaMethod::Mod,
            LuaMetaMethod::Pow,
            LuaMetaMethod::Unm,
            LuaMetaMethod::Lt,
            LuaMetaMethod::Le,
        ] {
            methods.add_meta_function(method, |_, operands: LuaMultiValue| {
                let exact = operands
                    .iter()
                    .find_map(|operand| match operand {
                        LuaValue::UserData(data) => data.borrow::<ExactInteger>().ok().map(|v| *v),
                        _ => None,
                    })
                    .expect("the metamethod belongs to an exact integer operand");
                Err::<(), _>(exact.refusal())
            });
        }
    }
}

/// The text of one operand of `..`.
fn text(lua: &Lua, value: &LuaValue) -> LuaResult<String> {
    if let LuaValue::UserData(data) = value
        && let Ok(exact) = data.borrow::<ExactInteger>()
    {
        return Ok(exact.to_string());
    }
    match lua.coerce_string(value.clone())? {
        Some(text) => Ok(text.to_str()?.to_string()),
        None => Err(LuaError::external(format!(
            "attempt to concatenate a {} value",
            value.type_name()
        ))),
    }
}

/// The weak-keyed table of whole-valued float keys, created on first use.
fn whole_floats(lua: &Lua) -> LuaResult<LuaTable> {
    if let Some(table) = lua.named_registry_value::<Option<LuaTable>>(WHOLE_FLOATS)? {
        return Ok(table);
    }
    let table = lua.create_table()?;
    let weak = lua.create_table()?;
    weak.raw_set("__mode", "k")?;
    table.set_metatable(Some(weak))?;
    lua.set_named_registry_value(WHOLE_FLOATS, &table)?;
    Ok(table)
}

fn is_whole_float(number: &Number) -> bool {
    number
        .as_f64()
        .is_some_and(|value| number.is_f64() && value.is_finite() && value.fract() == 0.0)
}

/// A value for Lua: mlua's conversion, with exact integers and whole-float
/// records added.
pub(crate) fn to_lua<T: Serialize + ?Sized>(lua: &Lua, value: &T) -> LuaResult<LuaValue> {
    let json = serde_json::to_value(value).map_err(LuaError::external)?;
    if let Value::Number(number) = &json
        && let Some(exact) = ExactInteger::of(number)
    {
        return Ok(LuaValue::UserData(lua.create_ser_userdata(exact)?));
    }
    let converted = lua.to_value(&json)?;
    mark(lua, &whole_floats(lua)?, &json, &converted)?;
    Ok(converted)
}

fn mark(lua: &Lua, floats: &LuaTable, json: &Value, converted: &LuaValue) -> LuaResult<()> {
    let LuaValue::Table(table) = converted else {
        return Ok(());
    };
    for (key, value) in entries(lua, json)? {
        match value {
            Value::Number(number) => {
                if let Some(exact) = ExactInteger::of(number) {
                    table.raw_set(key, lua.create_ser_userdata(exact)?)?;
                } else if is_whole_float(number) {
                    let keys = match floats.raw_get::<Option<LuaTable>>(table)? {
                        Some(keys) => keys,
                        None => {
                            let keys = lua.create_table()?;
                            floats.raw_set(table, &keys)?;
                            keys
                        }
                    };
                    keys.raw_set(key, true)?;
                }
            }
            Value::Object(_) | Value::Array(_) => {
                let child = table.raw_get::<LuaValue>(key)?;
                mark(lua, floats, value, &child)?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// The Lua key of each member of a JSON object or array, with the member.
fn entries<'a>(lua: &Lua, json: &'a Value) -> LuaResult<Vec<(LuaValue, &'a Value)>> {
    match json {
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| Ok((LuaValue::String(lua.create_string(key)?), value)))
            .collect(),
        Value::Array(items) => Ok(items
            .iter()
            .enumerate()
            .map(|(index, value)| (LuaValue::Integer((index + 1) as _), value))
            .collect()),
        _ => Ok(Vec::new()),
    }
}

/// A value from Lua: mlua's conversion (exact integers serialize themselves),
/// with recorded whole-valued floats restored to floats.
pub(crate) fn from_lua<T: DeserializeOwned>(lua: &Lua, value: LuaValue) -> LuaResult<T> {
    let mut json: Value = lua.from_value(value.clone())?;
    restore(lua, &whole_floats(lua)?, &value, &mut json)?;
    serde_json::from_value(json).map_err(LuaError::external)
}

fn restore(lua: &Lua, floats: &LuaTable, value: &LuaValue, json: &mut Value) -> LuaResult<()> {
    let LuaValue::Table(table) = value else {
        return Ok(());
    };
    let keys = floats.raw_get::<Option<LuaTable>>(table)?;
    let members: Vec<(LuaValue, &mut Value)> = match json {
        Value::Object(map) => map
            .iter_mut()
            .map(|(key, value)| Ok((LuaValue::String(lua.create_string(key)?), value)))
            .collect::<LuaResult<_>>()?,
        Value::Array(items) => items
            .iter_mut()
            .enumerate()
            .map(|(index, value)| (LuaValue::Integer((index + 1) as _), value))
            .collect(),
        _ => return Ok(()),
    };
    for (key, json) in members {
        match json {
            Value::Number(number) if !number.is_f64() => {
                let recorded = match &keys {
                    Some(keys) => keys.raw_get::<bool>(key.clone())?,
                    None => false,
                };
                // The record says the key held a whole float when it was
                // read. A script may since have put an exact integer there:
                // that value carries its own digits and stays an integer.
                if recorded
                    && !holds_exact_integer(&table.raw_get::<LuaValue>(key)?)
                    && let Some(float) = number.as_f64().and_then(Number::from_f64)
                {
                    *number = float;
                }
            }
            Value::Object(_) | Value::Array(_) => {
                let child = table.raw_get::<LuaValue>(key)?;
                restore(lua, floats, &child, json)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn holds_exact_integer(value: &LuaValue) -> bool {
    matches!(value, LuaValue::UserData(data) if data.is::<ExactInteger>())
}

#[cfg(test)]
#[path = "numbers_tests.rs"]
mod tests;
