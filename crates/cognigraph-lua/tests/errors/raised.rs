//! An error that ends the script.

use cognigraph_lua::{LuaEngine, LuaExecutionControl, ScriptFailure, ScriptStop};
use cognigraph_query::ExecutionBudget;
use serde_json::{Value, json};

use super::support::Host;

/// A table is an error value of its own in Lua; its content used to be lost.
#[tokio::test(flavor = "multi_thread")]
async fn a_raised_table_is_kept_as_data() {
    let host = Host::empty();
    for (table, message, data) in [
        (
            r#"{ code = "out_of_stock", message = "nothing left", items = { "a", "b" } }"#,
            "runtime error: nothing left",
            json!({"code": "out_of_stock", "message": "nothing left", "items": ["a", "b"]}),
        ),
        (
            "{ code = 7 }",
            "runtime error: the script raised a table",
            json!({"code": 7}),
        ),
        (
            "{ message = 12 }",
            "runtime error: 12",
            json!({"message": 12}),
        ),
        (
            "{ message = {} }",
            "runtime error: the script raised a table",
            json!({"message": []}),
        ),
        ("{}", "runtime error: the script raised a table", json!([])),
        (
            "graph.object({})",
            "runtime error: the script raised a table",
            json!({}),
        ),
        (
            "setmetatable({ a = 1 }, { __index = { message = 'hidden' }, __tostring = function() error('no') end })",
            "runtime error: the script raised a table",
            json!({"a": 1}),
        ),
    ] {
        let failed = host.error(&format!("local x = 1\nerror({table})")).await;
        assert_eq!(failed.message, message, "{table}");
        assert_eq!(failed.raised.as_deref(), Some(&data), "{table}");
        assert_eq!(failed.line, Some(2), "{table}");
        assert!(matches!(failed.failure, ScriptFailure::Script), "{table}");
    }
}

/// Data that cannot be sent is left out, and the text says why.
#[tokio::test(flavor = "multi_thread")]
async fn a_raised_table_without_a_json_form_says_so() {
    let host = Host::empty();
    for (script, why) in [
        (
            "error({ message = 'bad', f = print or error })",
            "runtime error: bad (its data is left out: `data.f` ",
        ),
        (
            "local t = { message = 'round' } t.t = t error(t)",
            "runtime error: round (its data is left out: ",
        ),
        (
            "error({ message = 'big', text = ('x'):rep(70000) })",
            "runtime error: big (its data is left out: 700",
        ),
    ] {
        let failed = host.error(script).await;
        assert!(failed.message.starts_with(why), "{script}: {failed}");
        assert_eq!(failed.raised, None, "{script}");
        assert!(failed.message.len() < 500, "{failed}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn any_other_value_reads_as_what_it_is() {
    let host = Host::empty();
    for (script, message) in [
        ("error()", "runtime error: nil"),
        // Lua counts a number as text and puts the place in front of it.
        ("error(12)", "runtime error: script:1: 12"),
        ("error(1.5, 0)", "runtime error: 1.5"),
        ("error(true)", "runtime error: true"),
        ("error(graph.null)", "runtime error: the script raised null"),
        (
            "error(function() end)",
            "runtime error: the script raised a function",
        ),
        (
            "error('text\\nof two lines', 0)",
            "runtime error: text\nof two lines",
        ),
        ("error('\\255', 0)", "runtime error: \u{fffd}"),
    ] {
        let failed = host.error(script).await;
        assert_eq!(failed.message, message, "{script}");
        assert_eq!((failed.raised, failed.line), (None, Some(1)), "{script}");
    }
}

/// A script decides how long its text is; the answer has a limit.
#[tokio::test(flavor = "multi_thread")]
async fn a_very_long_text_is_cut_at_a_character() {
    let host = Host::empty();
    for script in [
        "error(('x'):rep(1000000), 0)",
        "error('a' .. ('é'):rep(500000), 0)",
        "error({ message = ('x'):rep(1000000) })",
    ] {
        let failed = host.error(script).await;
        assert!(failed.message.len() < 70_000, "{}", failed.message.len());
        assert!(failed.message.contains('…'));
    }
}

/// An error of the engine's own kind that a script raises by its text.
#[tokio::test(flavor = "multi_thread")]
async fn text_like_a_limit_is_not_a_limit() {
    let host = Host::empty();
    for script in [
        "error('not enough memory', 0)",
        "error('Script exceeded time budget', 0)",
    ] {
        let failed = host.error(script).await;
        assert!(
            matches!(failed.failure, ScriptFailure::Script),
            "{script}: {:?}",
            failed.failure
        );
    }
}

/// A script that is stopped says where it was, also inside a coroutine and
/// in a function that a library function called. They run at the same time,
/// each long enough to be in its loop by then also on a machine that stalls.
#[test]
fn a_stop_has_a_line() {
    let running = [
        ("local n = 0\nwhile true do n = n + 1 end", 2),
        (
            "local step = coroutine.wrap(function()\n\n while true do end\nend)\nstep()",
            3,
        ),
        (
            "local co = coroutine.create(function()\n while true do end\nend)\ncoroutine.resume(co)\nreturn 1",
            2,
        ),
        (
            "local r = ('a'):gsub('a', function()\n while true do end\nend)\nreturn r",
            2,
        ),
        (
            "local x = 1\nlocal s = ('a'):rep(100000)\nlocal m = s:match('.-.-.-.-b')\nreturn m",
            3,
        ),
    ]
    .map(|(script, line)| {
        let control = LuaExecutionControl::new(ExecutionBudget {
            time_budget_ms: Some(1_500),
            ..ExecutionBudget::default()
        });
        let failed = std::thread::spawn(move || {
            let engine = LuaEngine::with_control(control).unwrap();
            // A loop could reach it before its time is up.
            engine.set_instruction_limit(None);
            engine.execute(script).expect_err(script)
        });
        (script, line, failed)
    });
    for (script, line, failed) in running {
        let failed = failed.join().unwrap();
        assert!(
            matches!(
                failed.failure,
                ScriptFailure::Stopped(ScriptStop::TimeBudget)
            ),
            "{script}: {:?}",
            failed.failure
        );
        assert_eq!(failed.line, Some(line), "{script}");
    }
}

/// The place of one run is not the place of the next.
#[test]
fn an_engine_forgets_where_the_last_script_failed() {
    let engine = cognigraph_lua::LuaEngine::new().unwrap();
    engine.set_instruction_limit(Some(100_000));
    let first = engine.execute("\n\n\nwhile true do end").unwrap_err();
    assert_eq!(first.line, Some(4));
    let second = engine.execute("return {}, 1").unwrap_err();
    assert_eq!((second.line, second.traceback), (None, None));
    assert_eq!(engine.execute("return 1").unwrap(), Value::from(1));
}
