//! Text counted and cut by character.

#[path = "support/mod.rs"]
mod support;

use std::time::{Duration, Instant};

use cognigraph_lua::{LuaEngine, LuaExecutionControl, ScriptFailure, ScriptStop};
use cognigraph_query::ExecutionBudget;
use serde_json::{Value, json};

fn answer(script: &str) -> Value {
    match LuaEngine::new().unwrap().execute(script) {
        Ok(value) => value,
        Err(error) => panic!("{script}: {error}"),
    }
}

#[test]
fn text_is_counted_by_character() {
    let cases = [
        (r#"utf8.len("")"#, json!(0)),
        (r#"utf8.len("Graph é theory")"#, json!(14)),
        (r#"utf8.len("漢字🙂")"#, json!(3)),
        // As the string library does, it takes a number for its text.
        ("utf8.len(1234)", json!(4)),
    ];
    for (call, expected) in cases {
        assert_eq!(answer(&format!("return {call}")), expected, "{call}");
    }
}

#[test]
fn text_is_cut_by_character() {
    let cases = [
        ("1, 7", "Graph é"),
        ("7", "é theory"),
        ("7, 7", "é"),
        ("-6", "theory"),
        ("-8, -7", "é "),
        ("0, 5", "Graph"),
        ("3, 2", ""),
        ("20", ""),
        ("1, 1000", "Graph é theory"),
        // Beyond every integer, on every processor.
        ("1, math.huge", "Graph é theory"),
        ("1, 2^63", "Graph é theory"),
        ("7, 1e300", "é theory"),
        ("math.huge", ""),
        ("-math.huge, 5", "Graph"),
        ("1, -math.huge", ""),
    ];
    for (positions, expected) in cases {
        let script = format!(r#"return utf8.sub("Graph é theory", {positions})"#);
        assert_eq!(answer(&script), json!(expected), "{positions}");
    }
    // What the byte positions of the string library do to it.
    let error = LuaEngine::new()
        .unwrap()
        .execute(r#"return { title = ("Graph é theory"):sub(1, 7) }"#)
        .unwrap_err();
    assert!(error.message.contains("not valid UTF-8"), "{error}");
    assert!(error.message.contains("title"), "{error}");
}

#[test]
fn the_characters_can_be_walked() {
    let script = r#"
        local seen = {}
        for character in ("a\0é漢🙂"):gmatch(utf8.charpattern) do seen[#seen + 1] = character end
        return seen"#;
    assert_eq!(answer(script), json!(["a", "\0", "é", "漢", "🙂"]));
}

#[test]
fn text_that_is_not_utf8_is_said_to_be() {
    // As in Lua 5.3, which makes `len` a test of the text.
    assert_eq!(
        answer(r#"local none, at = utf8.len("ab\195"); return { none == nil, at }"#),
        json!([true, 3])
    );
    let refused = [
        (r#"utf8.sub("ab\195", 1)"#, "not valid UTF-8"),
        (r#"utf8.sub("ab")"#, "bad argument #2 to 'sub'"),
        ("utf8.len({})", "string expected, got table"),
        ("utf8.len()", "bad argument #1 to 'len'"),
        (r#"utf8.len("ab", 1)"#, "counts the whole text"),
    ];
    for (call, message) in refused {
        let error = LuaEngine::new()
            .unwrap()
            .execute(&format!("return {call}, 1"))
            .unwrap_err();
        assert!(error.message.contains(message), "{call}: {error}");
        assert_eq!(error.line, Some(1), "{call}");
    }
}

/// It works in Rust, where the instruction hook never fires.
#[test]
fn long_text_does_not_outlast_the_time_budget() {
    let elapsed = support::finishes("utf8", Duration::from_secs(30), || {
        let engine = LuaEngine::with_control(LuaExecutionControl::new(ExecutionBudget {
            time_budget_ms: Some(300),
            ..ExecutionBudget::default()
        }))
        .unwrap();
        let started = Instant::now();
        let error = engine
            .execute(
                r#"local text = ("é"):rep(2000000)
                while true do utf8.len(text); utf8.sub(text, -2) end"#,
            )
            .unwrap_err();
        assert!(
            matches!(
                error.failure,
                ScriptFailure::Stopped(ScriptStop::TimeBudget)
            ),
            "{error}"
        );
        started.elapsed()
    });
    assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
}
