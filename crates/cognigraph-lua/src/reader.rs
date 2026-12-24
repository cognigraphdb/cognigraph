//! A Lua value read as JSON: what a table is, and the limits while it is read.
//!
//! The rules are in [`crate::values`]. A refusal carries the steps to the value
//! at fault, see [`crate::place`].

use mlua::prelude::*;
use serde_json::{Map, Number, Value};

use crate::numbers::{self, ExactInteger, WholeFloats};
use crate::place::{Fault, index, name, refused, type_name, within};
use crate::{LuaExecutionControl, ScriptStop};

/// Tables inside tables a value may have.
const MAX_DEPTH: usize = 128;
/// How much JSON is built between two looks at the deadline, by weight: about
/// 2,000 numbers or 90 small objects.
const CHECK_EVERY: u64 = 64 * 1024;

pub(crate) struct Reader<'a> {
    control: &'a LuaExecutionControl,
    objects: LuaTable,
    floats: WholeFloats,
    /// The tables that hold the value being read, to see a cycle.
    open: Vec<*const std::ffi::c_void>,
    /// The weight of the JSON built so far, as a query counts it.
    built: u64,
}

type Read<T> = Result<T, Box<Fault>>;

impl<'a> Reader<'a> {
    /// `objects` and `floats` are the records kept beside the tables.
    pub(crate) fn new(
        control: &'a LuaExecutionControl,
        objects: LuaTable,
        floats: WholeFloats,
    ) -> Self {
        Self {
            control,
            objects,
            floats,
            open: Vec::new(),
            built: 0,
        }
    }

    pub(crate) fn read(mut self, value: &LuaValue) -> Read<Value> {
        let json = self.value(value, |number| number)?;
        self.control.check()?;
        Ok(json)
    }

    /// One value. `whole` says what a whole number is where the value stands:
    /// itself, or a float.
    fn value(&mut self, value: &LuaValue, whole: impl FnOnce(Number) -> Number) -> Read<Value> {
        let json = match value {
            LuaValue::Nil | LuaValue::LightUserData(_) => Value::Null,
            LuaValue::Boolean(value) => Value::Bool(*value),
            LuaValue::Integer(number) => Value::Number(whole(Number::from(*number))),
            LuaValue::Number(number) => Value::Number(finite(*number)?),
            LuaValue::String(text) => Value::String(utf8(text)?),
            LuaValue::Table(table) => self.table(table)?,
            LuaValue::UserData(data) if data.is::<ExactInteger>() => {
                Value::Number(data.borrow::<ExactInteger>()?.number())
            }
            LuaValue::Error(_) => {
                return Err(refused(
                    "is a caught error, which JSON cannot hold: use tostring() for its text",
                ));
            }
            other => {
                return Err(refused(format!(
                    "is a {}, which JSON cannot hold",
                    type_name(other)
                )));
            }
        };
        self.count(&json)?;
        Ok(json)
    }

    /// Keeps to the script's limits. What a value holds was counted when it
    /// was read, so each value counts only what it adds.
    fn count(&mut self, json: &Value) -> Read<()> {
        let before = self.built;
        self.built = before.saturating_add(cognigraph_query::own_weight(json));
        let limit = self.control.memory_limit();
        if limit.is_some_and(|limit| self.built > limit) {
            return Err(LuaError::external(ScriptStop::MemoryLimit).into());
        }
        if before / CHECK_EVERY != self.built / CHECK_EVERY {
            self.control.check()?;
        }
        Ok(())
    }

    fn table(&mut self, table: &LuaTable) -> Read<Value> {
        let pointer = table.to_pointer();
        if self.open.contains(&pointer) {
            return Err(refused("is a table that contains itself"));
        }
        if self.open.len() == MAX_DEPTH {
            return Err(refused(format!("is nested deeper than {MAX_DEPTH} levels")));
        }
        self.open.push(pointer);
        let members = self.members(table);
        self.open.pop();
        self.shape(table, members?)
    }

    fn members(&mut self, table: &LuaTable) -> Read<Members> {
        let mut members = Members::default();
        let mut floats = Floats::Unread;
        let mut fault = None;
        let walked = table.for_each(|key: LuaValue, value: LuaValue| {
            match self.member(table, &mut floats, &mut members, &key, &value) {
                Ok(()) => Ok(()),
                Err(error) => {
                    // Ends the walk; the fault itself is kept beside it.
                    fault = Some(error);
                    Err(LuaError::RuntimeError(String::new()))
                }
            }
        });
        match fault {
            Some(fault) => Err(fault),
            None => {
                walked?;
                Ok(members)
            }
        }
    }

    fn member(
        &mut self,
        table: &LuaTable,
        floats: &mut Floats,
        members: &mut Members,
        key: &LuaValue,
        value: &LuaValue,
    ) -> Read<()> {
        let was_float = match value {
            LuaValue::Integer(_) => {
                if let Floats::Unread = floats {
                    *floats = Floats::Read(self.floats.keys(table)?);
                }
                match floats {
                    Floats::Read(Some(keys)) => keys.raw_get(key)?,
                    _ => false,
                }
            }
            _ => false,
        };
        let whole = |number| numbers::whole(number, was_float);
        match key {
            LuaValue::String(text) => {
                let key = text.to_str().map_err(|_| {
                    let shown = name(&text.to_string_lossy());
                    refused(format!("has a name that is not valid UTF-8 text: {shown}"))
                })?;
                let json = self
                    .value(value, whole)
                    .map_err(|fault| within(fault, || name(&key)))?;
                members.fields.insert(key.to_string(), json);
            }
            LuaValue::Integer(position) => {
                let json = self
                    .value(value, whole)
                    .map_err(|fault| within(fault, || index(position)))?;
                members.insert(*position, json);
            }
            LuaValue::Number(position) => {
                return Err(within(refused(NUMBER_AS_NAME), || index(position)));
            }
            LuaValue::UserData(data) if data.is::<ExactInteger>() => {
                let position = data.borrow::<ExactInteger>()?;
                return Err(within(refused(NUMBER_AS_NAME), || index(*position)));
            }
            other => {
                let shown = match other {
                    LuaValue::Boolean(value) => index(value),
                    other => index(type_name(other)),
                };
                return Err(within(
                    refused(format!(
                        "has a {} as its name; JSON has only text",
                        type_name(other)
                    )),
                    || shown,
                ));
            }
        }
        Ok(())
    }

    /// Whether the members are those of a list or of an object.
    fn shape(&self, table: &LuaTable, members: Members) -> Read<Value> {
        let Members {
            mut items,
            mut others,
            fields,
        } = members;
        if items.is_empty() && others.is_empty() {
            let object = !fields.is_empty() || self.object(table)?.is_some();
            return Ok(if object {
                Value::Object(fields)
            } else {
                Value::Array(items)
            });
        }
        // What a table walk meets out of order: a list filled from its end.
        others.sort_unstable_by_key(|(position, _)| *position);
        let mut left = others.into_iter().peekable();
        while let Some((_, item)) = left.next_if(|(at, _)| *at == items.len() as i64 + 1) {
            items.push(item);
        }
        let unplaced = left.next().map(|(position, _)| position);
        let first = if items.is_empty() { unplaced } else { Some(1) };
        let object = self.object(table)?;
        if let Some(first) = first
            && (object == Some(true)
                || !fields.is_empty() && (object.is_some() || items.is_empty()))
        {
            return Err(within(refused(NUMBER_AS_NAME), || index(first)));
        }
        if let Some(field) = fields.keys().next() {
            return Err(within(
                refused("is a name in a list; a table is a list or has names, not both"),
                || name(field),
            ));
        }
        match unplaced {
            None => Ok(Value::Array(items)),
            Some(position) if position < 1 => {
                Err(within(refused(NUMBER_AS_NAME), || index(position)))
            }
            Some(position) => {
                let gap = items.len() + 1;
                Err(within(
                    refused(format!(
                        "is missing, but the list goes on at [{position}]: use graph.null for an \
                         empty place, or tostring() to make the numbers names"
                    )),
                    || index(gap),
                ))
            }
        }
    }

    /// `None` for a table that is not known to be an object, and whether it
    /// was marked as one by the script.
    fn object(&self, table: &LuaTable) -> LuaResult<Option<bool>> {
        self.objects.raw_get(table)
    }
}

const NUMBER_AS_NAME: &str =
    "has a number as its name; JSON has only text, so use tostring() to make it one";

/// The record of a table's whole-valued floats, read when its first whole
/// number is met.
enum Floats {
    Unread,
    Read(Option<LuaTable>),
}

/// The members of one table, by the kind of key.
#[derive(Default)]
struct Members {
    /// Those at 1, 2, 3 … as far as they were met in order.
    items: Vec<Value>,
    /// Those at any other whole number.
    others: Vec<(i64, Value)>,
    fields: Map<String, Value>,
}

impl Members {
    fn insert(&mut self, position: i64, item: Value) {
        if position == self.items.len() as i64 + 1 {
            self.items.push(item);
        } else {
            self.others.push((position, item));
        }
    }
}

fn finite(number: f64) -> Read<Number> {
    Number::from_f64(number).ok_or_else(|| {
        refused(if number.is_nan() {
            "is NaN (not a number), which JSON cannot hold"
        } else {
            "is an infinite number, which JSON cannot hold"
        })
    })
}

fn utf8(text: &LuaString) -> Read<String> {
    match text.to_str() {
        Ok(text) => Ok(text.to_string()),
        Err(_) => Err(refused(
            "is text that is not valid UTF-8; string.sub can cut a character in two",
        )),
    }
}

#[cfg(test)]
#[path = "reader_tests.rs"]
mod tests;
