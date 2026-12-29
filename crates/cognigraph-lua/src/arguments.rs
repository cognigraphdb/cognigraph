//! What a script passes to a binding.
//!
//! What a call works on comes by position, how it works in one last table of
//! options. Nothing is guessed: an argument of another type, an option that
//! does not exist or has a value it cannot have, and an argument too many are
//! refused with their name. Options are read as they are in the table, without
//! its metatable.

use std::ops::RangeInclusive;

use cognigraph_core::Direction;
use mlua::prelude::*;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::binding_limits as limits;
use crate::failure::{Cause, Failed};
use crate::place::a_type;
use crate::{LuaExecutionControl, values};

/// The arguments of one call, taken in order.
pub(crate) struct Arguments<'a> {
    pub(crate) lua: &'a Lua,
    pub(crate) control: &'a LuaExecutionControl,
    /// The binding's name, such as `graph.query`.
    pub(crate) operation: &'static str,
    given: LuaMultiValue,
    taken: usize,
}

impl<'a> Arguments<'a> {
    pub(crate) fn new(
        lua: &'a Lua,
        control: &'a LuaExecutionControl,
        operation: &'static str,
        given: LuaMultiValue,
    ) -> Self {
        Self {
            lua,
            control,
            operation,
            given,
            taken: 0,
        }
    }

    fn next(&mut self) -> LuaValue {
        self.taken += 1;
        self.given.pop_front().unwrap_or(LuaValue::Nil)
    }

    fn wrong(&self, text: impl std::fmt::Display) -> Failed {
        Failed::misuse(format!("{}: {text}", self.operation))
    }

    /// Text. A number is refused, although Lua would write it as text: a key
    /// such as 1e15 would become another one.
    pub(crate) fn text(&mut self, name: &str) -> Result<String, Failed> {
        match self.next() {
            LuaValue::String(text) => match text.to_str() {
                Ok(text) => Ok(text.to_string()),
                Err(_) => Err(self.wrong(format!("`{name}` is not valid UTF-8 text"))),
            },
            LuaValue::Nil => Err(self.wrong(format!("`{name}` is missing"))),
            value => {
                let hint = match value {
                    LuaValue::Integer(_) | LuaValue::Number(_) => ": use tostring()",
                    _ => "",
                };
                let given = a_type(&value);
                Err(self.wrong(format!("`{name}` must be text, not {given}{hint}")))
            }
        }
    }

    /// A document, or another value that can only be an object.
    pub(crate) fn object(&mut self, name: &str) -> Result<Map<String, Value>, Failed> {
        match self.optional_object(name)? {
            Some(object) => Ok(object),
            None => Err(self.wrong(format!("`{name}` is missing"))),
        }
    }

    pub(crate) fn optional_object(
        &mut self,
        name: &str,
    ) -> Result<Option<Map<String, Value>>, Failed> {
        match self.next() {
            LuaValue::Nil => Ok(None),
            table @ LuaValue::Table(_) => {
                values::object(self.lua, self.control, self.operation, name, &table).map(Some)
            }
            other => Err(self.wrong(format!("`{name}` must be a table, not {}", a_type(&other)))),
        }
    }

    pub(crate) fn list<T: DeserializeOwned>(&mut self, name: &str) -> Result<Vec<T>, Failed> {
        let table = self.list_table(name)?;
        values::list(self.lua, self.control, self.operation, name, &table)
    }

    /// A table that has to be a list, which the binding reads by itself.
    pub(crate) fn list_table(&mut self, name: &str) -> Result<LuaValue, Failed> {
        match self.next() {
            table @ LuaValue::Table(_) => Ok(table),
            LuaValue::Nil => Err(self.wrong(format!("`{name}` is missing"))),
            other => Err(self.wrong(format!("`{name}` must be a list, not {}", a_type(&other)))),
        }
    }

    /// Whether nothing is left.
    pub(crate) fn is_empty(&self) -> bool {
        self.given.iter().all(LuaValue::is_nil)
    }

    pub(crate) fn function(&mut self, name: &str) -> Result<LuaFunction, Failed> {
        match self.next() {
            LuaValue::Function(function) => Ok(function),
            LuaValue::Nil => Err(self.wrong(format!("`{name}` is missing"))),
            other => {
                let given = a_type(&other);
                Err(self.wrong(format!("`{name}` must be a function, not {given}")))
            }
        }
    }

    /// Nothing more may follow. A `nil` is nothing.
    pub(crate) fn end(&mut self) -> Result<(), Failed> {
        let taken = self.taken;
        while !self.given.is_empty() {
            if !self.next().is_nil() {
                return Err(self.wrong(match taken {
                    0 => "takes no argument".to_string(),
                    1 => "takes 1 argument, and more were given".to_string(),
                    count => format!("takes {count} arguments, and more were given"),
                }));
            }
        }
        Ok(())
    }

    /// The table of options, the last argument of a binding that has `known`
    /// ones.
    pub(crate) fn options(
        &mut self,
        known: &'static [&'static str],
    ) -> Result<Options<'a>, Failed> {
        let given = self.next();
        self.end()?;
        let mut options = Options {
            lua: self.lua,
            control: self.control,
            operation: self.operation,
            given: Vec::new(),
        };
        let table = match given {
            LuaValue::Nil => return Ok(options),
            LuaValue::Table(table) => table,
            other => {
                return Err(options.wrong(format!(
                    "the options must be a table with {}, not {}",
                    all_of(known),
                    a_type(&other)
                )));
            }
        };
        let mut unknown = None;
        table.for_each(|name: LuaValue, value: LuaValue| {
            let found = match &name {
                LuaValue::String(text) => known.iter().find(|known| *text == **known),
                _ => None,
            };
            match found {
                Some(name) => options.given.push((name, value)),
                None => unknown = Some(name),
            }
            Ok(())
        })?;
        match unknown {
            None => Ok(options),
            Some(name) => {
                let name = match &name {
                    LuaValue::String(text) => crate::place::name(&text.to_string_lossy()),
                    LuaValue::Integer(position) => crate::place::index(position),
                    other => crate::place::index(other.type_name()),
                };
                let shown = name.strip_prefix('.').unwrap_or(&name);
                Err(options.wrong(format!(
                    "there is no option `{shown}`; there is {}",
                    all_of(known)
                )))
            }
        }
    }
}

/// `` `a`, `b` and `c` ``
fn all_of(names: &[&str]) -> String {
    let quoted: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
    match quoted.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => quoted.concat(),
    }
}

/// The options of one call. All of them are known ones.
pub(crate) struct Options<'a> {
    lua: &'a Lua,
    control: &'a LuaExecutionControl,
    operation: &'static str,
    given: Vec<(&'static str, LuaValue)>,
}

impl Options<'_> {
    pub(crate) fn wrong(&self, text: impl Into<String>) -> Failed {
        Failed::option(self.operation, text)
    }

    fn must_be(&self, name: &str, what: &str, value: &LuaValue) -> Failed {
        self.wrong(format!("`{name}` must be {what}, not {}", a_type(value)))
    }

    /// The value of an option, or `nil`.
    pub(crate) fn take(&mut self, name: &str) -> LuaValue {
        match self.given.iter().position(|(given, _)| *given == name) {
            Some(at) => self.given.swap_remove(at).1,
            None => LuaValue::Nil,
        }
    }

    pub(crate) fn text(&mut self, name: &str) -> Result<Option<String>, Failed> {
        match self.take(name) {
            LuaValue::Nil => Ok(None),
            LuaValue::String(text) => match text.to_str() {
                Ok(text) => Ok(Some(text.to_string())),
                Err(_) => Err(self.wrong(format!("`{name}` is not valid UTF-8 text"))),
            },
            other => Err(self.must_be(name, "text", &other)),
        }
    }

    pub(crate) fn number(&mut self, name: &str) -> Result<Option<f64>, Failed> {
        let number = match self.take(name) {
            LuaValue::Nil => return Ok(None),
            LuaValue::Integer(number) => number as f64,
            LuaValue::Number(number) if number.is_finite() => number,
            LuaValue::Number(number) => {
                return Err(self.wrong(format!("`{name}` must be a finite number, not {number}")));
            }
            other => return Err(self.must_be(name, "a number", &other)),
        };
        Ok(Some(number))
    }

    pub(crate) fn number_within(
        &mut self,
        name: &str,
        range: RangeInclusive<f64>,
    ) -> Result<Option<f64>, Failed> {
        match self.number(name)? {
            Some(number) if !range.contains(&number) => Err(self.wrong(format!(
                "`{name}` is {number}; it must be between {} and {}",
                range.start(),
                range.end()
            ))),
            number => Ok(number),
        }
    }

    /// A whole number from 0 to `most`.
    pub(crate) fn whole(&mut self, name: &str, most: u32) -> Result<Option<u32>, Failed> {
        let number = self.take(name);
        let count = limits::whole_number(name, number).map_err(|error| self.refused(error))?;
        match count {
            None => Ok(None),
            Some(count) if count < 0.0 => {
                Err(self.wrong(format!("`{name}` must be at least 0, not {count}")))
            }
            Some(count) if count > f64::from(most) => {
                Err(self.wrong(format!("`{name}` is {count}; the maximum is {most}")))
            }
            Some(count) => Ok(Some(count as u32)),
        }
    }

    pub(crate) fn whole_within(
        &mut self,
        name: &str,
        range: RangeInclusive<usize>,
    ) -> Result<Option<usize>, Failed> {
        let number = self.take(name);
        let count = limits::whole_number(name, number).map_err(|error| self.refused(error))?;
        let (least, most) = (*range.start() as f64, *range.end() as f64);
        match count {
            Some(count) if !(least..=most).contains(&count) => Err(self.wrong(format!(
                "`{name}` is {count}; it must be between {least} and {most}"
            ))),
            count => Ok(count.map(|count| count as usize)),
        }
    }

    pub(crate) fn direction(&mut self, name: &str) -> Result<Option<Direction>, Failed> {
        self.one_of(
            name,
            &[
                ("outbound", Direction::Outbound),
                ("inbound", Direction::Inbound),
                ("any", Direction::Any),
            ],
        )
    }

    /// One of several words.
    pub(crate) fn one_of<T: Copy>(
        &mut self,
        name: &str,
        words: &[(&str, T)],
    ) -> Result<Option<T>, Failed> {
        let value = self.take(name);
        let given = match &value {
            LuaValue::Nil => return Ok(None),
            LuaValue::String(text) => {
                if let Some((_, meant)) = words.iter().find(|(word, _)| *text == **word) {
                    return Ok(Some(*meant));
                }
                format!("{:?}", text.to_string_lossy())
            }
            other => a_type(other).to_string(),
        };
        let words: Vec<String> = words.iter().map(|(word, _)| format!("{word:?}")).collect();
        let words = words.join(" or ");
        Err(self.wrong(format!("`{name}` must be {words}, not {given}")))
    }

    /// A list, each item of it read as `T`.
    pub(crate) fn list<T: DeserializeOwned>(
        &mut self,
        name: &str,
    ) -> Result<Option<Vec<T>>, Failed> {
        match self.take(name) {
            LuaValue::Nil => Ok(None),
            table @ LuaValue::Table(_) => {
                let json = values::read(self.lua, self.control, "", name, &table);
                let json = json.map_err(|failed| match failed {
                    Failed::Raised(Cause::Misuse(text)) => self.wrong(text),
                    other => other,
                })?;
                let items = values::typed_list(name, json).map_err(|text| self.wrong(text))?;
                Ok(Some(items))
            }
            other => Err(self.must_be(name, "a list", &other)),
        }
    }

    /// The `limit` of a binding that lists rows.
    pub(crate) fn limit(&mut self) -> Result<Option<usize>, Failed> {
        let given = self.take("limit");
        limits::requested(given).map_err(|error| self.refused(error))
    }

    pub(crate) fn offset(&mut self) -> Result<Option<usize>, Failed> {
        let given = self.take("offset");
        limits::offset(given).map_err(|error| self.refused(error))
    }

    /// The rows to ask for: the `limit` given, or `default`, within the
    /// script's row budget.
    pub(crate) fn rows(&mut self, offset: usize, default: usize) -> Result<usize, Failed> {
        let requested = self.limit()?;
        limits::rows(self.control, requested, offset, default).map_err(|error| self.refused(error))
    }

    pub(crate) fn refused(&self, error: cognigraph_core::CogniGraphError) -> Failed {
        Failed::binding(self.operation, error)
    }
}
