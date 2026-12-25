//! The `utf8` library: text counted and cut by character. LuaJIT has none,
//! and its string library works on bytes, so `string.sub` can cut a character
//! in two and leave text that JSON cannot hold.
//!
//! A character is a Unicode code point. `len` and `charpattern` are those of
//! Lua 5.3, whose library has no `sub`.

use std::ffi::{CStr, c_char, c_int};

use mlua::ffi;
use mlua::prelude::*;

use crate::LuaExecutionControl;
use crate::host;

const FUNCTIONS: &[(&CStr, ffi::lua_CFunction)] = &[(c"len", len), (c"sub", sub)];

/// Matches one character in text that is valid UTF-8. A pattern of LuaJIT ends
/// at a zero byte, for which `%z` stands.
const CHARACTER: &[u8] = b"[%z\x01-\x7F\xC2-\xF4][\x80-\xBF]*";

pub(crate) fn install(lua: &Lua, control: LuaExecutionControl) -> LuaResult<()> {
    let library = lua.create_table()?;
    host::install(lua, &library, control, FUNCTIONS)?;
    library.raw_set("charpattern", lua.create_string(CHARACTER)?)?;
    lua.globals().raw_set("utf8", library)
}

/// Argument 1, which is converted from a number as the string library does.
/// Reading it through counts as work.
unsafe fn text<'a>(state: *mut ffi::lua_State) -> &'a [u8] {
    // SAFETY: called first thing from the functions below. The text stays on
    // the stack, and so where it is, until they return.
    unsafe {
        let mut length = 0;
        let start = ffi::luaL_checklstring(state, 1, &raw mut length);
        let steps = u32::try_from(length / host::BYTES_PER_STEP).unwrap_or(u32::MAX);
        if host::meter(state).work(steps.saturating_add(1)).is_err() {
            host::raise_stop(state);
        }
        std::slice::from_raw_parts(start.cast::<u8>(), length)
    }
}

/// `utf8.len(text)`: how many characters it has, or `nil` and the position of
/// the first byte that is not UTF-8.
unsafe extern "C-unwind" fn len(state: *mut ffi::lua_State) -> c_int {
    // SAFETY: registered as a C function by `host::install`; nothing is held
    // that needs dropping.
    unsafe {
        if ffi::lua_gettop(state) > 1 {
            // Lua 5.3 takes byte positions here.
            ffi::luaL_argerror(state, 2, c"utf8.len counts the whole text".as_ptr());
        }
        match std::str::from_utf8(text(state)) {
            Ok(text) => {
                ffi::lua_pushinteger(state, text.chars().count() as ffi::lua_Integer);
                1
            }
            Err(error) => {
                ffi::lua_pushnil(state);
                ffi::lua_pushinteger(state, error.valid_up_to() as ffi::lua_Integer + 1);
                2
            }
        }
    }
}

/// `utf8.sub(text, first, last = -1)`: `string.sub` with positions that count
/// characters.
unsafe extern "C-unwind" fn sub(state: *mut ffi::lua_State) -> c_int {
    // SAFETY: as for `len`.
    unsafe {
        let bytes = text(state);
        let first = ffi::luaL_checkinteger(state, 2) as i64;
        let last = ffi::luaL_optinteger(state, 3, -1) as i64;
        let Ok(text) = std::str::from_utf8(bytes) else {
            ffi::luaL_argerror(state, 1, c"text is not valid UTF-8".as_ptr());
            return 0;
        };
        let part = between(text, first, last);
        ffi::lua_pushlstring(state, part.as_ptr().cast::<c_char>(), part.len());
        1
    }
}

/// The characters from `first` to `last`, counted from 1, or from the end
/// when they are negative.
fn between(text: &str, first: i64, last: i64) -> &str {
    let from_start = |position: i64| match position {
        0.. => position,
        _ => position.saturating_add(text.chars().count() as i64 + 1),
    };
    let (first, last) = (from_start(first).max(1), from_start(last));
    if first > last {
        return "";
    }
    let at = |text: &str, characters: i64| {
        let characters = usize::try_from(characters).unwrap_or(usize::MAX);
        text.char_indices()
            .nth(characters)
            .map_or(text.len(), |(at, _)| at)
    };
    let rest = &text[at(text, first - 1)..];
    &rest[..at(rest, (last - first).saturating_add(1))]
}

#[cfg(test)]
#[path = "characters_tests.rs"]
mod tests;
