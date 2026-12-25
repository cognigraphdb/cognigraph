//! Errors the host raises in a script.
//!
//! A script that catches one holds a table with `code`, `message` and, where
//! it is known, `line`. It reads as its message wherever text is wanted: with
//! `tostring`, with `..` and through the string methods. The typed cause is
//! kept beside it, in a weak-keyed table in the Lua registry that scripts
//! cannot reach, so an error that is caught and raised again still says whose
//! fault it was, whatever the script did to the table.
//!
//! A host function returns its error and a small Lua function raises it: an
//! error that mlua raises for a Rust function is an opaque value with a
//! traceback in its text.
//!
//! A host function that calls a function of the script ([`Protected`]) hands
//! its error on as it is, and it keeps the place where it was raised.

use std::cell::RefCell;
use std::rc::Rc;

use mlua::prelude::*;

use crate::LuaExecutionControl;
use crate::failure::{Cause, EngineFault, Failed};
use crate::runtime::stop_script;

/// Registry name of the weak-keyed table: caught error -> [`Raised`].
const CAUSES: &str = "cognigraph.causes";

/// Stack levels searched for the script's own function. Between it and the
/// host there are only the library functions it called, and their callbacks.
const LEVELS: usize = 32;

/// The chunk name scripts are loaded under, as Lua writes it.
const SCRIPT: &str = "=script";

/// The functions that make an error table behave as text and raise it.
/// They keep the library functions they use, which a script can replace.
const SUPPORT: &str = "\
local raise, tostring, type, rawget, getmetatable = error, tostring, type, rawget, getmetatable
local function text(caught) return tostring(rawget(caught, 'message')) end
local methods = {}
for name, method in pairs(string) do
    methods[name] = function(caught, ...) return method(text(caught), ...) end
end
local function operand(value)
    if type(value) == 'table' and getmetatable(value) == false then return tostring(value) end
    return value
end
local metatable = {
    __metatable = false,
    __index = methods,
    __tostring = text,
    __concat = function(left, right) return operand(left) .. operand(right) end,
}
local function raising(host)
    return function(...)
        local failed, value = host(...)
        if failed then raise(value, 0) end
        return value
    end
end
return metatable, raising";

/// The cause of an error and the script's line, kept beside its table.
#[derive(Clone)]
pub(crate) struct Raised {
    pub(crate) cause: Cause,
    pub(crate) line: Option<u32>,
}

impl Raised {
    /// What the host raised as `error`, if it is one of its errors.
    pub(crate) fn of(lua: &Lua, error: &LuaTable) -> LuaResult<Option<Self>> {
        let kept: Option<LuaAnyUserData> =
            crate::numbers::weak_keyed(lua, CAUSES)?.raw_get(error)?;
        kept.map(|kept| kept.borrow::<Self>().map(|raised| raised.clone()))
            .transpose()
    }
}

/// Makes host functions that raise their errors in the script.
#[derive(Clone)]
pub(crate) struct Raiser {
    control: LuaExecutionControl,
    metatable: LuaTable,
    raising: LuaFunction,
}

impl Raiser {
    /// Before a script runs: it takes the library functions as they are.
    pub(crate) fn new(lua: &Lua, control: LuaExecutionControl) -> LuaResult<Self> {
        let (metatable, raising) = lua
            .load(SUPPORT)
            .set_name("=library")
            .set_mode(mlua::chunk::ChunkMode::Text)
            .eval()?;
        Ok(Self {
            control,
            metatable,
            raising,
        })
    }

    /// `host` as a function for scripts.
    pub(crate) fn function(
        &self,
        lua: &Lua,
        host: impl Fn(&Lua, LuaMultiValue) -> Result<LuaValue, Failed> + 'static,
    ) -> LuaResult<LuaFunction> {
        let (control, metatable) = (self.control.clone(), self.metatable.clone());
        let host = lua.create_function(move |lua, arguments| {
            let cause = match host(lua, arguments) {
                Ok(value) => return Ok((false, value)),
                Err(Failed::Raised(cause)) => cause,
                Err(Failed::Thrown(error)) => return Ok((true, error)),
                Err(Failed::Stopped(stop)) => stop_script(lua, &control, stop),
                Err(Failed::Host(error)) => {
                    return Err(LuaError::external(EngineFault(error.to_string())));
                }
            };
            if matches!(cause, Cause::Memory) {
                // What the call had built is garbage now, and the error needs
                // a little room itself.
                lua.gc_collect()?;
            }
            let error = table(lua, &metatable, cause)?;
            Ok((true, LuaValue::Table(error)))
        })?;
        self.raising.call(host)
    }
}

/// The table a script catches.
fn table(lua: &Lua, metatable: &LuaTable, cause: Cause) -> LuaResult<LuaTable> {
    let line = script_line(lua);
    let error = lua.create_table_with_capacity(0, 3)?;
    error.raw_set("code", cause.code())?;
    error.raw_set("message", cause.to_string())?;
    error.raw_set("line", line)?;
    error.set_metatable(Some(metatable.clone()))?;
    let kept = lua.create_any_userdata(Raised { cause, line })?;
    crate::numbers::weak_keyed(lua, CAUSES)?.raw_set(&error, kept)?;
    Ok(error)
}

/// The line the script is at: that of its innermost function still on the
/// stack. A call in tail position leaves none.
pub(crate) fn script_line(lua: &Lua) -> Option<u32> {
    for level in 0..LEVELS {
        let line = lua.inspect_stack(level, |frame| {
            (frame.source().source.as_deref() == Some(SCRIPT))
                .then(|| frame.current_line())
                .flatten()
        })?;
        if let Some(line) = line {
            return u32::try_from(line).ok();
        }
    }
    None
}

/// Where the script was when an error left it.
#[derive(Clone, Default)]
pub(crate) struct Place {
    pub(crate) line: Option<u32>,
    pub(crate) traceback: Option<String>,
}

/// The message handler of a script's run. It notes the place while the stack
/// is still there and hands the error on as it is.
#[derive(Clone)]
pub(crate) struct Witness {
    handler: LuaFunction,
    seen: Rc<RefCell<Seen>>,
}

#[derive(Default)]
struct Seen {
    /// The place of the last error.
    last: Option<Place>,
    /// An error on its way out through a host function that called the script,
    /// and where it was raised.
    passing: Option<(LuaValue, Place)>,
}

impl Witness {
    pub(crate) fn new(lua: &Lua) -> LuaResult<Self> {
        let seen = Rc::new(RefCell::new(Seen::default()));
        let note = seen.clone();
        let handler = lua.create_function(move |lua, error: LuaValue| {
            let mut seen = note.borrow_mut();
            let passed = seen.passing.take().filter(|(passing, _)| *passing == error);
            seen.last = Some(match passed {
                Some((_, place)) => place,
                None => Place {
                    line: script_line(lua),
                    traceback: traceback(lua),
                },
            });
            Ok(error)
        })?;
        Ok(Self { handler, seen })
    }

    /// The place of the last error, or nothing when Lua did not ask: it does
    /// not for an allocation that was refused.
    pub(crate) fn take(&self) -> Option<Place> {
        self.seen.borrow_mut().last.take()
    }

    pub(crate) fn clear(&self) {
        self.seen.take();
    }
}

/// Calls functions of the script and gives the error they raise as a value.
#[derive(Clone)]
pub(crate) struct Protected {
    /// The library's own, whatever a script puts in its place.
    xpcall: LuaFunction,
    witness: Witness,
}

/// What a function of the script raised, if anything.
pub(crate) type Outcome = Result<LuaMultiValue, LuaValue>;

impl Protected {
    pub(crate) fn new(lua: &Lua, witness: Witness) -> LuaResult<Self> {
        Ok(Self {
            xpcall: lua.globals().get("xpcall")?,
            witness,
        })
    }

    /// A stop leaves this as the unwind it is.
    pub(crate) fn run(&self, function: &LuaFunction) -> LuaResult<Outcome> {
        let called = (function, &self.witness.handler);
        let mut values: LuaMultiValue = self.xpcall.call(called)?;
        Ok(match values.pop_front() {
            Some(LuaValue::Boolean(true)) => Ok(values),
            _ => Err(values.pop_front().unwrap_or(LuaValue::Nil)),
        })
    }

    /// The same for a host function, which hands the error on.
    pub(crate) fn call(&self, function: &LuaFunction) -> Result<LuaMultiValue, Failed> {
        let error = match self.run(function)? {
            Ok(values) => return Ok(values),
            Err(error) => error,
        };
        match self.witness.take() {
            Some(place) => {
                self.witness.seen.borrow_mut().passing = Some((error.clone(), place));
                Err(Failed::Thrown(error))
            }
            None if is_out_of_memory(&error) => Err(Failed::Raised(Cause::Memory)),
            None => Err(Failed::Thrown(error)),
        }
    }
}

/// Whether Lua itself raised this because an allocation of its own was
/// refused. It asks no message handler then.
pub(crate) fn is_out_of_memory(error: &LuaValue) -> bool {
    matches!(error, LuaValue::String(text) if *text == *"not enough memory")
}

/// The script's own functions in Lua's traceback, innermost first.
fn traceback(lua: &Lua) -> Option<String> {
    let full = lua.traceback(None, 1).ok()?.to_string_lossy();
    let own: Vec<&str> = full
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("script:") || *line == "...")
        .collect();
    (!own.is_empty()).then(|| own.join("\n"))
}
