use std::sync::mpsc;
use std::time::{Duration, Instant};

use cognigraph_query::ExecutionBudget;

use super::signal;
use crate::host::{HOOK_EVERY, Meter};
use crate::{LuaEngine, LuaExecutionControl, ScriptFailure, ScriptStop};

/// One round of this loop takes about 20 ms in a debug and in a release build,
/// so a thousand instructions of it take several seconds.
const HEAVY: &str = "local s = (' '):rep(32 * 2^20 - 1) .. '1'
                     while true do local x = s + 0 end";

fn control(ms: Option<u64>) -> LuaExecutionControl {
    LuaExecutionControl::new(ExecutionBudget {
        time_budget_ms: ms,
        max_memory_bytes: Some(256 << 20),
        ..ExecutionBudget::default()
    })
}

fn engine(control: &LuaExecutionControl) -> LuaEngine {
    let engine = LuaEngine::with_control(control.clone()).unwrap();
    engine.set_instruction_limit(None);
    engine
}

/// How the script ended, and when.
fn stop(engine: &LuaEngine, script: &str) -> (ScriptStop, Instant) {
    let error = engine.execute(script).expect_err(script);
    match error.failure {
        ScriptFailure::Stopped(stop) => (stop, Instant::now()),
        _ => panic!("{script}: {error}"),
    }
}

#[test]
fn a_loop_of_long_operations_ends_with_the_time_budget() {
    for (name, script) in [
        ("arithmetic", HEAVY.to_string()),
        (
            "in a coroutine",
            HEAVY.replace("while true do", "coroutine.wrap(function() while true do") + " end)()",
        ),
        (
            "a stop that is swallowed",
            "local s = (' '):rep(32 * 2^20 - 1) .. '1'
             local function work() local x = s + 0 end
             while true do xpcall(work, work) end"
                .into(),
        ),
        // Without one instruction between the calls, so the hook does not help.
        (
            "library functions that call library functions",
            "local s = ('x'):rep(64 * 2^20) local t = {}
             for i = 1, 200000 do t[i] = s end
             while true do pcall(table.sort, t, string.upper) end"
                .into(),
        ),
    ] {
        let started = Instant::now();
        let (reason, ended) = stop(&engine(&control(Some(500))), &script);
        assert_eq!(reason, ScriptStop::TimeBudget, "{name}");
        let late = (ended - started).saturating_sub(Duration::from_millis(500));
        assert!(late < Duration::from_millis(1_500), "{name}: {late:?} late");
    }
}

#[test]
fn a_loop_of_long_operations_ends_with_its_request() {
    // With no time budget only the cancellation can end it.
    for ms in [None, Some(60_000)] {
        let control = control(ms);
        let request = control.clone();
        let dropped = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            request.cancel();
            Instant::now()
        });
        let (reason, ended) = stop(&engine(&control), HEAVY);
        assert_eq!(reason, ScriptStop::Cancelled);
        let late = ended - dropped.join().unwrap();
        assert!(late < Duration::from_millis(1_500), "{late:?} late");
    }
}

#[test]
fn each_of_many_scripts_ends_at_its_own_time() {
    let budgets = [900, 300, 600, 100];
    let ended: Vec<_> = budgets
        .map(|ms| {
            std::thread::spawn(move || {
                let started = Instant::now();
                let (reason, ended) = stop(&engine(&control(Some(ms))), HEAVY);
                (reason, ended - started)
            })
        })
        .into_iter()
        .map(|script| script.join().unwrap())
        .collect();
    for (ms, (reason, after)) in budgets.into_iter().zip(ended) {
        assert_eq!(reason, ScriptStop::TimeBudget);
        let late = after.checked_sub(Duration::from_millis(ms));
        assert!(
            late.is_some_and(|late| late < Duration::from_millis(1_500)),
            "{ms} ms: {after:?}"
        );
    }
}

/// A signal that comes when its script has ended finds another one, or none.
#[test]
fn a_late_signal_does_not_end_the_next_script() {
    let count = "local n = 0 for i = 1, 200000 do n = n + 1 end return n";
    let control = control(Some(60_000));
    let engine = engine(&control);
    let (thread, script) = mpsc::channel();
    let (done, is_done) = mpsc::channel::<()>();
    let signals = std::thread::spawn(move || {
        let thread: signal::Thread = script.recv().unwrap();
        let mut sent = 0;
        while is_done.try_recv() == Err(mpsc::TryRecvError::Empty) {
            thread.interrupt();
            sent += 1;
            std::thread::sleep(Duration::from_micros(50));
        }
        sent
    });
    thread.send(signal::this_thread()).unwrap();
    for _ in 0..200 {
        assert_eq!(engine.execute(count).unwrap(), 200_000);
        // Outside of a script the handler finds none.
        std::thread::sleep(Duration::from_micros(100));
    }
    done.send(()).unwrap();
    assert!(signals.join().unwrap() > 100);
    // A script that goes on is looked at every instruction only once.
    assert_eq!(engine.execute(count).unwrap(), 200_000);
    assert_eq!(engine.instructions_between_looks(), i32::from(HOOK_EVERY));
}

/// Between two library functions there may be no instruction, so the second
/// one looks by itself.
#[test]
fn a_call_from_a_library_function_looks_at_once() {
    let control = control(None);
    let meter = Meter::new(control.clone());
    control.cancel();
    assert!(meter.call().is_ok(), "the next look is not due");
    control.look_now();
    assert!(meter.call().is_err());
}

/// The state of a script that has ended may be closed.
#[test]
fn a_script_that_has_ended_is_forgotten() {
    let control = control(None);
    let mut outer = 0_u8;
    let state = (&raw mut outer).cast();
    let forget = std::ptr::null_mut();
    assert_eq!(signal::running(state), forget);
    for script in ["return 1", "error('no')", "while true do end"] {
        let engine = engine(&control);
        engine.set_instruction_limit(Some(100_000));
        let _ = engine.execute(script);
        // The one that was running before is running again.
        assert_eq!(signal::running(state), state, "{script}");
    }
    signal::running(forget);
}

#[test]
fn a_script_is_watched_only_while_it_runs() {
    let control = control(Some(60_000));
    let watched = |control: &LuaExecutionControl| {
        let watched = super::watched();
        watched.scripts.iter().any(|one| one.control.is(control))
    };
    let engine = engine(&control);
    for script in ["return 1", "error('no')", "return ("] {
        let _ = engine.execute(script);
        assert!(!watched(&control), "{script}");
    }
    // Nobody waits for a script that is not there.
    control.cancel();
    assert!(engine.execute("return 1").is_err());
    assert!(!watched(&control));
}
