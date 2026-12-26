//! Library functions that work without a Lua instruction end with the
//! script's limits too.

mod support;

use std::time::{Duration, Instant};

use cognigraph_lua::{LuaEngine, LuaExecutionControl, ScriptFailure, ScriptStop};
use cognigraph_query::ExecutionBudget;
use support::finishes;

/// How the script ended and how long after its start.
fn run(name: &'static str, control: LuaExecutionControl, script: &str) -> (ScriptStop, Duration) {
    let script = script.to_string();
    finishes(name, Duration::from_secs(30), move || {
        let engine = LuaEngine::with_control(control).unwrap();
        engine.set_instruction_limit(None);
        let started = Instant::now();
        let error = engine.execute(&script).expect_err(name);
        let elapsed = started.elapsed();
        match error.failure {
            ScriptFailure::Stopped(stop) => (stop, elapsed),
            _ => panic!("{name}: {error}"),
        }
    })
}

fn time_budget(ms: u64) -> LuaExecutionControl {
    LuaExecutionControl::new(ExecutionBudget {
        time_budget_ms: Some(ms),
        max_memory_bytes: Some(256 << 20),
        ..ExecutionBudget::default()
    })
}

#[test]
fn a_tostring_that_leads_back_to_itself_ends() {
    for (name, script) in [
        (
            "itself",
            "return tostring(setmetatable({}, { __tostring = tostring }))",
        ),
        (
            "through __call",
            "local t = {} setmetatable(t, { __call = tostring, __tostring = t }) return tostring(t)",
        ),
        (
            "two values in turn",
            "local a, b = {}, {}
             setmetatable(a, { __tostring = function() return tostring(b) end })
             setmetatable(b, { __tostring = function() return tostring(a) end })
             return tostring(a)",
        ),
        (
            "from a coroutine that is protected",
            "local t = setmetatable({}, { __tostring = tostring })
             while true do pcall(coroutine.wrap(tostring), t) end",
        ),
    ] {
        let (stop, elapsed) = run(name, time_budget(200), script);
        assert_eq!(stop, ScriptStop::TimeBudget, "{name}");
        assert!(elapsed < Duration::from_secs(5), "{name}: {elapsed:?}");
    }
}

/// One sort of strings that share a long beginning takes far longer than the
/// budget, and no Lua instruction runs while it does: many times what `run`
/// waits for. How late it ends says little here, because a comparison by
/// `string.find` takes most of a second when it is not optimized.
#[test]
fn one_sort_ends_with_the_time_budget() {
    let long = "local a, b = ('x'):rep(3e7) .. 'a', ('x'):rep(3e7) .. 'b'
                local t = {} for i = 1, 60000 do t[i] = i % 2 == 0 and a or b end";
    for (name, script) in [
        ("long strings", format!("{long} table.sort(t)")),
        (
            "a library function as the comparison",
            format!("{long} table.sort(t, string.find)"),
        ),
        (
            "many numbers, sorted again and again",
            "local t = {} for i = 1, 300000 do t[i] = i * 7919 % 300007 end
             while true do table.sort(t) end"
                .into(),
        ),
    ] {
        let (stop, _) = run(name, time_budget(300), &script);
        assert_eq!(stop, ScriptStop::TimeBudget, "{name}");
    }
}

/// One call that works in C for as long as its arguments say.
#[test]
fn one_call_ends_with_the_time_budget() {
    for (name, script) in [
        (
            "a long replacement of captures",
            "return (string.gsub(('x'):rep(5000), '(y*)x', ('%1'):rep(2e7)))",
        ),
        (
            "a long replacement of long captures",
            "return (string.gsub(('x'):rep(50) .. ('y'):rep(1e6), 'x()', ('%0'):rep(2e7)))",
        ),
        (
            "a long class",
            "return string.find(('x'):rep(100000), '[' .. ('a'):rep(1e7) .. ']')",
        ),
        (
            "a long class at a frontier",
            "return string.find(('x'):rep(100000), '%f[' .. ('a'):rep(1e7) .. ']')",
        ),
        (
            "a long class that repeats",
            "return string.find(('x'):rep(100000), '[' .. ('a'):rep(1e7) .. 'x]*y')",
        ),
        (
            "a long class that repeats as little as it can",
            "return string.find(('x'):rep(100000), '[' .. ('a'):rep(1e7) .. 'x]-y')",
        ),
        (
            "a capture compared again and again",
            "return string.find(('x'):rep(4e7), '^(x-)%1y')",
        ),
        (
            "an insertion far below the table",
            "table.insert({}, -2147483647, 1)",
        ),
        (
            "insertions at the front of a long table",
            "local t = {} for i = 1, 3e6 do t[i] = i end
             while true do table.insert(t, 1, 0) end",
        ),
    ] {
        let (stop, elapsed) = run(name, time_budget(500), script);
        assert_eq!(stop, ScriptStop::TimeBudget, "{name}");
        assert!(elapsed < Duration::from_secs(4), "{name}: {elapsed:?}");
    }
}

#[test]
fn a_dropped_request_ends_a_sort() {
    let control = time_budget(25_000);
    let cancelling = control.clone();
    let waiting = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        cancelling.cancel();
    });
    let (stop, elapsed) = run(
        "cancelled",
        control,
        "local a, b = ('x'):rep(3e7) .. 'a', ('x'):rep(3e7) .. 'b'
         local t = {} for i = 1, 60000 do t[i] = i % 2 == 0 and a or b end table.sort(t)",
    );
    waiting.join().unwrap();
    assert_eq!(stop, ScriptStop::Cancelled);
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
}
