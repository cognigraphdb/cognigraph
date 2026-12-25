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
use crate::failure::{Failed, innermost};
use crate::numbers::{self, WholeFloats};
use crate::place::{Fault, a_type, describe};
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
pub(crate) fn json<T: Serialize>(value: &T) -> Result<Value, Failed> {
    serde_json::to_value(value).map_err(|error| Failed::Host(LuaError::external(error)))
}

/// A value for Lua. The engine's own memory ceiling holds its size.
pub(crate) fn to_lua(
    lua: &Lua,
    control: &LuaExecutionControl,
    json: &Value,
) -> Result<LuaValue, Failed> {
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
    fn value(&mut self, json: &Value) -> Result<LuaValue, Failed> {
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
pub(crate) fn mark_object(lua: &Lua, value: LuaValue) -> Result<LuaTable, Failed> {
    let table = match value {
        LuaValue::Nil => lua.create_table()?,
        LuaValue::Table(table) => table,
        other => {
            return Err(Failed::misuse(format!(
                "graph.object: the argument must be a table or nil, not {}",
                a_type(&other)
            )));
        }
    };
    objects(lua)?.raw_set(&table, true)?;
    Ok(table)
}

/// What a script returned, as JSON.
pub(crate) fn result(
    lua: &Lua,
    control: &LuaExecutionControl,
    values: LuaMultiValue,
) -> Result<Value, Failed> {
    // `return x, nil` gives as much as `return x`.
    let given = values.iter().rposition(|value| !value.is_nil());
    if let Some(last @ 1..) = given {
        return Err(several_values(last + 1));
    }
    let value = values.into_iter().next().unwrap_or(LuaValue::Nil);
    read(lua, control, "", "result", &value)
}

/// Why the values of a script could not even be taken from the Lua stack.
pub(crate) fn unread_result(error: LuaError) -> Failed {
    match innermost(&error) {
        LuaError::StackError => several_values("thousands of"),
        _ => Failed::from(error),
    }
}

fn several_values(count: impl std::fmt::Display) -> Failed {
    Failed::misuse(format!(
        "the script returned {count} values, but a script gives one value: return a table that \
         holds them all, or put the call in parentheses to keep its first value"
    ))
}

/// The argument `name` of the binding `operation`, a list of one type.
pub(crate) fn list<T: DeserializeOwned>(
    lua: &Lua,
    control: &LuaExecutionControl,
    operation: &'static str,
    name: &str,
    value: &LuaValue,
) -> Result<Vec<T>, Failed> {
    let json = read(lua, control, operation, name, value)?;
    typed_list(name, json).map_err(|text| Failed::misuse(format!("{operation}: {text}")))
}

/// An argument that can only be an object, so an empty table is one: a
/// document, a merge, the data of an edge, the bind variables.
pub(crate) fn object(
    lua: &Lua,
    control: &LuaExecutionControl,
    operation: &'static str,
    name: &str,
    value: &LuaValue,
) -> Result<Map<String, Value>, Failed> {
    match read(lua, control, operation, name, value)? {
        Value::Object(fields) => Ok(fields),
        Value::Array(items) if items.is_empty() => Ok(Map::new()),
        _ => Err(Failed::misuse(format!(
            "{operation}: `{name}` must be an object, not a list"
        ))),
    }
}

/// The operations of `graph.batch`. Their `doc` and `merge` are documents.
pub(crate) fn batch<T: DeserializeOwned>(
    lua: &Lua,
    control: &LuaExecutionControl,
    operation: &'static str,
    value: &LuaValue,
) -> Result<Vec<T>, Failed> {
    let mut json = read(lua, control, operation, "ops", value)?;
    for op in json.as_array_mut().into_iter().flatten() {
        for field in ["doc", "merge"] {
            if let Some(document) = op.get_mut(field)
                && document.as_array().is_some_and(Vec::is_empty)
            {
                *document = Value::Object(Map::new());
            }
        }
    }
    typed_list("ops", json).map_err(|text| Failed::misuse(format!("{operation}: {text}")))
}

/// Each item on its own, so that the message can say which one is wrong.
pub(crate) fn typed_list<T: DeserializeOwned>(name: &str, json: Value) -> Result<Vec<T>, String> {
    let Value::Array(items) = json else {
        return Err(format!("`{name}` must be a list"));
    };
    (1..)
        .zip(items)
        .map(|(at, item): (usize, _)| {
            serde_json::from_value(item)
                .map_err(|error| format!("`{name}[{at}]` does not fit: {error}"))
        })
        .collect()
}

/// A value as JSON. `operation` is empty for what no binding was given.
pub(crate) fn read(
    lua: &Lua,
    control: &LuaExecutionControl,
    operation: &str,
    name: &str,
    value: &LuaValue,
) -> Result<Value, Failed> {
    let outcome = Reader::new(control, objects(lua)?, WholeFloats::of(lua)?).read(value);
    outcome.map_err(|fault| match *fault {
        Fault::Ended(failed) => failed,
        Fault::Refused { steps, reason } => {
            let place = describe(name, &steps, &reason);
            Failed::misuse(if operation.is_empty() {
                place
            } else {
                format!("{operation}: {place}")
            })
        }
    })
}

#[cfg(test)]
#[path = "values_tests.rs"]
mod tests;
