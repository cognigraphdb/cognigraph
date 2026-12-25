//! `table.sort`, translated from LuaJIT 2.1's `lib_table.c` (its licence is in
//! `LICENSE-LUAJIT`) so that the host can stop it. LuaJIT compares in C, where
//! the instruction hook never fires: a long table, or long strings, would keep
//! the thread past the time budget and past cancellation, and a comparison that
//! is a library function itself could nest until the thread's stack is used up.
//!
//! The translation makes the same comparisons in the same sequence as LuaJIT, so it
//! leaves the same order, also for equal items, and raises the same errors
//! (`sort_tests.rs` compares the two).

use std::ffi::{CStr, c_int};

use mlua::ffi;

use crate::host::{self, Meter, Stopped};

pub(crate) const FUNCTIONS: &[(&CStr, ffi::lua_CFunction)] = &[(c"sort", sort)];

/// `table_sort`.
unsafe extern "C-unwind" fn sort(state: *mut ffi::lua_State) -> c_int {
    // SAFETY: registered as a C function by `host::install`. The auxiliary
    // library raises before anything is held.
    unsafe {
        ffi::luaL_checktype(state, 1, ffi::LUA_TTABLE);
        let length = ffi::lua_rawlen(state, 1) as c_int;
        ffi::lua_settop(state, 2);
        let compares = ffi::lua_isnil(state, 2) == 0;
        if compares {
            ffi::luaL_checktype(state, 2, ffi::LUA_TFUNCTION);
        }
        let sort = Sort {
            state,
            meter: host::meter(state),
            compares,
        };
        // Measured once: a comparison that sorts again comes through here.
        sort.count(sort.meter.call());
        sort.range(1, length);
        0
    }
}

struct Sort<'a> {
    state: *mut ffi::lua_State,
    meter: &'a Meter,
    /// Whether argument 2 is a comparison function.
    compares: bool,
}

// The methods are called only from `sort`, on the stack it left: the table (1)
// and the comparison or nil (2). At most four more values are on it at a time,
// well within the 20 slots every C function has. `i` and `j` are positions in
// the table, `a` and `b` negative stack indices.
impl Sort<'_> {
    unsafe fn count(&self, counted: Result<(), Stopped>) {
        if counted.is_err() {
            // SAFETY: nothing is held.
            unsafe { host::raise_stop(self.state) }
        }
    }

    unsafe fn get(&self, i: c_int) {
        // SAFETY: argument 1 is the table.
        unsafe { ffi::lua_rawgeti(self.state, 1, ffi::lua_Integer::from(i)) };
    }

    unsafe fn pop(&self, values: c_int) {
        // SAFETY: that many values are on top.
        unsafe { ffi::lua_settop(self.state, -values - 1) };
    }

    /// `set2`: the top value to `i`, the one below it to `j`.
    unsafe fn set(&self, i: c_int, j: c_int) {
        // SAFETY: argument 1 is the table and two values are on top.
        unsafe {
            ffi::lua_rawseti(self.state, 1, ffi::lua_Integer::from(i));
            ffi::lua_rawseti(self.state, 1, ffi::lua_Integer::from(j));
        }
    }

    /// The steps one comparison with the value at `a` can cost: a number is
    /// compared at once, a string at most over its length, and anything else
    /// calls a `__lt` or fails.
    unsafe fn cost(&self, a: c_int) -> u32 {
        if self.compares {
            return host::CALL;
        }
        // SAFETY: `a` is on the stack.
        unsafe {
            match ffi::lua_type(self.state, a) {
                ffi::LUA_TNUMBER => 1,
                ffi::LUA_TSTRING => {
                    1 + (ffi::lua_rawlen(self.state, a) / host::BYTES_PER_STEP) as u32
                }
                _ => host::CALL,
            }
        }
    }

    /// `sort_comp`: whether the value at `a` comes before the one at `b`.
    #[inline]
    unsafe fn before(&self, a: c_int, b: c_int, cost: u32) -> bool {
        let state = self.state;
        // SAFETY: `a` and `b` are on the stack.
        unsafe {
            self.count(self.meter.work(cost));
            if !self.compares {
                return ffi::lua_lessthan(state, a, b) != 0;
            }
            ffi::lua_pushvalue(state, 2);
            ffi::lua_pushvalue(state, a - 1);
            ffi::lua_pushvalue(state, b - 2);
            ffi::lua_call(state, 2, 1);
            let before = ffi::lua_toboolean(state, -1) != 0;
            self.pop(1);
            before
        }
    }

    /// `auxsort`: the items from `l` to `u`.
    unsafe fn range(&self, mut l: c_int, mut u: c_int) {
        // SAFETY: as for `sort`. The recursion is into the smaller half, so it
        // is at most 32 levels deep, and leaves the Lua stack as it was.
        unsafe {
            while l < u {
                // Sort the first, the middle and the last item.
                self.get(l);
                self.get(u);
                if self.before(-1, -2, self.cost(-1)) {
                    self.set(l, u);
                } else {
                    self.pop(2);
                }
                if u - l == 1 {
                    break;
                }
                let mut i = l + (u - l) / 2;
                self.get(i);
                let cost = self.cost(-1);
                self.get(l);
                if self.before(-2, -1, cost) {
                    self.set(i, l);
                } else {
                    self.pop(1);
                    self.get(u);
                    if self.before(-1, -2, cost) {
                        self.set(i, u);
                    } else {
                        self.pop(2);
                    }
                }
                if u - l == 2 {
                    break;
                }
                // The middle one is the pivot; it waits at `u - 1`. Every
                // comparison below is with it.
                self.get(i);
                let cost = self.cost(-1);
                ffi::lua_pushvalue(self.state, -1);
                self.get(u - 1);
                self.set(i, u - 1);
                i = l;
                let mut j = u - 1;
                loop {
                    loop {
                        i += 1;
                        self.get(i);
                        if !self.before(-1, -2, cost) {
                            break;
                        }
                        if i >= u {
                            host::raise_at_caller(self.state, INVALID_ORDER);
                        }
                        self.pop(1);
                    }
                    loop {
                        j -= 1;
                        self.get(j);
                        if !self.before(-3, -1, cost) {
                            break;
                        }
                        if j <= l {
                            host::raise_at_caller(self.state, INVALID_ORDER);
                        }
                        self.pop(1);
                    }
                    if j < i {
                        self.pop(3);
                        break;
                    }
                    self.set(i, j);
                }
                self.get(u - 1);
                self.get(i);
                self.set(u - 1, i);
                // The smaller half first, the larger one in the next round.
                if i - l < u - i {
                    self.range(l, i - 1);
                    l = i + 1;
                } else {
                    self.range(i + 1, u);
                    u = i - 1;
                }
            }
        }
    }
}

/// LuaJIT's `LJ_ERR_TABSORT`.
const INVALID_ORDER: &str = "invalid order function for sorting";

#[cfg(test)]
#[path = "sort_tests.rs"]
mod tests;
