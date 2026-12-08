//! `string.find`, `string.match`, `string.gmatch` and `string.gsub`, ported
//! from LuaJIT 2.1's `lib_string.c` so that the host can stop them.
//!
//! LuaJIT matches patterns in C, where the instruction hook never fires: a
//! pattern that backtracks over a long subject keeps its thread busy for as
//! long as the matching takes, past the time budget and past cancellation.
//! The port answers exactly what LuaJIT answers (`patterns_tests.rs`
//! compares the two) and asks the execution control every 1,024 matching
//! steps, so the time budget and cancellation stop it like any other script
//! work. A stop goes through a small mlua function that raises the same
//! unwind the instruction hook raises, so no `pcall` catches it. Matching
//! steps do not count toward the instruction limit, which counts VM
//! instructions: a call into LuaJIT's matcher was one, and so is a call here.
//!
//! The functions are C functions written in Rust, like LuaJIT's own: they
//! read their arguments from the Lua stack, push their results, build
//! `gsub`'s result in a `luaL_Buffer` (so it counts against the memory
//! ceiling as it grows) and raise errors with the text and position LuaJIT
//! gives them. mlua's safe functions cost about 200 ns a call and raise
//! errors as userdata. The matcher itself (`matcher.rs`) is safe Rust over
//! the byte slices of the subject and the pattern.
//!
//! These functions raise, and call Lua that may raise (a `gsub` replacement
//! function or `__index`), with nothing on their Rust frames that needs
//! dropping, as C would. A panic in the matcher is caught before it can
//! reach a Lua frame.
//!
//! A plain search (`find` with `plain`, or a pattern without special
//! characters) uses `memchr::memmem`, linear in the subject.

mod matcher;

use std::ffi::{CStr, c_char, c_int};
use std::panic::{AssertUnwindSafe, catch_unwind};

use mlua::ffi;
use mlua::prelude::*;

use crate::LuaExecutionControl;
use matcher::{Capture, Fault, MAX_CAPTURES, Matcher, Meter};

/// A pattern with none of these is searched for as plain text.
const SPECIALS: &[u8] = b"^$*+?.([%-";

/// Upvalues of every function: the meter and the stopper.
const METER: c_int = 1;
const STOPPER: c_int = 2;
/// Upvalues of a `gmatch` iterator, after those two.
const SUBJECT: c_int = 3;
const PATTERN: c_int = 4;
const NEXT: c_int = 5;

/// Replace `find`, `match`, `gmatch` and `gsub` in `target` with the ports.
pub(crate) fn install(lua: &Lua, target: &LuaTable, control: LuaExecutionControl) -> LuaResult<()> {
    let stopper = {
        let control = control.clone();
        lua.create_function(move |_, ()| {
            if let Err(error) = control.check() {
                crate::runtime::stop_script(error);
            }
            Ok(())
        })?
    };
    let meter = Meter::new(control);
    let functions: [(&CStr, ffi::lua_CFunction); 4] = [
        (c"find", str_find),
        (c"match", str_match),
        (c"gmatch", str_gmatch),
        (c"gsub", str_gsub),
    ];
    // SAFETY: `exec_raw` runs the closure on a stack holding `target` (1) and
    // `stopper` (2). The meter moves into a userdata whose `__gc` drops it,
    // and each function gets the userdata and the stopper as upvalues.
    unsafe {
        lua.exec_raw::<()>((target.clone(), stopper), move |state| {
            let slot = ffi::lua_newuserdata(state, std::mem::size_of::<Meter>()) as *mut Meter;
            slot.write(meter);
            ffi::lua_createtable(state, 0, 1);
            ffi::lua_pushcfunction(state, drop_meter);
            ffi::lua_setfield(state, -2, c"__gc".as_ptr());
            ffi::lua_setmetatable(state, -2);
            for (name, function) in functions {
                ffi::lua_pushvalue(state, 3);
                ffi::lua_pushvalue(state, 2);
                ffi::lua_pushcclosure(state, function, 2);
                ffi::lua_setfield(state, 1, name.as_ptr());
            }
        })
    }
}

unsafe extern "C-unwind" fn drop_meter(state: *mut ffi::lua_State) -> c_int {
    // SAFETY: the `__gc` of the userdata `install` wrote a meter into; it
    // runs once, when nothing can reach the userdata any more.
    unsafe { std::ptr::drop_in_place(ffi::lua_touserdata(state, 1) as *mut Meter) };
    0
}

// ----------------------------------------------------------------------------
// Stack helpers, called only from the C functions this module registers,
// on the running thread.

unsafe fn meter<'a>(state: *mut ffi::lua_State) -> &'a Meter {
    // SAFETY: upvalue 1 of every function here is the meter's userdata,
    // alive while the function is.
    unsafe { &*(ffi::lua_touserdata(state, ffi::lua_upvalueindex(METER)) as *const Meter) }
}

/// Bytes Lua handed out. They stay valid while their string stays on the
/// stack or in an upvalue, which it does for the whole call.
unsafe fn bytes_at<'a>(pointer: *const c_char, len: usize) -> &'a [u8] {
    // SAFETY: Lua hands out `len` readable bytes at `pointer`.
    unsafe { std::slice::from_raw_parts(pointer as *const u8, len) }
}

unsafe fn check_bytes<'a>(state: *mut ffi::lua_State, index: c_int) -> &'a [u8] {
    let mut len = 0;
    // SAFETY: `luaL_checklstring` raises unless `index` holds a string or a
    // number, which it converts in place.
    unsafe { bytes_at(ffi::luaL_checklstring(state, index, &mut len), len) }
}

unsafe fn push_bytes(state: *mut ffi::lua_State, bytes: &[u8]) {
    // SAFETY: `bytes` is readable for its length.
    unsafe {
        ffi::lua_pushlstring(state, bytes.as_ptr() as *const c_char, bytes.len());
    }
}

unsafe fn add_bytes(buffer: &mut ffi::luaL_Buffer, bytes: &[u8]) {
    // SAFETY: `bytes` is readable for its length.
    unsafe { ffi::luaL_addlstring(buffer, bytes.as_ptr() as *const c_char, bytes.len()) }
}

/// Raise `fault` as LuaJIT raises its pattern errors: a string located at
/// the line that called the function (`lj_err_caller`). A stop goes through
/// the stopper, which does not return while the control holds the stop.
unsafe fn raise(state: *mut ffi::lua_State, fault: Fault) -> ! {
    // SAFETY: nothing left to drop on the Rust frames below.
    unsafe {
        match fault {
            Fault::Pattern(message) => {
                ffi::luaL_where(state, 1);
                push_bytes(state, message.as_bytes());
                ffi::lua_concat(state, 2);
            }
            Fault::Stop => {
                ffi::lua_pushvalue(state, ffi::lua_upvalueindex(STOPPER));
                ffi::lua_call(state, 0, 0);
                push_bytes(state, b"Script execution stopped");
            }
        }
        ffi::lua_error(state)
    }
}

/// One attempt of the matcher. A panic (a defect in the port) becomes a Lua
/// error instead of unwinding into LuaJIT's frames.
fn attempt(matcher: &mut Matcher, at: usize, pattern: usize) -> Result<Option<usize>, Fault> {
    catch_unwind(AssertUnwindSafe(|| matcher.attempt(at, pattern))).unwrap_or(Err(Fault::Pattern(
        "internal error in the string pattern matcher",
    )))
}

/// `push_onecapture`.
unsafe fn push_capture(
    state: *mut ffi::lua_State,
    matcher: &Matcher,
    i: usize,
    s: usize,
    e: usize,
) {
    // SAFETY: as for every helper here.
    unsafe {
        match matcher.capture(i, s, e) {
            Ok(Capture::Text(from, to)) => push_bytes(state, &matcher.src[from..to]),
            Ok(Capture::Position(position)) => {
                ffi::lua_pushinteger(state, position as ffi::lua_Integer)
            }
            Err(fault) => raise(state, fault),
        }
    }
}

/// `push_captures`: every capture, or the whole match `s..e` when there are
/// none and `whole` is set. Returns how many values it pushed.
unsafe fn push_captures(
    state: *mut ffi::lua_State,
    matcher: &Matcher,
    whole: bool,
    s: usize,
    e: usize,
) -> c_int {
    let levels = if matcher.level == 0 && whole {
        1
    } else {
        matcher.level.min(MAX_CAPTURES)
    };
    // SAFETY: as for every helper here.
    unsafe {
        if ffi::lua_checkstack(state, levels as c_int) == 0 {
            raise(state, Fault::Pattern("too many captures"));
        }
        for i in 0..levels {
            push_capture(state, matcher, i, s, e);
        }
    }
    levels as c_int
}

// ----------------------------------------------------------------------------
// The library functions.

unsafe extern "C-unwind" fn str_find(state: *mut ffi::lua_State) -> c_int {
    // SAFETY: registered as a C function by `install`.
    unsafe { find_aux(state, true) }
}

unsafe extern "C-unwind" fn str_match(state: *mut ffi::lua_State) -> c_int {
    // SAFETY: registered as a C function by `install`.
    unsafe { find_aux(state, false) }
}

/// `str_find_aux`.
unsafe fn find_aux(state: *mut ffi::lua_State, find: bool) -> c_int {
    // SAFETY: the auxiliary library reads the arguments and raises before
    // anything is held; the slices stay valid while the arguments stay on
    // the stack.
    unsafe {
        let src = check_bytes(state, 1);
        let pat = check_bytes(state, 2);
        let start = i64::from(ffi::luaL_optinteger(state, 3, 1) as i32);
        let start = if start < 0 {
            start + src.len() as i64
        } else {
            start - 1
        };
        let start = (start.max(0) as usize).min(src.len());
        let plain = ffi::lua_toboolean(state, 4) != 0 || !pat.iter().any(|c| SPECIALS.contains(c));
        if find && plain {
            if let Some(at) = memchr::memmem::find(&src[start..], pat) {
                ffi::lua_pushinteger(state, (start + at + 1) as ffi::lua_Integer);
                ffi::lua_pushinteger(state, (start + at + pat.len()) as ffi::lua_Integer);
                return 2;
            }
        } else {
            let anchor = pat.first() == Some(&b'^');
            let first = usize::from(anchor);
            let mut matcher = Matcher::new(src, pat, meter(state));
            let mut at = start;
            loop {
                match attempt(&mut matcher, at, first) {
                    Ok(Some(end)) if find => {
                        ffi::lua_pushinteger(state, (at + 1) as ffi::lua_Integer);
                        ffi::lua_pushinteger(state, end as ffi::lua_Integer);
                        return push_captures(state, &matcher, false, 0, 0) + 2;
                    }
                    Ok(Some(end)) => return push_captures(state, &matcher, true, at, end),
                    Ok(None) => {}
                    Err(fault) => raise(state, fault),
                }
                if anchor || at >= src.len() {
                    break;
                }
                at += 1;
            }
        }
        ffi::lua_pushnil(state);
        1
    }
}

unsafe extern "C-unwind" fn str_gmatch(state: *mut ffi::lua_State) -> c_int {
    // SAFETY: registered as a C function by `install`; the iterator gets the
    // meter, the stopper, both strings and the next start as upvalues.
    unsafe {
        check_bytes(state, 1);
        check_bytes(state, 2);
        ffi::lua_settop(state, 2);
        ffi::lua_pushvalue(state, ffi::lua_upvalueindex(METER));
        ffi::lua_pushvalue(state, ffi::lua_upvalueindex(STOPPER));
        ffi::lua_pushvalue(state, 1);
        ffi::lua_pushvalue(state, 2);
        ffi::lua_pushinteger(state, 0);
        ffi::lua_pushcclosure(state, gmatch_next, 5);
        1
    }
}

/// `gmatch_aux`.
unsafe extern "C-unwind" fn gmatch_next(state: *mut ffi::lua_State) -> c_int {
    // SAFETY: the closure `str_gmatch` built; its upvalues keep both strings
    // alive for the call.
    unsafe {
        let mut len = 0;
        let src = bytes_at(
            ffi::lua_tolstring(state, ffi::lua_upvalueindex(SUBJECT), &mut len),
            len,
        );
        let pat = bytes_at(
            ffi::lua_tolstring(state, ffi::lua_upvalueindex(PATTERN), &mut len),
            len,
        );
        let mut at = ffi::lua_tointeger(state, ffi::lua_upvalueindex(NEXT)) as usize;
        let mut matcher = Matcher::new(src, pat, meter(state));
        while at <= src.len() {
            match attempt(&mut matcher, at, 0) {
                Ok(Some(end)) => {
                    let next = if end == at { end + 1 } else { end };
                    ffi::lua_pushinteger(state, next as ffi::lua_Integer);
                    ffi::lua_replace(state, ffi::lua_upvalueindex(NEXT));
                    return push_captures(state, &matcher, true, at, end);
                }
                Ok(None) => at += 1,
                Err(fault) => raise(state, fault),
            }
        }
        0
    }
}

/// `add_s`: a replacement string, where `%0`-`%9` insert captures and `%`
/// before anything else inserts that character (a trailing `%` inserts the
/// terminating zero byte, as LuaJIT reads it).
unsafe fn add_text(
    state: *mut ffi::lua_State,
    buffer: &mut ffi::luaL_Buffer,
    matcher: &Matcher,
    s: usize,
    e: usize,
) {
    // SAFETY: argument 3 is a string or a number; `lua_tolstring` converts a
    // number in place, as LuaJIT's `add_s` does.
    unsafe {
        let mut len = 0;
        let text = bytes_at(ffi::lua_tolstring(state, 3, &mut len), len);
        let mut i = 0;
        while i < text.len() {
            let c = text[i];
            if c != b'%' {
                ffi::luaL_addchar(buffer, c as c_char);
            } else {
                i += 1;
                let c = text.get(i).copied().unwrap_or(0);
                if !c.is_ascii_digit() {
                    ffi::luaL_addchar(buffer, c as c_char);
                } else if c == b'0' {
                    add_bytes(buffer, &matcher.src[s..e]);
                } else {
                    push_capture(state, matcher, usize::from(c - b'1'), s, e);
                    ffi::luaL_addvalue(buffer);
                }
            }
            i += 1;
        }
    }
}

/// `add_value`.
unsafe fn add_value(
    state: *mut ffi::lua_State,
    buffer: &mut ffi::luaL_Buffer,
    matcher: &Matcher,
    s: usize,
    e: usize,
) {
    // SAFETY: argument 3 is the replacement, checked by `str_gsub`. A
    // replacement function or `__index` may raise through this frame, which
    // holds nothing to drop.
    unsafe {
        match ffi::lua_type(state, 3) {
            ffi::LUA_TNUMBER | ffi::LUA_TSTRING => return add_text(state, buffer, matcher, s, e),
            ffi::LUA_TFUNCTION => {
                ffi::lua_pushvalue(state, 3);
                let count = push_captures(state, matcher, true, s, e);
                ffi::lua_call(state, count, 1);
            }
            _ => {
                push_capture(state, matcher, 0, s, e);
                ffi::lua_gettable(state, 3);
            }
        }
        if ffi::lua_toboolean(state, -1) == 0 {
            ffi::lua_settop(state, -2);
            push_bytes(state, &matcher.src[s..e]);
        } else if ffi::lua_isstring(state, -1) == 0 {
            raise(
                state,
                Fault::Pattern(match ffi::lua_type(state, -1) {
                    ffi::LUA_TTABLE => "invalid replacement value (a table)",
                    ffi::LUA_TFUNCTION => "invalid replacement value (a function)",
                    ffi::LUA_TBOOLEAN => "invalid replacement value (a boolean)",
                    ffi::LUA_TTHREAD => "invalid replacement value (a thread)",
                    _ => "invalid replacement value (a userdata)",
                }),
            );
        }
        ffi::luaL_addvalue(buffer);
    }
}

/// `string_gsub`.
unsafe extern "C-unwind" fn str_gsub(state: *mut ffi::lua_State) -> c_int {
    // SAFETY: registered as a C function by `install`. The buffer lives on
    // this frame and uses the stack above the arguments, as in C.
    unsafe {
        let src = check_bytes(state, 1);
        let pat = check_bytes(state, 2);
        let replacement = ffi::lua_type(state, 3);
        let limit = ffi::luaL_optinteger(state, 4, (src.len() + 1) as ffi::lua_Integer) as i32;
        if !matches!(
            replacement,
            ffi::LUA_TNUMBER | ffi::LUA_TSTRING | ffi::LUA_TFUNCTION | ffi::LUA_TTABLE
        ) {
            ffi::luaL_argerror(state, 3, c"string/function/table expected".as_ptr());
        }
        let anchor = pat.first() == Some(&b'^');
        let first = usize::from(anchor);
        let mut buffer = std::mem::MaybeUninit::<ffi::luaL_Buffer>::uninit();
        ffi::luaL_buffinit(state, buffer.as_mut_ptr());
        let buffer = buffer.assume_init_mut();
        let mut matcher = Matcher::new(src, pat, meter(state));
        let mut at = 0;
        let mut count = 0;
        while count < limit {
            let end = match attempt(&mut matcher, at, first) {
                Ok(end) => end,
                Err(fault) => raise(state, fault),
            };
            if let Some(end) = end {
                count += 1;
                add_value(state, buffer, &matcher, at, end);
            }
            match end {
                Some(end) if end > at => at = end,
                _ if at < src.len() => {
                    ffi::luaL_addchar(buffer, src[at] as c_char);
                    at += 1;
                }
                _ => break,
            }
            if anchor {
                break;
            }
        }
        add_bytes(buffer, &src[at..]);
        ffi::luaL_pushresult(buffer);
        ffi::lua_pushinteger(state, count as ffi::lua_Integer);
        2
    }
}

#[cfg(test)]
#[path = "patterns_tests.rs"]
mod tests;
