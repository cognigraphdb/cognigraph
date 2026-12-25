//! A failed script reports why it failed as a typed cause, so a host can
//! tell the script's own mistakes from faults of the engine or the store.

use std::sync::Arc;
use std::time::Duration;

use cognigraph_core::{CogniGraphError, GraphBackend};
use cognigraph_lua::{LuaEngine, LuaExecutionControl, ScriptError, ScriptFailure, ScriptStop};
use cognigraph_native::NativeBackend;
use cognigraph_query::ExecutionBudget;
use serde_json::json;

/// Run `script` on a Native store holding `vecs/v` and give its failure.
async fn failure(script: &str, allow_writes: bool, control: LuaExecutionControl) -> ScriptError {
    let backend = Arc::new(NativeBackend::new());
    backend
        .create_document("vecs", json!({"_key": "v", "embedding": [1.0, 0.0]}))
        .await
        .unwrap();
    let handle = tokio::runtime::Handle::current();
    let script = script.to_string();
    tokio::task::spawn_blocking(move || {
        let engine =
            LuaEngine::with_backend_control(backend, handle, allow_writes, control).unwrap();
        engine.set_instruction_limit(Some(50_000));
        engine.execute(&script).unwrap_err()
    })
    .await
    .unwrap()
}

async fn of(script: &str) -> ScriptFailure {
    failure(script, false, LuaExecutionControl::default())
        .await
        .failure
}

#[tokio::test(flavor = "multi_thread")]
async fn text_that_does_not_parse_is_a_syntax_failure() {
    for script in ["return (", "local = 1", "end"] {
        assert!(
            matches!(of(script).await, ScriptFailure::Syntax),
            "{script}"
        );
    }
}

/// More values than fit on the Lua stack are refused like any two are.
#[tokio::test(flavor = "multi_thread")]
async fn any_number_of_results_but_one_is_a_script_failure() {
    for (count, said) in [
        (2, "2 values"),
        (7_000, "7000 values"),
        (7_990, "thousands of values"),
        (7_999, "thousands of values"),
    ] {
        let script =
            format!("local t = {{}} for i = 1, {count} do t[i] = 's' .. i end return unpack(t)");
        let control = LuaExecutionControl::default();
        let error = failure(&script, false, control).await;
        assert!(matches!(error.failure, ScriptFailure::Script), "{error:?}");
        let text = format!("the script returned {said}, but a script gives one value");
        assert!(error.message.contains(&text), "{count}: {}", error.message);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn errors_the_script_raises_or_causes_are_script_failures() {
    for script in [
        r#"error("boom")"#,
        r#"error({code = 1})"#,
        "error()",
        "local t = nil; return t.x",
        r#"return graph.get_document("vecs")"#,
        r#"return graph.get_document({}, "v")"#,
        "return function() end",
        r#"local ok, e = pcall(graph.get_document, "vecs"); error(e)"#,
    ] {
        let failure = of(script).await;
        assert!(
            matches!(failure, ScriptFailure::Script),
            "{script}: {failure:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_names_its_limit() {
    assert!(matches!(
        of("while true do end").await,
        ScriptFailure::Stopped(ScriptStop::InstructionLimit)
    ));
    // A stop the script tried to catch is still the stop.
    assert!(matches!(
        of("local ok = pcall(function() while true do end end); error('caught')").await,
        ScriptFailure::Stopped(ScriptStop::InstructionLimit)
    ));

    let timed = LuaExecutionControl::new(ExecutionBudget {
        time_budget_ms: Some(50),
        ..ExecutionBudget::default()
    });
    let backend = Arc::new(NativeBackend::new());
    let handle = tokio::runtime::Handle::current();
    let stop = tokio::task::spawn_blocking(move || {
        let engine = LuaEngine::with_backend_control(backend, handle, false, timed).unwrap();
        engine.set_instruction_limit(None);
        engine.execute("while true do end").unwrap_err().failure
    })
    .await
    .unwrap();
    assert!(
        matches!(stop, ScriptFailure::Stopped(ScriptStop::TimeBudget)),
        "{stop:?}"
    );

    let cancelled = LuaExecutionControl::default();
    let canceller = cancelled.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        canceller.cancel();
    });
    let backend = Arc::new(NativeBackend::new());
    let handle = tokio::runtime::Handle::current();
    let stop = tokio::task::spawn_blocking(move || {
        let engine = LuaEngine::with_backend_control(backend, handle, false, cancelled).unwrap();
        engine.set_instruction_limit(None);
        engine.execute("while true do end").unwrap_err().failure
    })
    .await
    .unwrap();
    assert!(
        matches!(stop, ScriptFailure::Stopped(ScriptStop::Cancelled)),
        "{stop:?}"
    );
}

/// The texts a stop has always had are kept.
#[test]
fn a_stop_reads_as_before() {
    assert_eq!(
        ScriptStop::InstructionLimit.to_string(),
        "Script exceeded instruction limit"
    );
    assert_eq!(
        ScriptStop::TimeBudget.to_string(),
        "Script exceeded time budget"
    );
    assert_eq!(
        ScriptStop::Cancelled.to_string(),
        "Script execution cancelled"
    );
}

/// A budget past the end of the clock never runs out, and is no error.
#[test]
fn an_endless_time_budget_is_no_limit() {
    let engine = LuaEngine::with_control(LuaExecutionControl::new(ExecutionBudget {
        time_budget_ms: Some(u64::MAX),
        ..ExecutionBudget::default()
    }))
    .unwrap();
    assert_eq!(engine.execute("return 7").unwrap(), json!(7));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_binding_keeps_the_error_whole() {
    for (script, operation, expected) in [
        (
            r#"return graph.traverse("vecs/v", {edge_collection = "links", max_depth = 99})"#,
            "graph.traverse",
            "`max_depth` is 99; the maximum is 10",
        ),
        (
            r#"return graph.neighbors("vecs/v", {direction = "sideways"})"#,
            "graph.neighbors",
            r#"`direction` must be "outbound" or "inbound" or "any", not "sideways""#,
        ),
        (
            r#"return graph.similarity("vecs", {1, 0, 0})"#,
            "graph.similarity",
            "dimension",
        ),
        (
            r#"return graph.query("FOR d IN")"#,
            "graph.query",
            "expected",
        ),
    ] {
        match of(script).await {
            ScriptFailure::Binding {
                operation: of,
                error,
            } => {
                assert_eq!(of, operation);
                let CogniGraphError::ValidationError(text) = &*error else {
                    panic!("{script}: {error:?}");
                };
                assert!(text.contains(expected), "{script}: {text}");
            }
            other => panic!("{script}: {other:?}"),
        }
    }
    match of(r#"return graph.query("FOR d IN missing RETURN d")"#).await {
        ScriptFailure::Binding { error, .. } => assert!(
            matches!(&*error, CogniGraphError::CollectionNotFound(name) if name == "missing"),
            "{error:?}"
        ),
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_write_names_operation_and_scope() {
    for (script, called) in [
        (
            r#"return graph.create_document("notes", {title = "x"})"#,
            "graph.create_document",
        ),
        // Before anything is said about the arguments.
        ("return graph.create_document()", "graph.create_document"),
        (
            r#"return graph.query("INSERT {a: 1} INTO notes")"#,
            "graph.query",
        ),
    ] {
        match of(script).await {
            ScriptFailure::AccessDenied {
                operation,
                required_scope,
            } => {
                assert_eq!(operation, called);
                assert_eq!(required_scope, "documents:write");
            }
            other => panic!("{other:?}"),
        }
    }
}
