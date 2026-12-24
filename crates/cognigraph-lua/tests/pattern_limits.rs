//! A string pattern call is stopped by the time budget and by cancellation,
//! however long its matching would run.
//!
//! Every case runs on its own thread under a wall-clock bound: an unbounded
//! matcher does not fail, it never returns.

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use cognigraph_lua::{LuaEngine, LuaExecutionControl, ScriptFailure, ScriptStop};
use cognigraph_query::ExecutionBudget;
use serde_json::{Value, json};

const BOUND: Duration = Duration::from_secs(10);

/// Backtracks through on the order of 2000^5 positions: hours of work for a
/// matcher that cannot be interrupted.
const SUBJECT: &str = "local s = string.rep('a', 2000) ";
const PATTERN: &str = "'.-.-.-.-.-b'";

fn run(control: LuaExecutionControl, script: &str) -> Result<Result<Value, String>, String> {
    let (done, finished) = mpsc::channel();
    let source = script.to_string();
    thread::spawn(move || {
        let engine = LuaEngine::with_control(control).expect("engine");
        engine.set_instruction_limit(u32::MAX);
        let result = engine.execute(&source).map_err(|error| error.to_string());
        let _ = done.send(result);
    });
    finished
        .recv_timeout(BOUND)
        .map_err(|_| format!("still running after {BOUND:?}: {script}"))
}

fn stop_error(control: LuaExecutionControl, script: &str) -> String {
    match run(control, script) {
        Ok(Err(error)) => error,
        Ok(Ok(value)) => panic!("{script} returned {value} instead of stopping"),
        Err(hung) => panic!("{hung}"),
    }
}

fn budget(ms: u64) -> LuaExecutionControl {
    LuaExecutionControl::new(ExecutionBudget {
        time_budget_ms: Some(ms),
        ..ExecutionBudget::default()
    })
}

/// One script per pattern function, each wrapped in `pcall` so that a stop
/// the script could catch would let it return.
fn calls() -> Vec<(&'static str, String)> {
    vec![
        (
            "find",
            format!("{SUBJECT} pcall(string.find, s, {PATTERN}) return 'caught'"),
        ),
        (
            "match",
            format!("{SUBJECT} pcall(string.match, s, {PATTERN}) return 'caught'"),
        ),
        (
            "gmatch",
            format!(
                "{SUBJECT} pcall(function() for m in s:gmatch({PATTERN}) do end end) return 'caught'"
            ),
        ),
        (
            "gsub",
            format!("{SUBJECT} pcall(string.gsub, s, {PATTERN}, 'x') return 'caught'"),
        ),
        (
            "method",
            format!("{SUBJECT} pcall(function() return s:find({PATTERN}) end) return 'caught'"),
        ),
        (
            "coroutine",
            format!(
                "{SUBJECT} coroutine.resume(coroutine.create(function() s:match({PATTERN}) end)) return 'caught'"
            ),
        ),
        (
            "wrap",
            format!(
                "{SUBJECT} pcall(coroutine.wrap(function() s:gsub({PATTERN}, '') end)) return 'caught'"
            ),
        ),
    ]
}

#[test]
fn the_time_budget_stops_every_pattern_function() {
    for (name, script) in calls() {
        let started = Instant::now();
        let error = stop_error(budget(200), &script);
        assert!(error.contains("time budget"), "{name}: {error}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{name} stopped only after {:?}",
            started.elapsed()
        );
    }
}

#[test]
fn cancellation_stops_every_pattern_function() {
    for (name, script) in calls() {
        let control = LuaExecutionControl::default();
        let canceller = control.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            canceller.cancel();
        });
        let error = stop_error(control, &script);
        assert!(error.contains("cancelled"), "{name}: {error}");
    }
}

#[test]
fn a_replacement_function_is_still_under_the_time_budget() {
    let error = stop_error(
        budget(200),
        "local s = string.rep('a', 100) return (s:gsub('a', function() while true do end end))",
    );
    assert!(error.contains("time budget"), "{error}");
}

/// As in LuaJIT, an error is located at the line that called the function,
/// except after a tail call, which leaves no calling line.
#[test]
fn pattern_errors_keep_the_script_position() {
    let engine = LuaEngine::new().unwrap();
    let error = engine
        .execute("\nlocal r = string.find('a', '%') return r")
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("script:2: malformed pattern (ends with '%')"),
        "{error}"
    );
    assert!(matches!(ScriptFailure::of(&error), ScriptFailure::Script));
    for script in [
        "local ok, e = pcall(function() local r = ('a'):match('(') return r end) return e",
        "local ok, e = pcall(function() local r = ('a'):gsub('a', '%2') return r end) return e",
        "local ok, e = pcall(function() for m in ('a'):gmatch('[a') do end end) return e",
        "local ok, e = pcall(function() local r = ('a'):gmatch() return r end) return e",
    ] {
        let message = engine.execute(script).unwrap();
        let message = message.as_str().unwrap();
        assert!(message.starts_with("script:1: "), "{script}: {message}");
    }
    assert_eq!(
        engine
            .execute("local ok, e = pcall(string.gsub, 'a', 'a', function() error({code = 7}) end) return e.code")
            .unwrap(),
        json!(7)
    );
}

#[test]
fn gsub_builds_results_past_its_buffer() {
    let engine = LuaEngine::new().unwrap();
    let result = engine
        .execute(
            "local out, n = string.rep('ab', 50000):gsub('b', '%0%0') \
             return {#out, n, out:sub(1, 6), out:sub(-3), select(2, out:gsub('bb', ''))}",
        )
        .unwrap();
    assert_eq!(result, json!([150_000, 50_000, "abbabb", "abb", 50_000]));
}

#[test]
fn gsub_output_counts_against_the_memory_ceiling() {
    let engine = LuaEngine::with_control(LuaExecutionControl::new(ExecutionBudget {
        max_memory_bytes: Some(8 << 20),
        ..ExecutionBudget::unlimited()
    }))
    .unwrap();
    engine.set_instruction_limit(u32::MAX);
    let error = engine
        .execute("local s = string.rep('a', 2000) return #s:gsub('a', string.rep('b', 100000))")
        .unwrap_err();
    assert!(
        matches!(
            ScriptFailure::of(&error),
            ScriptFailure::Stopped(ScriptStop::MemoryLimit)
        ),
        "{error}"
    );
    assert_eq!(
        engine.execute("return (('abc'):gsub('b', 'x'))").unwrap(),
        json!("axc")
    );
}

#[test]
fn gsub_keeps_pieces_larger_than_its_buffer() {
    let engine = LuaEngine::new().unwrap();
    let result = engine
        .execute(
            "local rest = string.rep('x', 100000):gsub('^x', 'y') \
             local big = ('ab'):gsub('a', string.rep('z', 70000)) \
             return {#rest, rest:sub(1, 2), #big, big:sub(-2)}",
        )
        .unwrap();
    assert_eq!(result, json!([100_000, "yx", 70_001, "zb"]));
}
