//! A stop reaches the host also where LuaJIT itself loses the error that
//! carries it: in the message handler of `xpcall`, whose errors it replaces
//! by a text of its own, and with no memory left for the error.
//!
//! The scripts of these defects never end, or end the process.

mod support;

use std::time::{Duration, Instant};

use cognigraph_core::contract::NoAccessBackend;
use cognigraph_lua::{LuaEngine, LuaExecutionControl, ScriptFailure, ScriptStop};
use cognigraph_query::ExecutionBudget;
use support::finishes;

#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Instructions,
    Time,
    Cancelled,
}

const ENDS: [End; 3] = [End::Instructions, End::Time, End::Cancelled];

/// Runs a script that only `end` can stop, and gives the stop and the line.
fn run(name: &str, end: End, instructions: u64, script: &str) -> (ScriptStop, Option<u32>) {
    let budget = ExecutionBudget {
        time_budget_ms: Some(if end == End::Time { 1_500 } else { 60_000 }),
        max_memory_bytes: Some(64 << 20),
        ..ExecutionBudget::default()
    };
    let control = LuaExecutionControl::new(budget);
    if end == End::Cancelled {
        let control = control.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1_500));
            control.cancel();
        });
    }
    let script = script.to_string();
    let started = Instant::now();
    let error = finishes(name, Duration::from_secs(20), move || {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let backend = std::sync::Arc::new(NoAccessBackend::default());
        let handle = runtime.handle().clone();
        let engine = LuaEngine::with_backend_control(backend, handle, false, control).unwrap();
        engine.set_instruction_limit((end == End::Instructions).then_some(instructions));
        engine.execute(&script).expect_err("the script has no end")
    });
    assert!(started.elapsed() < Duration::from_secs(15), "{name}");
    match error.failure {
        ScriptFailure::Stopped(stop) => (stop, error.line),
        _ => panic!("{name}: {error}"),
    }
}

fn expected(end: End) -> ScriptStop {
    match end {
        End::Instructions => ScriptStop::InstructionLimit,
        End::Time => ScriptStop::TimeBudget,
        End::Cancelled => ScriptStop::Cancelled,
    }
}

#[test]
fn a_stop_inside_a_message_handler_ends_the_script() {
    for (name, script) in [
        (
            "a handler that does not end",
            "local function h()\nwhile true do end\nend\nwhile true do xpcall(error, h) end",
        ),
        (
            "a handler that calls the library",
            "local function h()\nwhile true do ('x'):rep(9):gsub('x', 'y') end\nend
             while true do xpcall(error, h) end",
        ),
        (
            "a handler in a protected call",
            "local function h()\nwhile true do end\nend
             while true do pcall(xpcall, error, h) end",
        ),
        (
            "a handler in a coroutine",
            "local function h()\nwhile true do end\nend
             while true do coroutine.resume(coroutine.create(function() xpcall(error, h) end)) end",
        ),
        (
            "a handler in a wrapped coroutine",
            "local function h()\nwhile true do end\nend
             while true do pcall(coroutine.wrap(function() xpcall(error, h) end)) end",
        ),
    ] {
        for end in ENDS {
            let name = format!("{name}, {end:?}");
            let (stop, line) = run(&name, end, 10_000_000, script);
            assert_eq!(stop, expected(end), "{name}");
            assert_eq!(line, Some(2), "{name}");
        }
    }
}

/// Every level swallowed the stop of the one below it, and the script went on
/// until the thread's stack was used up.
#[test]
fn nesting_through_message_handlers_ends_at_the_limit() {
    for (name, script) in [
        (
            "coroutines",
            "local wrap, xpcall, error = coroutine.wrap, xpcall, error
             local level
             local function h() level() end
             local function body() while true do xpcall(error, h) end end
             function level() wrap(body)() end
             level()",
        ),
        (
            "text functions",
            "local level
             local function h() level() end
             local function body() while true do xpcall(error, h) end end
             function level() string.gsub('x', 'x', body) end
             level()",
        ),
    ] {
        let error = finishes(name, Duration::from_secs(20), move || {
            let budget = ExecutionBudget {
                time_budget_ms: Some(10_000),
                max_memory_bytes: Some(256 << 20),
                ..ExecutionBudget::default()
            };
            let engine = LuaEngine::with_control(LuaExecutionControl::new(budget)).unwrap();
            engine.execute(script).expect_err(name)
        });
        assert!(
            matches!(error.failure, ScriptFailure::Stopped(ScriptStop::CallDepth)),
            "{name}: {error}"
        );
    }
}

/// With the memory full there is none for the error that carries the stop.
#[test]
fn a_script_with_its_memory_full_still_ends() {
    let script = "
        local pcall, type, object, rep = pcall, type, graph.object, string.rep
        local keep = {} for i = 1, 4096 do keep[i] = false end
        local big, n = {}, 1 for i = 1, 4096 do big[i] = false end
        local t, k = {}, 1
        for i = 1, 2^20 do t[i] = false end
        local function fill() for i = k, 2^20 do t[i] = function() end k = i + 1 end end
        local function short() for i = 1, 2000 do end end
        local function spin() while true do end end
        local at, row = 1, 0
        local function strings()
          for e = 27, 12, -1 do
            while true do
              local ok, s = pcall(rep, 'x', 2^e + n)
              if not ok or n > 4000 then break end
              big[n] = s n = n + 1
            end
          end
        end
        local function step()
          while row < 200 do
            pcall(strings) pcall(fill)
            local ok, e = pcall(object)
            keep[at] = e at = at % 4096 + 1
            ok, e = pcall(short)
            if ok then row = 0 else row = row + 1 end
            if at > 3000 then break end
          end
          while true do pcall(spin) end
        end
        while true do pcall(step) end";
    for end in ENDS {
        let name = format!("memory full, {end:?}");
        let (stop, _) = run(&name, end, 200_000_000, script);
        assert_eq!(stop, expected(end), "{name}");
    }
}

/// The handler itself works as before.
#[test]
fn a_message_handler_still_gets_the_error_and_gives_the_answer() {
    let answer = LuaEngine::new()
        .unwrap()
        .execute(
            "local ok, text = xpcall(function() error('boom', 0) end, function(e) return e .. '!' end)
             local nested, inner = xpcall(error, function() error('again') end)
             local values = { xpcall(function(...) return select('#', ...), ... end, tostring, 1, nil) }
             local caught = { pcall(error, 'x') }
             return { ok, text, nested, type(inner), values[1], values[2], values[3], caught[1], caught[2] }",
        )
        .unwrap();
    let expected = serde_json::json!([false, "boom!", false, "string", true, 2, 1, false, "x"]);
    assert_eq!(answer, expected);
}
