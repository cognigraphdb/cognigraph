//! A script's errors locate it as `script:LINE:`, and the error says the line
//! by itself: the chunk has a fixed name, so no message carries the engine's
//! own source path or line, whatever the kind of error and wherever in the
//! script it is raised.

use cognigraph_lua::{LuaEngine, ScriptError};

fn error(script: &str) -> ScriptError {
    let engine = LuaEngine::new().unwrap();
    let error = engine.execute(script).unwrap_err();
    for text in [Some(&error.message), error.traceback.as_ref()]
        .into_iter()
        .flatten()
    {
        assert!(!text.contains(".rs"), "{text}");
        assert!(!text.contains("library"), "{text}");
        assert!(!text.contains("cognigraph-lua"), "{text}");
    }
    assert!(!error.message.contains("stack traceback"), "{error}");
    error
}

#[test]
fn a_syntax_error_names_its_line() {
    let failed = error("return (");
    assert!(
        failed.message.starts_with("syntax error: script:1: "),
        "{failed}"
    );
    assert_eq!((failed.line, failed.traceback), (Some(1), None));
    let failed = error("local a = 1\nlocal b = 2\nlocal = 3");
    assert!(
        failed.message.starts_with("syntax error: script:3: "),
        "{failed}"
    );
    assert_eq!(failed.line, Some(3));
}

#[test]
fn a_runtime_error_names_its_line() {
    let failed = error("local t = nil\nreturn t.x");
    assert!(
        failed.message.starts_with("runtime error: script:2: "),
        "{failed}"
    );
    assert_eq!(failed.line, Some(2));
}

#[test]
fn the_traceback_holds_the_functions_of_the_script() {
    let failed = error("local function f(t)\n  return t.x\nend\nlocal x = f(nil)\nreturn x");
    assert!(
        failed.message.starts_with("runtime error: script:2: "),
        "{failed}"
    );
    assert_eq!(failed.line, Some(2));
    assert_eq!(
        failed.traceback.as_deref(),
        Some("script:2: in local 'f'\nscript:4: in main chunk")
    );
}

#[test]
fn an_error_the_script_raises_carries_its_line() {
    let failed = error("local x = 1\nerror(\"boom\")");
    assert_eq!(failed.message, "runtime error: script:2: boom");
    assert_eq!(failed.line, Some(2));
    assert_eq!(failed.traceback.as_deref(), Some("script:2: in main chunk"));
}

/// Text raised without a position, and values that have none, still have the
/// line of the call that raised them.
#[test]
fn an_error_without_a_position_has_the_line_it_was_raised_on() {
    for script in [
        "local x = 1\nerror('boom', 0)",
        "local x = 1\nerror({ code = 1 })",
        "local x = 1\nerror()",
        "local x = 1\nerror(7)",
    ] {
        assert_eq!(error(script).line, Some(2), "{script}");
    }
}

/// `error(text, 2)` blames the caller, and the caller's line is given.
#[test]
fn a_blamed_caller_is_the_line() {
    let failed =
        error("local function check(x)\n  if not x then error('no x', 2) end\nend\ncheck(nil)");
    assert_eq!(failed.message, "runtime error: script:4: no x");
    assert_eq!(failed.line, Some(4));
}

/// Text that is raised again gets the new place in front of it. The line is
/// the one it came from.
#[test]
fn an_error_raised_again_has_the_line_it_came_from() {
    for script in [
        "local step = coroutine.wrap(function()\n  error('inside')\nend)\nstep()",
        "local ok, e = pcall(function()\n  error('inside')\nend)\nerror(e)",
    ] {
        let failed = error(script);
        assert_eq!(
            failed.message, "runtime error: script:4: script:2: inside",
            "{script}"
        );
        assert_eq!(failed.line, Some(2), "{script}");
    }
}

#[test]
fn a_deep_traceback_is_cut_and_not_the_message() {
    let failed = error("local function f(n)\n  f(n + 1)\n  return n\nend\nf(1)");
    assert!(failed.message.len() < 1_000, "{failed}");
    assert!(failed.message.contains("stack overflow"), "{failed}");
    let traceback = failed.traceback.unwrap_or_default();
    assert!(traceback.lines().count() < 100, "{traceback}");
}
