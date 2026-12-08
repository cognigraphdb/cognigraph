//! A script's errors locate it as `script:LINE:`: the chunk has a fixed name,
//! so no message carries the engine's own source path or line, whatever the
//! kind of error and wherever in the script it is raised.

use cognigraph_lua::LuaEngine;

fn error(script: &str) -> String {
    let engine = LuaEngine::new().unwrap();
    engine.execute(script).unwrap_err().to_string()
}

fn assert_no_engine_path(message: &str) {
    assert!(!message.contains(".rs"), "{message}");
    assert!(!message.contains("cognigraph-lua"), "{message}");
}

#[test]
fn a_syntax_error_on_line_1_names_the_script() {
    let message = error("return (");
    assert_no_engine_path(&message);
    assert!(message.starts_with("syntax error: script:1: "), "{message}");
}

#[test]
fn a_syntax_error_on_a_later_line_names_that_line() {
    let message = error("local a = 1\nlocal b = 2\nlocal = 3");
    assert_no_engine_path(&message);
    assert!(message.starts_with("syntax error: script:3: "), "{message}");
}

#[test]
fn a_runtime_error_on_line_2_names_the_script() {
    let message = error("local t = nil\nreturn t.x");
    assert_no_engine_path(&message);
    assert!(
        message.starts_with("runtime error: script:2: "),
        "{message}"
    );
}

#[test]
fn an_error_inside_a_function_the_script_defines_names_its_line() {
    let message = error("local function f(t)\n  return t.x\nend\nreturn f(nil)");
    assert_no_engine_path(&message);
    assert!(message.contains("in function <script:1>"), "{message}");
    assert!(
        message.starts_with("runtime error: script:2: "),
        "{message}"
    );
}

#[test]
fn an_error_the_script_raises_carries_its_line_and_traceback() {
    let message = error("local x = 1\nerror(\"boom\")");
    assert_no_engine_path(&message);
    let mut lines = message.lines();
    assert_eq!(lines.next(), Some("runtime error: script:2: boom"));
    assert!(
        lines.any(|line| line.trim() == "script:2: in main chunk"),
        "{message}"
    );
}
