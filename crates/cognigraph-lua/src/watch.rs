//! Ends a script on time that does much work with few instructions.
//!
//! The instruction hook looks every [`HOOK_EVERY`](crate::host::HOOK_EVERY)
//! instructions. One operation of LuaJIT on a text of hundreds of megabytes is
//! one instruction, so a loop of them would go on for up to a minute. Looking
//! more often would cost every script. Instead one thread of the process knows
//! when each running script has to end. At that time, and when a request is
//! dropped, it signals the script's thread, and the handler makes the hook run
//! at the next instruction. LuaJIT allows exactly this: `lua_sethook` can be
//! called from a signal handler, as its command line does for Ctrl-C. A script
//! that ends in time never sees a signal.
//!
//! The signal is `SIGURG`, which does nothing where nobody handles it. When
//! something else in the process does, or the platform has no signals, scripts
//! end with the hook alone.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use mlua::ffi;
use mlua::prelude::*;

use crate::LuaExecutionControl;

/// Between two signals to a script that has not ended. One can get lost: the
/// interpreter may be writing the counter that the handler changes.
const AGAIN: Duration = Duration::from_millis(20);

struct Watched {
    scripts: Vec<Script>,
    /// Numbers the scripts.
    last: u64,
    /// When the watching thread looks next by itself; `None` for never.
    next: Option<Instant>,
    is_running: bool,
}

struct Script {
    number: u64,
    control: LuaExecutionControl,
    deadline: Option<Instant>,
    thread: signal::Thread,
}

static WATCHED: Mutex<Watched> = Mutex::new(Watched {
    scripts: Vec::new(),
    last: 0,
    next: None,
    is_running: false,
});
static CHANGED: Condvar = Condvar::new();

fn watched() -> MutexGuard<'static, Watched> {
    // Nothing in here panics half way.
    WATCHED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A script that runs on this thread, until it is dropped.
pub(crate) struct Watch {
    number: u64,
    /// The script that was running on this thread before.
    outer: *mut ffi::lua_State,
}

impl Watch {
    /// For the next script of `lua`, which has to outlive this. No script of
    /// it is running yet.
    pub(crate) fn new(lua: &Lua, control: &LuaExecutionControl) -> LuaResult<Self> {
        let mut state = std::ptr::null_mut();
        let found = &mut state;
        // SAFETY: only notes the state. Outside of any script it is the main
        // one, which lives as long as `lua`.
        unsafe { lua.exec_raw::<()>((), move |state| *found = state)? };
        Ok(Self::of(state, control))
    }

    fn of(state: *mut ffi::lua_State, control: &LuaExecutionControl) -> Self {
        let deadline = control.deadline();
        let outer = signal::running(state);
        let mut watched = watched();
        watched.last += 1;
        let number = watched.last;
        watched.scripts.push(Script {
            number,
            control: control.clone(),
            deadline,
            thread: signal::this_thread(),
        });
        if !watched.is_running {
            // Without the thread the hook still ends every script.
            let thread = std::thread::Builder::new().name("lua-watch".into());
            watched.is_running = thread.spawn(watch).is_ok();
        } else if control.is_cancelled()
            || deadline.is_some_and(|at| watched.next.is_none_or(|next| at < next))
        {
            CHANGED.notify_one();
        }
        Self { number, outer }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // With the script out of the list its thread gets no new signal, so
        // it may end. One that is on its way finds no script, or another one,
        // which goes on after one more look.
        watched().scripts.retain(|one| one.number != self.number);
        signal::running(self.outer);
    }
}

/// `control` has been cancelled: end its script, if one is running.
pub(crate) fn cancelled(control: &LuaExecutionControl) {
    if watched().scripts.iter().any(|one| one.control.is(control)) {
        CHANGED.notify_one();
    }
}

fn watch() {
    let mut watched = watched();
    loop {
        let now = Instant::now();
        let mut next: Option<Instant> = None;
        for script in &watched.scripts {
            let due = match script.deadline {
                _ if script.control.is_cancelled() => now,
                Some(at) => at,
                None => continue,
            };
            let look = if due <= now {
                script.control.look_now();
                // A store call sees the deadline by itself, and what it
                // writes should not be interrupted.
                if !script.control.is_in_store() {
                    script.thread.interrupt();
                }
                now + AGAIN
            } else {
                due
            };
            next = Some(next.map_or(look, |next| next.min(look)));
        }
        watched.next = next;
        watched = match next {
            Some(at) => {
                let wait = at.saturating_duration_since(now);
                let woken = CHANGED.wait_timeout(watched, wait);
                woken.unwrap_or_else(PoisonError::into_inner).0
            }
            None => CHANGED
                .wait(watched)
                .unwrap_or_else(PoisonError::into_inner),
        };
    }
}

#[cfg(unix)]
mod signal {
    use std::ptr;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicPtr, Ordering, compiler_fence};

    use mlua::ffi;

    thread_local! {
        /// The script that this thread runs. Constant and without a
        /// destructor, so a signal handler can read it.
        static SCRIPT: AtomicPtr<ffi::lua_State> = const { AtomicPtr::new(ptr::null_mut()) };
    }

    /// Set the script this thread runs; gives the one before.
    pub(super) fn running(state: *mut ffi::lua_State) -> *mut ffi::lua_State {
        let before = SCRIPT.with(|script| script.swap(state, Ordering::Relaxed));
        // The handler runs on this thread and has to see it in this order.
        compiler_fence(Ordering::SeqCst);
        before
    }

    pub(super) struct Thread(libc::pthread_t);

    // SAFETY: a thread's identifier may be used from any thread. macOS has it
    // as a pointer, which nothing here follows.
    unsafe impl Send for Thread {}

    pub(super) fn this_thread() -> Thread {
        // SAFETY: always succeeds.
        Thread(unsafe { libc::pthread_self() })
    }

    impl Thread {
        /// The caller holds the list of scripts, so the thread still runs one.
        pub(super) fn interrupt(&self) {
            if has_handler() {
                // SAFETY: the thread has not ended, and has a handler.
                unsafe { libc::pthread_kill(self.0, libc::SIGURG) };
            }
        }
    }

    /// Install the handler once, unless the process has one of its own.
    fn has_handler() -> bool {
        static INSTALLED: OnceLock<bool> = OnceLock::new();
        *INSTALLED.get_or_init(|| {
            // SAFETY: both structures are plain data that `sigaction` reads
            // or fills. The handler does only what a handler may.
            unsafe {
                let mut before: libc::sigaction = std::mem::zeroed();
                if libc::sigaction(libc::SIGURG, ptr::null(), &mut before) != 0
                    || ![libc::SIG_DFL, libc::SIG_IGN].contains(&before.sa_sigaction)
                {
                    return false;
                }
                let mut action: libc::sigaction = std::mem::zeroed();
                let handler: extern "C" fn(libc::c_int) = look_now;
                action.sa_sigaction = handler as libc::sighandler_t;
                // System calls go on, and it runs on the signal stack that
                // Rust gives its threads.
                action.sa_flags = libc::SA_RESTART | libc::SA_ONSTACK;
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(libc::SIGURG, &action, ptr::null_mut()) == 0
            }
        })
    }

    extern "C" fn look_now(_: libc::c_int) {
        let _ = SCRIPT.try_with(|script| {
            let state = script.load(Ordering::Relaxed);
            if !state.is_null() {
                // SAFETY: a script of this state runs on this thread, and
                // `lua_sethook` may interrupt anything it does.
                unsafe { crate::host::hook_every(state, 1) };
            }
        });
    }
}

#[cfg(not(unix))]
mod signal {
    use mlua::ffi;

    pub(super) struct Thread;

    pub(super) fn running(_: *mut ffi::lua_State) -> *mut ffi::lua_State {
        std::ptr::null_mut()
    }

    pub(super) fn this_thread() -> Thread {
        Thread
    }

    impl Thread {
        pub(super) fn interrupt(&self) {}
    }
}

#[cfg(test)]
#[path = "watch_tests.rs"]
mod tests;
