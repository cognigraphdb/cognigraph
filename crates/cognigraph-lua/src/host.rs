//! Library functions written against Lua's C API, as LuaJIT's own are: they
//! read their arguments from the Lua stack, push their results and raise
//! errors with the text and position LuaJIT gives them. mlua's safe functions
//! cost about 200 ns a call and raise errors as userdata.
//!
//! Every function has two upvalues, the [`Meter`] and the stopper. A stop
//! goes through the stopper, a small mlua function that raises it as an
//! unwind, which no `pcall` catches. The instruction hook is one of these
//! functions too: mlua's own needs memory before it asks anybody, and with
//! none left it would never count.
//!
//! These functions raise, and call Lua that may raise, with nothing on their
//! Rust frames that needs dropping, as C would.

use std::cell::Cell;
use std::ffi::{CStr, c_char, c_int};

use mlua::ffi;
use mlua::prelude::*;

use crate::LuaExecutionControl;

/// Upvalues of every function: the meter and the stopper.
pub(crate) const METER: c_int = 1;
pub(crate) const STOPPER: c_int = 2;

/// Steps of work between two checks of the execution control.
const CHECK_EVERY: u32 = 1 << 10;
/// What a call back into the script, or into another library function, counts:
/// it may do much work without a Lua instruction.
pub(crate) const CALL: u32 = 64;

/// Bytes read at once, as a comparison or a plain search does, that count as
/// one step.
pub(crate) const BYTES_PER_STEP: usize = 1 << 12;

/// The execution control asked the script to stop.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Stopped;

/// Counts the work of library functions, which the instruction hook does not
/// see, and asks the control between them.
pub(crate) struct Meter {
    control: LuaExecutionControl,
    steps: Cell<u32>,
}

impl Meter {
    pub(crate) fn new(control: LuaExecutionControl) -> Self {
        Self {
            control,
            steps: Cell::new(0),
        }
    }

    #[inline]
    pub(crate) fn work(&self, steps: u32) -> Result<(), Stopped> {
        let steps = self.steps.get().saturating_add(steps);
        if steps < CHECK_EVERY {
            self.steps.set(steps);
            return Ok(());
        }
        self.check()
    }

    /// Before a call that nests on the thread's stack.
    #[inline]
    pub(crate) fn call(&self) -> Result<(), Stopped> {
        if self.control.is_out_of_stack() || self.control.is_to_look_now() {
            return self.check();
        }
        self.work(CALL)
    }

    pub(crate) fn check(&self) -> Result<(), Stopped> {
        self.steps.set(0);
        self.control.check().map_err(|_| Stopped)
    }

    /// Whether the script has been stopped, without looking for a new reason.
    #[inline]
    pub(crate) fn is_stopped(&self) -> bool {
        self.control.is_stopped()
    }
}

/// Put `functions` into `target`, each with a meter and the stopper.
pub(crate) fn install(
    lua: &Lua,
    target: &LuaTable,
    control: LuaExecutionControl,
    functions: &'static [(&'static CStr, ffi::lua_CFunction)],
) -> LuaResult<()> {
    let stopper = stopper(lua, control.clone())?;
    let meter = Meter::new(control);
    // SAFETY: `exec_raw` runs the closure on a stack holding `target` (1) and
    // `stopper` (2). Each function gets the meter and the stopper as upvalues.
    unsafe {
        lua.exec_raw::<()>((target.clone(), stopper), move |state| {
            push_meter(state, meter);
            for (name, function) in functions {
                ffi::lua_pushvalue(state, 3);
                ffi::lua_pushvalue(state, 2);
                ffi::lua_pushcclosure(state, *function, 2);
                ffi::lua_setfield(state, 1, name.as_ptr());
            }
        })
    }
}

/// The function that ends the script while `control` has a reason to.
fn stopper(lua: &Lua, control: LuaExecutionControl) -> LuaResult<LuaFunction> {
    lua.create_function(move |lua, ()| {
        if let Err(stop) = control.check() {
            crate::runtime::stop_script(lua, &control, stop);
        }
        Ok(())
    })
}

/// Pushes a userdata that holds `meter` and drops it when it is collected.
unsafe fn push_meter(state: *mut ffi::lua_State, meter: Meter) {
    // SAFETY: the caller has room for three values. `drop_meter` gets the
    // userdata that the meter was written into.
    unsafe {
        let slot = ffi::lua_newuserdata(state, std::mem::size_of::<Meter>()) as *mut Meter;
        slot.write(meter);
        ffi::lua_createtable(state, 0, 1);
        ffi::lua_pushcfunction(state, drop_meter);
        ffi::lua_setfield(state, -2, c"__gc".as_ptr());
        ffi::lua_setmetatable(state, -2);
    }
}

/// Where the instruction hook finds its meter and the stopper: fields of the
/// registry, which no script can read.
const HOOK_METER: &CStr = c"cognigraph.hook.meter";
const HOOK_STOPPER: &CStr = c"cognigraph.hook.stopper";

/// Instructions between two calls of the hook.
pub(crate) const HOOK_EVERY: u16 = 1_000;

/// Count the instructions of every script and coroutine of `lua`, and ask the
/// control between them.
pub(crate) fn count_instructions(lua: &Lua, control: LuaExecutionControl) -> LuaResult<()> {
    let stopper = stopper(lua, control.clone())?;
    let meter = Meter::new(control);
    // SAFETY: `exec_raw` runs the closure on a stack holding `stopper` (1).
    // LuaJIT has one hook for a state and all its coroutines.
    unsafe {
        lua.exec_raw::<()>(stopper, move |state| {
            push_meter(state, meter);
            ffi::lua_setfield(state, ffi::LUA_REGISTRYINDEX, HOOK_METER.as_ptr());
            ffi::lua_setfield(state, ffi::LUA_REGISTRYINDEX, HOOK_STOPPER.as_ptr());
            hook_every(state, HOOK_EVERY.into());
        })
    }
}

/// Run the instruction hook after that many instructions, again and again. It
/// may be called from a signal handler on the script's thread.
pub(crate) unsafe fn hook_every(state: *mut ffi::lua_State, instructions: c_int) {
    // SAFETY: the caller has a live state.
    unsafe { ffi::lua_sethook(state, Some(count), ffi::LUA_MASKCOUNT, instructions) };
}

/// The instruction hook. It takes no memory until it has to stop the script.
unsafe extern "C-unwind" fn count(state: *mut ffi::lua_State, _: *mut ffi::lua_Debug) {
    // SAFETY: LuaJIT calls a hook with `LUA_MINSTACK` free slots, and
    // `count_instructions` filled the two fields.
    unsafe {
        ffi::lua_getfield(state, ffi::LUA_REGISTRYINDEX, HOOK_METER.as_ptr());
        let meter = &*(ffi::lua_touserdata(state, -1) as *const Meter);
        ffi::lua_settop(state, -2);
        let every = ffi::lua_gethookcount(state);
        if meter.control.tick(every.unsigned_abs().into()).is_err() {
            ffi::lua_getfield(state, ffi::LUA_REGISTRYINDEX, HOOK_STOPPER.as_ptr());
            call_stopper(state);
        } else if every != c_int::from(HOOK_EVERY) {
            // A signal meant for the script before this one, or one that the
            // script was let off.
            hook_every(state, HOOK_EVERY.into());
        }
    }
}

unsafe extern "C-unwind" fn drop_meter(state: *mut ffi::lua_State) -> c_int {
    // SAFETY: the `__gc` of the userdata `push_meter` wrote a meter into; it
    // runs once, when nothing can reach the userdata any more.
    unsafe { std::ptr::drop_in_place(ffi::lua_touserdata(state, 1) as *mut Meter) };
    0
}

/// The running function's meter.
pub(crate) unsafe fn meter<'a>(state: *mut ffi::lua_State) -> &'a Meter {
    // SAFETY: called only from functions `install` registered, or closures
    // they built with the same first upvalue; the userdata lives as long as
    // the function does.
    unsafe { &*(ffi::lua_touserdata(state, ffi::lua_upvalueindex(METER)) as *const Meter) }
}

/// End the script from a function that `install` registered.
pub(crate) unsafe fn raise_stop(state: *mut ffi::lua_State) -> ! {
    // SAFETY: as for `meter`.
    unsafe {
        ffi::lua_pushvalue(state, ffi::lua_upvalueindex(STOPPER));
        call_stopper(state)
    }
}

/// Calls the stopper on top of the stack. It does not return while the
/// control holds the stop. With no memory left it raises an ordinary error,
/// which leaves the innermost protected call; that one raises the stop again
/// (`reentry.rs`).
unsafe fn call_stopper(state: *mut ffi::lua_State) -> ! {
    // SAFETY: the stopper is on top; nothing is left to drop on the frames
    // below.
    unsafe {
        ffi::lua_call(state, 0, 0);
        ffi::lua_pushstring(state, c"Script execution stopped".as_ptr());
        ffi::lua_error(state)
    }
}

/// Argument `index`, a position, as a whole number. One that an `i64` cannot
/// hold stands for the nearest end. LuaJIT's own functions leave such a number
/// to the processor: on x86-64 infinity is the lowest one, so that the text up
/// to `math.huge` is empty there.
pub(crate) unsafe fn position(state: *mut ffi::lua_State, index: c_int) -> i64 {
    // SAFETY: `luaL_checknumber` raises unless `index` holds a number.
    unsafe { ffi::luaL_checknumber(state, index) as i64 }
}

/// The same for an argument that may be left out.
pub(crate) unsafe fn optional_position(
    state: *mut ffi::lua_State,
    index: c_int,
    otherwise: i32,
) -> i64 {
    // SAFETY: as for `position`.
    unsafe { ffi::luaL_optnumber(state, index, otherwise.into()) as i64 }
}

/// `position` as an `int` of C, which is what LuaJIT's functions count with.
pub(crate) fn clamped(position: i64) -> c_int {
    position.clamp(c_int::MIN.into(), c_int::MAX.into()) as c_int
}

/// Raise `message` as LuaJIT raises a library function's errors: a string
/// located at the line that called the function (`lj_err_caller`).
pub(crate) unsafe fn raise_at_caller(state: *mut ffi::lua_State, message: &str) -> ! {
    // SAFETY: `message` is readable for its length; nothing is left to drop.
    unsafe {
        ffi::luaL_where(state, 1);
        ffi::lua_pushlstring(state, message.as_ptr() as *const c_char, message.len());
        ffi::lua_concat(state, 2);
        ffi::lua_error(state)
    }
}
