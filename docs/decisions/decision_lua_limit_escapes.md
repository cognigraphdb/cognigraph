# Decision: a Lua script has no finalizers, and a stop inside a coroutine is raised again

Status: accepted and implemented 2026-12-04 for [CG-204](../issues/CG-204.md).

## Context

A script's instruction limit, its time budget and its cancellation all arrive
through one count hook, which stops the script by unwinding to the host. Two
ordinary constructs ran outside it:

- LuaJIT switches hooks off while a `__gc` finalizer runs. `newproxy(true)`
  gave a script a userdata whose finalizer it could write, so a loop in a
  finalizer never stopped. Collected at engine drop, it ran after the result
  had already been returned.
- mlua lets the unwind pass `pcall` and `xpcall`, but `coroutine.resume` is
  LuaJIT's own. It caught the unwind and returned it to the script as
  `false, <error>`. A loop that resumes a fresh spinning coroutine each time
  therefore never ended.

Both were reproduced. Each pinned a blocking thread for the life of the
process, for any caller allowed to run a script.

## Decision

1. **No script-written finalizers.** `newproxy` is removed. It was the only
   way to create one: tables have no finalizers in Lua 5.1, and the host
   hands scripts tables and functions. The one userdata a script can hold, a
   host error caught by `pcall`, has a closed metatable; a test pins that.
2. **No collector controls.** `collectgarbage` and `gcinfo` are removed with
   it. A script has no need to start, stop or tune the collector, and
   `collectgarbage("stop")` is a way to grow memory without bound.
3. **Fail closed.** The three names join the forbidden globals, so engine
   construction fails if any is reachable, and the pinned-globals test fails
   if a dependency update brings one back.
4. **`coroutine.resume` asks before it returns.** The engine replaces it with
   a function that calls the original and then checks the execution control.
   If the script was stopped (limit, time budget or cancellation), the stop
   is raised again in the resuming thread, and so on outward until it leaves
   the main chunk. The original stays in a closure; without `debug` no script
   can read it.
5. **`coroutine.wrap` is left alone.** It raises a coroutine's error in its
   caller, where the stop passes protected calls and meets the guard at any
   enclosing `resume`.
6. **Rejected: firing the hook on every instruction once stopped.** It would
   also end the loop, but it changes hook settings from inside the hook and
   still lets each coroutine level run one more step. The guard is decided
   by the control's state alone.
7. **Rejected: a watchdog that abandons the thread.** A thread running Lua
   cannot be stopped from outside without killing the process. A killable
   worker process is a larger change; the remaining gaps that would justify
   it (memory, time inside C functions) are [CG-129](../issues/CG-129.md).

## Consequences

- Scripts that called `collectgarbage`, `gcinfo` or `newproxy` now fail with
  "attempt to call a nil value". None of the documented examples did.
- `coroutine.resume` returns exactly what it returned before while the
  script is within its limits, including the `false, message` of an ordinary
  error. Its "bad argument" message for a non-thread now names the wrapper.
- The hook still does not fire inside C functions; a long pattern match is
  not interrupted ([CG-129](../issues/CG-129.md)).
