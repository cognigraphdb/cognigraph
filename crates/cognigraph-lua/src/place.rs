//! Where in a Lua value something JSON cannot hold was found.
//!
//! The place is built while the refusal travels up through the tables that
//! hold the value, so a value that converts pays nothing for it.

use std::fmt::Write;

use mlua::prelude::*;

use crate::failure::Failed;
use crate::numbers::ExactInteger;

/// Steps of a place that are written out; a deeper one ends in `…`.
const SHOWN_STEPS: usize = 12;
/// Characters of a name that are written out.
const SHOWN_NAME: usize = 40;

/// Why a conversion ended before it was done.
#[derive(Debug)]
pub(crate) enum Fault {
    /// A value JSON cannot hold, with the steps that lead to it, innermost
    /// first.
    Refused { steps: Vec<String>, reason: String },
    /// A limit of the script, or a failure of the Lua state.
    Ended(Failed),
}

impl<T: Into<Failed>> From<T> for Box<Fault> {
    fn from(failed: T) -> Self {
        Box::new(Fault::Ended(failed.into()))
    }
}

pub(crate) fn refused(reason: impl Into<String>) -> Box<Fault> {
    Box::new(Fault::Refused {
        steps: Vec::new(),
        reason: reason.into(),
    })
}

/// The fault as seen from the table that holds the value under `step`.
pub(crate) fn within(mut fault: Box<Fault>, step: impl FnOnce() -> String) -> Box<Fault> {
    if let Fault::Refused { steps, .. } = fault.as_mut() {
        steps.push(step());
    }
    fault
}

/// The text of a refusal: `` `doc.list[2]` is missing … ``.
pub(crate) fn describe(name: &str, steps: &[String], reason: &str) -> String {
    let mut text = format!("`{name}");
    for step in steps.iter().rev().take(SHOWN_STEPS) {
        text.push_str(step);
    }
    if steps.len() > SHOWN_STEPS {
        text.push('…');
    }
    let _ = write!(text, "` {reason}");
    text
}

/// A name as Lua writes it after a table: `.color` or `["first name"]`.
pub(crate) fn name(key: &str) -> String {
    let mut shown: String = key.chars().take(SHOWN_NAME).collect();
    let cut = shown.len() < key.len();
    let plain = key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if cut {
        shown.push('…');
    }
    if plain {
        format!(".{shown}")
    } else {
        format!("[{shown:?}]")
    }
}

pub(crate) fn index(position: impl std::fmt::Display) -> String {
    format!("[{position}]")
}

/// The type of a value in a script's terms: a stored null is `null`, not the
/// userdata that stands for it.
pub(crate) fn type_name(value: &LuaValue) -> &'static str {
    match value {
        LuaValue::LightUserData(_) => "null",
        LuaValue::Integer(_) => "number",
        LuaValue::UserData(data) if data.is::<ExactInteger>() => "number",
        other => other.type_name(),
    }
}

/// The type as a sentence names it: `a table`, `nil`.
pub(crate) fn a_type(value: &LuaValue) -> &'static str {
    match type_name(value) {
        "boolean" => "a boolean",
        "number" => "a number",
        "string" => "text",
        "table" => "a table",
        "function" => "a function",
        "thread" => "a coroutine",
        other => other,
    }
}

#[cfg(test)]
#[path = "place_tests.rs"]
mod tests;
