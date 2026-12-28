//! What wakes the thread that ends late scripts. It is one for the process,
//! and any late script keeps it awake, so this is the only test in here.

use std::time::{Duration, Instant};

use cognigraph_lua::{LuaEngine, LuaExecutionControl, ScriptFailure, ScriptStop};
use cognigraph_query::ExecutionBudget;

/// A thousand instructions of it take about nine seconds.
const HEAVY: &str = "local s = (' '):rep(96 * 2^20 - 1) .. '1'
                     while true do local x = s + 0 end";
/// Well before those nine seconds, with room for a machine that stalls.
const SOON: Duration = Duration::from_secs(3);

/// Starts the script; the thread gives why and when it ended.
fn start(control: &LuaExecutionControl) -> std::thread::JoinHandle<(ScriptStop, Instant)> {
    let control = control.clone();
    let script = std::thread::spawn(move || {
        let engine = LuaEngine::with_control(control).unwrap();
        engine.set_instruction_limit(None);
        match engine.execute(HEAVY).unwrap_err().failure {
            ScriptFailure::Stopped(stop) => (stop, Instant::now()),
            other => panic!("{other:?}"),
        }
    });
    // It runs, and the watching thread sleeps.
    std::thread::sleep(Duration::from_millis(300));
    script
}

#[test]
fn a_shorter_budget_and_a_dropped_request_wake_the_watch() {
    let budget = |ms| {
        LuaExecutionControl::new(ExecutionBudget {
            time_budget_ms: ms,
            max_memory_bytes: Some(512 << 20),
            ..ExecutionBudget::default()
        })
    };
    // The first gives the watch nothing to wake up for, the second a time far
    // away.
    let (endless, long) = (budget(None), budget(Some(60_000)));
    let first = start(&endless);
    let second = start(&long);

    let begun = Instant::now();
    let (stop, ended) = start(&budget(Some(600))).join().unwrap();
    assert_eq!(stop, ScriptStop::TimeBudget);
    let took = ended - begun;
    assert!(took < Duration::from_millis(600) + SOON, "{took:?}");

    for (control, script) in [(endless, first), (long, second)] {
        // After a late script the watch stays awake for a moment.
        std::thread::sleep(Duration::from_millis(200));
        let dropped = Instant::now();
        control.cancel();
        let (stop, ended) = script.join().unwrap();
        assert_eq!(stop, ScriptStop::Cancelled);
        assert!(ended - dropped < SOON, "{:?}", ended - dropped);
    }
}
