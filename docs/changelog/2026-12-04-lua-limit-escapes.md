# v2.7.65 — Lua limits hold in finalizers and coroutines

- Date: 2026-12-04
- Status: v2.7.65
- Kind: Security fix

## Changes

[CG-204](../issues/CG-204.md) is resolved under the
[Lua limit escapes decision](../decisions/decision_lua_limit_escapes.md).

A script's instruction limit, time budget and cancellation arrive through
one hook, and two ordinary constructs ran outside it. A loop in a `__gc`
finalizer never stopped, because LuaJIT runs finalizers with hooks off. A
loop that resumed a fresh spinning coroutine each time never ended, because
`coroutine.resume` handed the stop back to the script as an ordinary error.
Either kept a blocking thread and one core busy for the life of the process,
for any caller allowed to run a script.

- `newproxy`, `collectgarbage` and `gcinfo` are no longer in the script
  environment, and the engine refuses to start if one is reachable. A script
  can no longer write a finalizer.
- `coroutine.resume` raises a resource stop again in the thread that resumed
  the coroutine, so the stop reaches the host from any depth of coroutines
  and protected calls.

**Behaviour change:** a script that calls `collectgarbage`, `gcinfo` or
`newproxy` fails with "attempt to call a nil value". `coroutine.resume`
returns what it did before while the script is within its limits.

## Verification

`cargo fmt --all -- --check`, both Clippy gates with `-D warnings`,
`cargo test --workspace` (940 passed, 2 ignored) and
`cargo test --workspace --features enterprise` (1,172 passed, 2 ignored)
pass; the suites ran on a tree that also held the CG-231 change of v2.7.66.
The new tests in `crates/cognigraph-lua/tests/limit_escapes.rs` run every
case under a 10-second bound that includes the engine drop.

Live, on a Community release build over HTTP: both finalizer scripts and
both coroutine loops posted to `/api/lua/execute` came back as errors in
under 2 ms, an ordinary coroutine script returned its result, and the health
route answered throughout.

Not run: the UI, Native storage modes, Helm, Docker and the advisory scan,
none of which this change touches. Time spent inside C functions and memory
growth are still outside the hook ([CG-129](../issues/CG-129.md)).
