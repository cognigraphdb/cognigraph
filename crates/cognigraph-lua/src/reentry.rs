//! LuaJIT's and mlua's functions that lead back into the script, called from
//! Lua functions.
//!
//! They can lead to one another and back with no Lua instruction in between,
//! as with `setmetatable(t, {__call = pcall})` or a `__tostring` that is
//! `tostring`. No instruction hook fires in such a chain: it would use up the
//! thread's stack, or never end. A Lua function in front of each adds a few
//! instructions to every level, so the hook sees all of it: it counts them
//! and measures what is left of the stack ([`crate::stack`]).
//!
//! A script could also catch its own stop and carry on. `coroutine.resume`
//! is LuaJIT's own and hands a stop that lands in the coroutine back as
//! `false, <error>`. mlua's `pcall` and `xpcall` let a stop pass, but only
//! one that arrives: LuaJIT replaces every error that leaves the message
//! handler of an `xpcall` by a text of its own, and with the memory full there
//! is none for the error that carries the stop. So whatever can catch an
//! error asks afterwards whether the script has been stopped, and raises the
//! stop again, level by level, until it leaves the main chunk. A wrapped
//! coroutine raises it in its caller, where the same rules apply.
//!
//! The replacements are Lua functions that call the original in a tail call or
//! as the argument of one. The originals stay in upvalues no script can read.

use std::ffi::{CStr, c_int};

use mlua::ffi;
use mlua::prelude::*;

use crate::{LuaExecutionControl, host};

const FUNCTIONS: &[(&CStr, ffi::lua_CFunction)] = &[(c"passed", passed)];

const REPLACEMENTS: &str = "\
local passed = ...
local pcall_, xpcall_, tostring_ = pcall, xpcall, tostring
local resume, wrap = coroutine.resume, coroutine.wrap
function pcall(...) return passed(pcall_(...)) end
function xpcall(...) return passed(xpcall_(...)) end
function tostring(...) return tostring_(...) end
function coroutine.resume(...) return passed(resume(...)) end
function coroutine.wrap(...)
    local resumed = wrap(...)
    return function(...) return resumed(...) end
end";

pub(crate) fn guard(lua: &Lua, control: LuaExecutionControl) -> LuaResult<()> {
    let checks = lua.create_table()?;
    host::install(lua, &checks, control, FUNCTIONS)?;
    lua.load(REPLACEMENTS)
        .set_name("=library")
        .set_mode(mlua::chunk::ChunkMode::Text)
        .call::<()>(checks.get::<LuaFunction>("passed")?)
}

/// Its arguments, unless the script has been stopped meanwhile.
unsafe extern "C-unwind" fn passed(state: *mut ffi::lua_State) -> c_int {
    // SAFETY: registered as a C function by `host::install`.
    unsafe {
        if host::meter(state).is_stopped() {
            host::raise_stop(state);
        }
        ffi::lua_gettop(state)
    }
}
