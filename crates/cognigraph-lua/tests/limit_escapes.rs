//! CG-204: nothing a script can write keeps running past its limits.
//!
//! Every case runs on its own thread under a wall-clock bound, because the
//! defects this file guards against do not fail: they never return.

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use cognigraph_lua::{LuaEngine, LuaExecutionControl};
use cognigraph_query::ExecutionBudget;
use serde_json::{Value, json};

const BOUND: Duration = Duration::from_secs(10);

/// Run `script` to completion, engine drop included, or report that it was
/// still running at the bound.
fn run(control: LuaExecutionControl, script: &str) -> Result<Result<Value, String>, String> {
    let (done, finished) = mpsc::channel();
    let source = script.to_string();
    thread::spawn(move || {
        let engine = LuaEngine::with_control(control).expect("engine");
        let result = engine.execute(&source).map_err(|error| error.to_string());
        // Finalizers run here; a result is reported only after they have.
        drop(engine);
        let _ = done.send(result);
    });
    finished
        .recv_timeout(BOUND)
        .map_err(|_| format!("still running after {BOUND:?}: {script}"))
}

fn limited(instructions: u32) -> LuaExecutionControl {
    let control = LuaExecutionControl::default();
    let engine = LuaEngine::with_control(control.clone()).expect("engine");
    engine.set_instruction_limit(instructions);
    control
}

fn stop_error(control: LuaExecutionControl, script: &str) -> String {
    match run(control, script) {
        Ok(Err(error)) => error,
        Ok(Ok(value)) => panic!("{script} returned {value} instead of stopping"),
        Err(hung) => panic!("{hung}"),
    }
}

#[test]
fn garbage_collector_controls_are_not_reachable() {
    let value = run(
        limited(1_000_000),
        r#"return {
            type(newproxy), type(collectgarbage), type(gcinfo),
            type(rawget(_G, "newproxy")), type(getfenv(0).collectgarbage),
            type(_G["gcinfo"]),
        }"#,
    )
    .unwrap()
    .unwrap();
    assert_eq!(value, json!(["nil", "nil", "nil", "nil", "nil", "nil"]));
}

/// LuaJIT runs `__gc` with hooks off. Only `newproxy` gave a script an
/// object whose finalizer it could write.
#[test]
fn a_script_cannot_install_a_finalizer() {
    for script in [
        // Collected while the script runs.
        "local p = newproxy(true)\n\
         getmetatable(p).__gc = function() while true do end end\n\
         p = nil\n\
         collectgarbage()\n\
         return 'returned'",
        // Collected when the engine is dropped, after the result is out.
        "local p = newproxy(true)\n\
         getmetatable(p).__gc = function() while true do end end\n\
         return 'returned'",
        // A table finalizer must stay inert, as in Lua 5.1.
        "setmetatable({}, {__gc = function() while true do end end})\n\
         local junk = {} for i = 1, 20000 do junk[i % 50 + 1] = {i} end\n\
         error('reached the end')",
    ] {
        let error = stop_error(limited(1_000_000), script);
        assert!(
            error.contains("nil value") || error.contains("reached the end"),
            "{script}: {error}"
        );
    }
}

#[test]
fn a_stop_raised_inside_a_coroutine_reaches_the_host() {
    for script in [
        // The reported case: every stop lands inside a fresh coroutine.
        "while true do\n\
           coroutine.resume(coroutine.create(function() while true do end end))\n\
         end",
        // A reference taken before the loop is the guarded function too.
        "local resume, create = coroutine.resume, coroutine.create\n\
         while true do resume(create(function() while true do end end)) end",
        // Each level swallows what the level below it raised.
        "local function level(depth)\n\
           return coroutine.create(function()\n\
             while true do\n\
               if depth > 0 then coroutine.resume(level(depth - 1)) end\n\
             end\n\
           end)\n\
         end\n\
         while true do coroutine.resume(level(6)) end",
        // wrap raises in its caller; a protected call must not keep it.
        "while true do\n\
           pcall(coroutine.wrap(function() while true do end end))\n\
         end",
        "while true do\n\
           xpcall(coroutine.wrap(function() while true do end end), function(e) return e end)\n\
         end",
        // A resumed coroutine that itself resumes inside a protected call.
        "while true do\n\
           coroutine.resume(coroutine.create(function()\n\
             pcall(function()\n\
               coroutine.resume(coroutine.create(function() while true do end end))\n\
             end)\n\
             while true do end\n\
           end))\n\
         end",
        // The stop arrives while the main chunk only collects results.
        "local caught = {}\n\
         while true do\n\
           caught[#caught % 8 + 1] = select(2, coroutine.resume(coroutine.create(function()\n\
             local n = 0 for i = 1, 5000 do n = n + i end\n\
           end)))\n\
         end",
    ] {
        let started = Instant::now();
        let error = stop_error(limited(10_000), script);
        assert!(error.contains("instruction limit"), "{script}: {error}");
        assert!(started.elapsed() < Duration::from_secs(5), "{script}");
    }
}

#[test]
fn the_time_budget_stops_a_loop_of_coroutines() {
    let control = LuaExecutionControl::new(ExecutionBudget {
        time_budget_ms: Some(150),
        ..ExecutionBudget::default()
    });
    let engine = LuaEngine::with_control(control.clone()).expect("engine");
    engine.set_instruction_limit(u32::MAX);
    let started = Instant::now();
    let error = stop_error(
        control,
        "while true do coroutine.resume(coroutine.create(function() while true do end end)) end",
    );
    assert!(error.contains("time budget"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn cancellation_stops_a_loop_of_coroutines() {
    let control = LuaExecutionControl::default();
    let engine = LuaEngine::with_control(control.clone()).expect("engine");
    engine.set_instruction_limit(u32::MAX);
    let canceller = control.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        canceller.cancel();
    });
    let error = stop_error(
        control,
        "while true do coroutine.resume(coroutine.create(function() while true do end end)) end",
    );
    assert!(error.contains("cancelled"), "{error}");
}

/// The guard changes nothing a script can observe while it is within limits.
#[test]
fn resume_keeps_its_results_when_nothing_was_stopped() {
    let value = run(
        limited(1_000_000),
        r##"
        local out = {}
        local co = coroutine.create(function(a, b)
            local c = coroutine.yield(a + b, nil, "third")
            local d, e = coroutine.yield()
            return c, d, e, nil
        end)
        out.first = {select("#", coroutine.resume(co, 2, 3)), coroutine.resume(coroutine.create(function() end))}
        out.empty_yield = select("#", coroutine.resume(co, "c"))
        local results = {coroutine.resume(co, "d", "e")}
        out.returned = {select("#", coroutine.resume(coroutine.create(function() return 1, nil, nil end))), results[2], results[3], results[4]}
        out.status = coroutine.status(co)
        out.dead = {coroutine.resume(co)}
        out.string_error = {coroutine.resume(coroutine.create(function() error("boom", 0) end))}
        local marker = {code = 7}
        local ok, raised = coroutine.resume(coroutine.create(function() error(marker) end))
        out.table_error = {ok, raised == marker, raised.code}
        out.not_a_thread = {pcall(coroutine.resume, 5)}
        out.not_a_thread[2] = type(out.not_a_thread[2])
        local gen = coroutine.wrap(function() for i = 1, 3 do coroutine.yield(i) end end)
        out.wrapped = {gen(), gen(), gen()}
        out.inside = coroutine.wrap(function() return coroutine.running() ~= nil end)()
        return out
        "##,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        value,
        json!({
            "first": [4, true],
            "empty_yield": 1,
            "returned": [4, "c", "d", "e"],
            "status": "dead",
            "dead": [false, "cannot resume dead coroutine"],
            "string_error": [false, "boom"],
            "table_error": [false, true, 7],
            "not_a_thread": [false, "string"],
            "wrapped": [1, 2, 3],
            "inside": true,
        })
    );
}

/// A stopped engine starts the next execution with fresh limits.
#[test]
fn the_engine_is_usable_after_a_stop_inside_a_coroutine() {
    let (done, finished) = mpsc::channel();
    thread::spawn(move || {
        let engine = LuaEngine::new().unwrap();
        engine.set_instruction_limit(10_000);
        let stopped = engine
            .execute(
                "while true do \
                   coroutine.resume(coroutine.create(function() while true do end end)) \
                 end",
            )
            .map_err(|error| error.to_string());
        let next = engine
            .execute(
                "return select(2, coroutine.resume(coroutine.create(function() return 42 end)))",
            )
            .map_err(|error| error.to_string());
        let _ = done.send((stopped, next));
    });
    let (stopped, next) = finished
        .recv_timeout(BOUND)
        .expect("the first script must stop");
    assert!(stopped.unwrap_err().contains("instruction limit"));
    assert_eq!(next.unwrap(), json!(42));
}

/// The one userdata a script can hold is a host error caught by `pcall`.
/// Its metatable is closed, so it cannot be given a finalizer either.
#[tokio::test(flavor = "multi_thread")]
async fn a_caught_host_error_has_no_writable_metatable() {
    let backend = std::sync::Arc::new(cognigraph_core::contract::NoAccessBackend::default());
    let handle = tokio::runtime::Handle::current();
    let value = tokio::task::spawn_blocking(move || {
        LuaEngine::with_backend_mode(backend, handle, false)
            .unwrap()
            .execute(
                r#"local ok, caught = pcall(graph.query, "RETURN 1")
                   local written = pcall(function()
                       getmetatable(caught).__gc = function() while true do end end
                   end)
                   return {ok, type(caught), type(getmetatable(caught)), written,
                           (pcall(setmetatable, caught, {}))}"#,
            )
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(value, json!([false, "userdata", "boolean", false, false]));
}
