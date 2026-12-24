//! Values between Lua and JSON.
//!
//! A Lua table is a list, an object, both or neither, and a number may be one
//! JSON does not have. What a script holds is written as it is or refused with
//! its place named (`doc.list[2]`); nothing is dropped or guessed:
//!
//! - a table whose keys are 1 to n is a list, and one whose keys are text is
//!   an object. A gap in a list, a list with a name in it and a number as a
//!   name are refused;
//! - an empty table is a list, except one that was read as an object or that
//!   `graph.object` marked. Which those are is recorded beside them, in a
//!   weak-keyed table in the Lua registry that scripts cannot reach;
//! - `null` is a value of its own (see [`crate::null`]), and numbers keep
//!   their value and type (see [`crate::numbers`]).
//!
//! Both directions keep to the script's deadline and cancellation. A few lines
//! of Lua can stand for any amount of JSON, because one table may be used in
//! many places, so writing it out also keeps to the memory a query may use.

use mlua::prelude::*;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::LuaExecutionControl;
use crate::failure::ValueRefused;
use crate::numbers::{self, WholeFloats};
use crate::place::{Fault, describe, type_name};
use crate::reader::Reader;

/// Registry name of the weak-keyed table of tables that are objects: `false`
/// for one read from JSON, `true` for one `graph.object` marked.
const OBJECTS: &str = "cognigraph.objects";

/// How many values are made for a script between two looks at its limits.
const VALUES_PER_CHECK: u64 = 1_000;

fn objects(lua: &Lua) -> LuaResult<LuaTable> {
    numbers::weak_keyed(lua, OBJECTS)
}

/// What a store returned, as JSON.
pub(crate) fn json<T: Serialize>(value: &T) -> LuaResult<Value> {
    serde_json::to_value(value).map_err(LuaError::external)
}

/// A value for Lua. The engine's own memory ceiling holds its size.
pub(crate) fn to_lua(
    lua: &Lua,
    control: &LuaExecutionControl,
    json: &Value,
) -> LuaResult<LuaValue> {
    Writer {
        lua,
        control,
        objects: objects(lua)?,
        floats: WholeFloats::of(lua)?,
        made: 0,
    }
    .value(json)
}

struct Writer<'a> {
    lua: &'a Lua,
    control: &'a LuaExecutionControl,
    objects: LuaTable,
    floats: WholeFloats,
    made: u64,
}

impl Writer<'_> {
    fn value(&mut self, json: &Value) -> LuaResult<LuaValue> {
        self.made += 1;
        if self.made.is_multiple_of(VALUES_PER_CHECK) {
            self.control.check()?;
        }
        Ok(match json {
            Value::Null => LuaValue::NULL,
            Value::Bool(value) => LuaValue::Boolean(*value),
            Value::Number(number) => numbers::to_lua(self.lua, number)?,
            Value::String(text) => LuaValue::String(self.lua.create_string(text)?),
            Value::Array(items) => {
                let table = self.lua.create_table_with_capacity(items.len(), 0)?;
                let mut floats = None;
                for (position, item) in (1..).zip(items) {
                    table.raw_seti(position, self.value(item)?)?;
                    self.floats.record(&table, &mut floats, item, position)?;
                }
                LuaValue::Table(table)
            }
            Value::Object(fields) => {
                let table = self.lua.create_table_with_capacity(0, fields.len())?;
                let mut floats = None;
                for (key, item) in fields {
                    let key = self.lua.create_string(key)?;
                    table.raw_set(&key, self.value(item)?)?;
                    self.floats.record(&table, &mut floats, item, &key)?;
                }
                self.objects.raw_set(&table, false)?;
                LuaValue::Table(table)
            }
        })
    }
}

/// `graph.object(table?)`: the table, from now on an object also when empty.
pub(crate) fn mark_object(lua: &Lua, value: LuaValue) -> LuaResult<LuaTable> {
    let table = match value {
        LuaValue::Nil => lua.create_table()?,
        LuaValue::Table(table) => table,
        other => {
            return Err(not_a_table("graph.object: the argument", &other));
        }
    };
    objects(lua)?.raw_set(&table, true)?;
    Ok(table)
}

/// The refusal of an argument that may only be a table or left out.
pub(crate) fn not_a_table(argument: &str, value: &LuaValue) -> LuaError {
    LuaError::external(ValueRefused(format!(
        "{argument} must be a table or nil, not a {}",
        type_name(value)
    )))
}

/// What a script returned, as JSON.
pub(crate) fn result(
    lua: &Lua,
    control: &LuaExecutionControl,
    values: LuaMultiValue,
) -> LuaResult<Value> {
    // `return x, nil` gives as much as `return x`.
    let given = values.iter().rposition(|value| !value.is_nil());
    if let Some(last @ 1..) = given {
        return Err(LuaError::external(ValueRefused(format!(
            "the script returned {} values, but a script gives one value: return a table that \
             holds them all, or put the call in parentheses to keep its first value",
            last + 1
        ))));
    }
    let value = values.into_iter().next().unwrap_or(LuaValue::Nil);
    read(lua, control, "", "result", &value)
}

/// The argument `name` of the binding `operation`, a list of one type.
pub(crate) fn list_argument<T: DeserializeOwned>(
    lua: &Lua,
    control: &LuaExecutionControl,
    operation: &str,
    name: &str,
    value: &LuaValue,
) -> LuaResult<Vec<T>> {
    let json = read(lua, control, operation, name, value)?;
    typed_list(operation, name, json)
}

/// An argument that can only be an object, so an empty table is one: a
/// document, a merge, the data of an edge, the bind variables.
pub(crate) fn object_argument<T: DeserializeOwned>(
    lua: &Lua,
    control: &LuaExecutionControl,
    operation: &str,
    name: &str,
    value: &LuaValue,
) -> LuaResult<T> {
    let mut json = read(lua, control, operation, name, value)?;
    object_if_empty(&mut json);
    typed(operation, name, json)
}

/// The operations of `graph.batch`. Their `doc` and `merge` are documents.
pub(crate) fn batch_argument<T: DeserializeOwned>(
    lua: &Lua,
    control: &LuaExecutionControl,
    value: &LuaValue,
) -> LuaResult<Vec<T>> {
    let mut json = read(lua, control, "graph.batch", "ops", value)?;
    for operation in json.as_array_mut().into_iter().flatten() {
        for field in ["doc", "merge"] {
            if let Some(document) = operation.get_mut(field) {
                object_if_empty(document);
            }
        }
    }
    typed_list("graph.batch", "ops", json)
}

fn object_if_empty(json: &mut Value) {
    if json.as_array().is_some_and(Vec::is_empty) {
        *json = Value::Object(Map::new());
    }
}

fn typed<T: DeserializeOwned>(operation: &str, name: &str, json: Value) -> LuaResult<T> {
    serde_json::from_value(json).map_err(|error| {
        LuaError::external(ValueRefused(format!(
            "{operation}: `{name}` does not fit: {error}"
        )))
    })
}

/// Each item on its own, so that the message can say which one is wrong.
fn typed_list<T: DeserializeOwned>(operation: &str, name: &str, json: Value) -> LuaResult<Vec<T>> {
    let Value::Array(items) = json else {
        return Err(LuaError::external(ValueRefused(format!(
            "{operation}: `{name}` must be a list"
        ))));
    };
    (1..)
        .zip(items)
        .map(|(at, item): (usize, _)| {
            serde_json::from_value(item).map_err(|error| {
                LuaError::external(ValueRefused(format!(
                    "{operation}: `{name}[{at}]` does not fit: {error}"
                )))
            })
        })
        .collect()
}

fn read(
    lua: &Lua,
    control: &LuaExecutionControl,
    operation: &str,
    name: &str,
    value: &LuaValue,
) -> LuaResult<Value> {
    let outcome = Reader::new(control, objects(lua)?, WholeFloats::of(lua)?).read(value);
    outcome.map_err(|fault| match *fault {
        Fault::Stopped(error) => error,
        Fault::Refused { steps, reason } => {
            let place = describe(name, &steps, &reason);
            LuaError::external(ValueRefused(if operation.is_empty() {
                place
            } else {
                format!("{operation}: {place}")
            }))
        }
    })
}

#[cfg(test)]
#[path = "values_tests.rs"]
mod tests;
