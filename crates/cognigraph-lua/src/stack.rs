//! The stack a script runs on.
//!
//! A library function that calls back into the script (`string.gsub`,
//! `pcall`, `table.sort`, a coroutine) keeps its frame on the thread's own
//! stack until the script returns. LuaJIT does not count those levels, and a
//! thread that runs out of stack ends the whole process. So a script gets a
//! stack of its own, of a known size, and the execution control measures
//! what is left of it: neither the caller's stack nor what a level costs on
//! this platform or in this build decides whether that is safe.

/// What calls that nest through library functions may use.
const FOR_CALLS: usize = 5 << 20;

/// What is kept for the function called last: a query or a store call at the
/// deepest level has more than a worker thread's whole stack. The levels a
/// script can add between two measurements come out of it too; that is at
/// most a few hundred kilobytes, because no library function leads to another
/// one without a Lua instruction in between, which the hook sees, or without
/// measuring by itself.
const RESERVED: usize = 3 << 20;

/// Run `script` on a new stack, which is released afterwards. Only the pages
/// that are used take memory.
pub(crate) fn run<T>(script: impl FnOnce() -> T) -> T {
    stacker::grow(FOR_CALLS + RESERVED, script)
}

/// Whether the calls have used what they may. Only for code inside [`run`].
pub(crate) fn is_used_up() -> bool {
    stacker::remaining_stack().is_some_and(|left| left < RESERVED)
}
