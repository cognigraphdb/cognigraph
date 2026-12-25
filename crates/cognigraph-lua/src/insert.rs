//! `table.insert`, translated from LuaJIT 2.1's `lib_table.c` (its licence is
//! in `LICENSE-LUAJIT`) so that the host can stop it. LuaJIT moves the values
//! above the position in C, where the instruction hook never fires, and takes
//! any position: one far below the table keeps it busy for 2^31 rounds.
//!
//! The port leaves what LuaJIT leaves and raises the same errors
//! (`insert_tests.rs` compares the two). LuaJIT moves a value six times as
//! fast as a function outside it can, so it still does that where the number
//! of values is one it is done with in milliseconds.

use std::ffi::{CStr, c_int};

use mlua::ffi;
use mlua::prelude::*;

use crate::{LuaExecutionControl, host};

const FUNCTIONS: &[(&CStr, ffi::lua_CFunction)] = &[(c"insert", insert)];

/// Where the port finds LuaJIT's own: a field of the registry, which no script
/// can read.
const ORIGINAL: &CStr = c"cognigraph.table.insert";

/// Values that are moved here because a call would cost more.
const FEW: i64 = 16;
/// Values that LuaJIT moves in some 10 to 70 milliseconds.
const MANY: i64 = 1 << 24;
/// Values that LuaJIT moves in the time of one step.
const MOVES_PER_STEP: i64 = 8;

/// Puts the port of `original` into `target`.
pub(crate) fn install(
    lua: &Lua,
    original: LuaFunction,
    target: &LuaTable,
    control: LuaExecutionControl,
) -> LuaResult<()> {
    // SAFETY: `exec_raw` runs the closure on a stack holding `original` (1).
    unsafe {
        lua.exec_raw::<()>(original, |state| {
            ffi::lua_setfield(state, ffi::LUA_REGISTRYINDEX, ORIGINAL.as_ptr());
        })?;
    }
    host::install(lua, target, control, FUNCTIONS)
}

/// `table_insert`.
unsafe extern "C-unwind" fn insert(state: *mut ffi::lua_State) -> c_int {
    // SAFETY: registered as a C function by `host::install`. The auxiliary
    // library raises before anything is held, and at most four values are
    // pushed, well within the 20 slots every C function has.
    unsafe {
        ffi::luaL_checktype(state, 1, ffi::LUA_TTABLE);
        let end = ffi::lua_rawlen(state, 1) as i64 + 1;
        let at = match ffi::lua_gettop(state) {
            2 => end,
            3 => host::clamped(host::position(state, 2)).into(),
            _ => host::raise_at_caller(state, "wrong number of arguments to 'insert'"),
        };
        let moves = end - at;
        let meter = host::meter(state);
        if (FEW..=MANY).contains(&moves) {
            if meter.work((moves / MOVES_PER_STEP) as u32).is_err() {
                host::raise_stop(state);
            }
            ffi::lua_getfield(state, ffi::LUA_REGISTRYINDEX, ORIGINAL.as_ptr());
            ffi::lua_insert(state, 1);
            ffi::lua_call(state, 3, 0);
            return 0;
        }
        for i in (at + 1..=end).rev() {
            if meter.work(1).is_err() {
                host::raise_stop(state);
            }
            ffi::lua_rawgeti(state, 1, i - 1);
            ffi::lua_rawseti(state, 1, i);
        }
        ffi::lua_rawseti(state, 1, at);
        0
    }
}

#[cfg(test)]
#[path = "insert_tests.rs"]
mod tests;
