//! JSON numbers across the Lua boundary.
//!
//! LuaJIT has one number type, a double, and a whole-valued number is written
//! as an integer. Two things would change silently when a document is read
//! into a script and written back:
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
use serde_json::{Number, Value};

use crate::failure::Failed;
use crate::raised::Raiser;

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

    /// The JSON number with the same digits.
    pub(crate) fn number(self) -> Number {
        match self {
            Self::Signed(value) => Number::from(value),
            Self::Unsigned(value) => Number::from(value),
        }
    }

    fn refusal(&self) -> String {
        format!(
            "the integer {self} is beyond ±2^53 and has no exact Lua number: it can be \
             stored, compared with == and converted with tostring(), but not used in \
             arithmetic or ordering"
        )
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

impl LuaUserData for ExactInteger {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(LuaMetaMethod::ToString, |_, this, ()| Ok(this.to_string()));
        methods.add_meta_method(LuaMetaMethod::Eq, |_, this, other: LuaAnyUserData| {
            Ok(other
                .borrow::<ExactInteger>()
                .is_ok_and(|other| *other == *this))
        });
    }
}

/// Gives exact integers their `..`, and makes arithmetic and ordering with
/// them errors that a script can catch like those of the bindings.
pub(crate) fn complete(lua: &Lua, raiser: &Raiser) -> LuaResult<()> {
    let metatable = lua
        .create_userdata(ExactInteger::Unsigned(0))?
        .metatable()?;
    let concat = raiser.function(lua, |lua, operands| {
        let mut joined = Vec::new();
        for operand in &operands {
            joined.extend(text(lua, operand)?);
        }
        Ok(LuaValue::String(lua.create_string(joined)?))
    })?;
    metatable.set(LuaMetaMethod::Concat, concat)?;
    let refuse = raiser.function(lua, |_, operands| {
        let exact = operands.iter().find_map(|operand| match operand {
            LuaValue::UserData(data) => data.borrow::<ExactInteger>().ok().map(|exact| *exact),
            _ => None,
        });
        Err(exact.map_or_else(
            || Failed::misuse("an operand is not a number"),
            |exact| Failed::misuse(exact.refusal()),
        ))
    })?;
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
        metatable.set(method, refuse.clone())?;
    }
    Ok(())
}

/// The text of one operand of `..`.
fn text(lua: &Lua, value: &LuaValue) -> Result<Vec<u8>, Failed> {
    if let LuaValue::UserData(data) = value
        && let Ok(exact) = data.borrow::<ExactInteger>()
    {
        return Ok(exact.to_string().into_bytes());
    }
    match lua.coerce_string(value.clone())? {
        Some(text) => Ok(text.as_bytes().to_vec()),
        None => Err(Failed::misuse(format!(
            "attempt to concatenate a {} value",
            crate::place::type_name(value)
        ))),
    }
}

/// The weak-keyed table registered as `name`, created on first use. An entry
/// goes with its key, so a record lasts as long as the table it is about.
pub(crate) fn weak_keyed(lua: &Lua, name: &str) -> LuaResult<LuaTable> {
    if let Some(table) = lua.named_registry_value::<Option<LuaTable>>(name)? {
        return Ok(table);
    }
    let table = lua.create_table()?;
    let weak = lua.create_table()?;
    weak.raw_set("__mode", "k")?;
    table.set_metatable(Some(weak))?;
    lua.set_named_registry_value(name, &table)?;
    Ok(table)
}

fn is_whole_float(number: &Number) -> bool {
    number
        .as_f64()
        .is_some_and(|value| number.is_f64() && value.is_finite() && value.fract() == 0.0)
}

/// A JSON number for Lua: a Lua number, or the exact value of an integer that
/// has none.
pub(crate) fn to_lua(lua: &Lua, number: &Number) -> LuaResult<LuaValue> {
    if let Some(exact) = ExactInteger::of(number) {
        return Ok(LuaValue::UserData(lua.create_userdata(exact)?));
    }
    match number.as_i64() {
        Some(value) => Ok(LuaValue::Integer(value)),
        None => number
            .as_f64()
            .map(LuaValue::Number)
            .ok_or_else(|| LuaError::external(format!("{number} has no Lua number"))),
    }
}

/// A whole number from Lua: a float where one was read, else an integer.
pub(crate) fn whole(number: Number, was_float: bool) -> Number {
    match number.as_f64().and_then(Number::from_f64) {
        Some(float) if was_float => float,
        _ => number,
    }
}

/// The records of which keys of which tables held a whole-valued float.
pub(crate) struct WholeFloats {
    lua: Lua,
    records: LuaTable,
}

impl WholeFloats {
    pub(crate) fn of(lua: &Lua) -> LuaResult<Self> {
        Ok(Self {
            lua: lua.clone(),
            records: weak_keyed(lua, WHOLE_FLOATS)?,
        })
    }

    /// Records `key` of `table` if `item`, the JSON put there, is a
    /// whole-valued float. `keys` is the table's record once it has one.
    pub(crate) fn record(
        &self,
        table: &LuaTable,
        keys: &mut Option<LuaTable>,
        item: &Value,
        key: impl IntoLua,
    ) -> LuaResult<()> {
        if !matches!(item, Value::Number(number) if is_whole_float(number)) {
            return Ok(());
        }
        let keys = match keys {
            Some(keys) => keys,
            None => {
                let record = self.lua.create_table()?;
                self.records.raw_set(table, &record)?;
                keys.insert(record)
            }
        };
        keys.raw_set(key, true)
    }

    /// The record of a table, if it has one.
    pub(crate) fn keys(&self, table: &LuaTable) -> LuaResult<Option<LuaTable>> {
        self.records.raw_get(table)
    }
}

#[cfg(test)]
#[path = "numbers_tests.rs"]
mod tests;
