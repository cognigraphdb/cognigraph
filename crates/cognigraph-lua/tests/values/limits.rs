//! A few lines of Lua can stand for any amount of JSON, because one table or
//! text may be used many times. Writing it out keeps to the script's limits.
//!
//! The values are far past each limit, but small enough (at most 300 MB) that
//! a lost limit fails the test instead of taking the machine's memory.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use cognigraph_lua::{LuaEngine, LuaExecutionControl, ScriptFailure, ScriptStop};
use cognigraph_query::ExecutionBudget;
use serde_json::{Value, json};

/// Two million values from 20 tables.
const DOUBLING: &str = "local t = { 1 } for i = 1, 20 do t = { t, t } end return t";
/// 200 MB of text from a megabyte.
const SHARED_TEXT: &str = r#"local s = ("x"):rep(2^20) local t = {}
    for i = 1, 200 do t[i] = s end return t"#;

fn control(time_ms: Option<u64>, bytes: Option<u64>) -> LuaExecutionControl {
    LuaExecutionControl::new(ExecutionBudget {
        time_budget_ms: time_ms,
        max_memory_bytes: bytes,
        ..ExecutionBudget::default()
    })
}

/// Runs on a thread of its own: without the limits it would never return.
fn run(control: LuaExecutionControl, script: &str) -> Result<Value, ScriptFailure> {
    let (sender, receiver) = mpsc::channel();
    let script = script.to_string();
    std::thread::spawn(move || {
        let engine = LuaEngine::with_control(control).unwrap();
        engine.set_instruction_limit(100_000_000);
        let answer = engine.execute(&script);
        let _ = sender.send(answer.map_err(|error| ScriptFailure::of(&error)));
    });
    receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("the script went on past its limits")
}

fn stop(answer: Result<Value, ScriptFailure>) -> ScriptStop {
    match answer {
        Err(ScriptFailure::Stopped(stop)) => stop,
        Err(other) => panic!("stopped by something else: {other:?}"),
        Ok(_) => panic!("not stopped"),
    }
}

#[test]
fn writing_out_a_result_stops_at_the_time_budget() {
    let from = Instant::now();
    let stopped = stop(run(control(Some(50), None), DOUBLING));
    assert_eq!(stopped, ScriptStop::TimeBudget);
    assert!(
        from.elapsed() < Duration::from_secs(10),
        "{:?}",
        from.elapsed()
    );
}

#[test]
fn writing_out_a_result_stops_at_the_memory_ceiling() {
    for script in [DOUBLING, SHARED_TEXT] {
        let stopped = stop(run(control(None, Some(8 << 20)), script));
        assert_eq!(stopped, ScriptStop::MemoryLimit, "{script}");
    }
}

#[test]
fn writing_out_a_result_stops_when_the_request_is_gone() {
    let control = control(None, None);
    let cancel = control.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        cancel.cancel();
    });
    assert_eq!(stop(run(control, DOUBLING)), ScriptStop::Cancelled);
}

/// The same for what a binding is given, and `pcall` cannot swallow the time.
#[tokio::test(flavor = "multi_thread")]
async fn writing_out_an_argument_stops_as_well() {
    let backend = std::sync::Arc::new(cognigraph_native::NativeBackend::new());
    for (time, bytes, expected) in [
        (Some(50), None, ScriptStop::TimeBudget),
        (None, Some(8 << 20), ScriptStop::MemoryLimit),
    ] {
        let backend = backend.clone();
        let handle = tokio::runtime::Handle::current();
        let work = tokio::task::spawn_blocking(move || {
            let control = control(time, bytes);
            let engine = LuaEngine::with_backend_control(backend, handle, true, control).unwrap();
            let script = DOUBLING.replace(
                "return t",
                r#"local ok, e = pcall(graph.query, "RETURN 1", { t = t })
                   while not ok and TIMED do end
                   error(e)"#,
            );
            let script = script.replace("TIMED", if time.is_some() { "true" } else { "false" });
            ScriptFailure::of(&engine.execute(&script).unwrap_err())
        });
        let failure = tokio::time::timeout(Duration::from_secs(30), work)
            .await
            .expect("the script went on past its limits")
            .unwrap();
        assert_eq!(stop(Err(failure)), expected);
    }
}

/// What fits is not refused: the measure is the one of a query's results.
#[test]
fn a_result_within_the_ceiling_is_returned() {
    let script = "local t = {} for i = 1, 20000 do t[i] = { id = i, name = 'n' .. i } end return t";
    let rows = run(control(None, Some(64 << 20)), script).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 20_000);
    assert_eq!(rows[19_999], json!({"id": 20_000, "name": "n20000"}));
}
