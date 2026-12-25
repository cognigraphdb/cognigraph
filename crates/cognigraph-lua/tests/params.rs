//! What a caller gives a script: the global `params`.

use cognigraph_lua::{LuaEngine, LuaExecutionControl, ScriptError, ScriptFailure, ScriptStop};
use cognigraph_query::ExecutionBudget;
use serde_json::{Value, json};

fn run(script: &str, params: Value) -> Result<Value, ScriptError> {
    LuaEngine::new().unwrap().execute_with(script, &params)
}

#[test]
fn any_json_value_arrives_as_it_is() {
    let values = [
        json!({ "key": "p-1", "limit": 3, "score": 0.5, "whole": 1.0, "deep": { "list": [1, [2, { "a": true }]] } }),
        json!([1, "two", 3.5, false]),
        json!("text with \"quotes\", ]] and é"),
        json!(7),
        json!(1.5),
        json!(false),
        json!([]),
        json!({}),
        json!({ "none": null, "list": [null, 1], "empty": [], "object": {} }),
        json!({ "big": 9_007_199_254_740_993_i64, "small": i64::MIN, "large": u64::MAX }),
        json!({ "": 1, "end": 2, "a b": 3 }),
    ];
    for params in values {
        let back = run("return params", params.clone()).unwrap();
        // As text too: 1 and 1.0 are different numbers.
        assert_eq!(back.to_string(), params.to_string());
    }
}

/// A script can ask for a name that nobody gave.
#[test]
fn without_any_it_is_an_empty_object() {
    let script = "return { kind = type(params), limit = params.limit or 10, same = params }";
    let expected = json!({ "kind": "table", "limit": 10, "same": {} });
    assert_eq!(run(script, Value::Null).unwrap(), expected);
    assert_eq!(LuaEngine::new().unwrap().execute(script).unwrap(), expected);
}

#[test]
fn a_null_inside_is_the_null_value() {
    let host = "return params.none ~= nil and params.missing == nil and not params.none.x";
    let failed = run(host, json!({ "none": null })).unwrap_err();
    assert!(failed.message.contains("index"), "{failed}");
    let script = "return { params.none ~= nil, params.missing == nil }";
    assert_eq!(
        run(script, json!({ "none": null })).unwrap(),
        json!([true, true])
    );
}

/// What is given is a value and never a part of the script.
#[test]
fn text_is_not_run() {
    let text = "\"); error('run') --";
    assert_eq!(
        run("return params.v", json!({ "v": text })).unwrap(),
        json!(text)
    );
}

#[test]
fn each_run_has_its_own() {
    let engine = LuaEngine::new().unwrap();
    let script = "local got = params.n; params = nil; return got";
    for n in [1, 2] {
        let answer = engine.execute_with(script, &json!({ "n": n })).unwrap();
        assert_eq!(answer, json!(n));
    }
    assert_eq!(engine.execute("return params").unwrap(), json!({}));
}

#[test]
fn they_count_toward_the_memory_of_the_script() {
    let control = LuaExecutionControl::new(ExecutionBudget {
        max_memory_bytes: Some(2 << 20),
        ..ExecutionBudget::default()
    });
    let engine = LuaEngine::with_control(control).unwrap();
    let text = |size: usize| json!({ "text": "x".repeat(size) });
    let failed = engine.execute_with("return 1", &text(4 << 20)).unwrap_err();
    assert!(
        matches!(
            failed.failure,
            ScriptFailure::Stopped(ScriptStop::MemoryLimit)
        ),
        "{failed}"
    );
    // And do not stay behind.
    for _ in 0..5 {
        let answer = engine.execute_with("return #params.text", &text(1 << 20));
        assert_eq!(answer.unwrap(), json!(1 << 20));
    }
}
