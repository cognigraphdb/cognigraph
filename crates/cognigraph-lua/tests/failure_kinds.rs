//! A failed script reports why it failed as a typed cause, so a host can
//! tell the script's own mistakes from faults of the engine or the store.

use std::sync::Arc;
use std::time::Duration;

use cognigraph_core::{CogniGraphError, GraphBackend};
use cognigraph_lua::{LuaEngine, LuaExecutionControl, ScriptFailure, ScriptStop};
use cognigraph_native::NativeBackend;
use cognigraph_query::{ExecutionBudget, ExecutionError};
use serde_json::json;

/// Run `script` on a Native store holding `vecs/v` and classify its failure.
async fn failure(script: &str, allow_writes: bool, control: LuaExecutionControl) -> ScriptFailure {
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
        engine.set_instruction_limit(50_000);
        let error = engine.execute(&script).unwrap_err();
        ScriptFailure::of(&error)
    })
    .await
    .unwrap()
}

async fn of(script: &str) -> ScriptFailure {
    failure(script, false, LuaExecutionControl::default()).await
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

#[tokio::test(flavor = "multi_thread")]
async fn errors_the_script_raises_or_causes_are_script_failures() {
    for script in [
        r#"error("boom")"#,
        r#"error({code = 1})"#,
        "local t = nil; return t.x",
        r#"return graph.neighbors("vecs/v", "sideways")"#,
        r#"return graph.get_document("vecs")"#,
        r#"return graph.get_document({}, "v")"#,
        "return function() end",
        r#"local ok, e = pcall(graph.neighbors, "vecs/v", "up"); error(e)"#,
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
        engine.set_instruction_limit(u32::MAX);
        ScriptFailure::of(&engine.execute("while true do end").unwrap_err())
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
        engine.set_instruction_limit(u32::MAX);
        ScriptFailure::of(&engine.execute("while true do end").unwrap_err())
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

#[tokio::test(flavor = "multi_thread")]
async fn a_binding_keeps_the_store_error_whole() {
    match of(r#"return graph.traverse("vecs/v", {edge_collection = "links", max_depth = 99})"#)
        .await
    {
        ScriptFailure::Binding { operation, error } => {
            assert_eq!(operation, "graph.traverse");
            assert!(
                matches!(&error, CogniGraphError::ValidationError(m) if m.contains("`max_depth` is 99")),
                "{error:?}"
            );
        }
        other => panic!("{other:?}"),
    }
    match of(r#"return graph.similarity("vecs", {1, 0, 0})"#).await {
        ScriptFailure::Binding { operation, error } => {
            assert_eq!(operation, "graph.similarity");
            assert!(
                matches!(error, CogniGraphError::ValidationError(_)),
                "{error:?}"
            );
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_query_keeps_the_execution_error_whole() {
    for (script, expected) in [
        (
            r#"return graph.query("FOR d IN missing RETURN d")"#,
            "collection",
        ),
        (
            r#"return graph.query("INSERT {a: 1} INTO notes")"#,
            "mutation",
        ),
    ] {
        match of(script).await {
            ScriptFailure::Query { operation, error } => {
                assert_eq!(operation, "graph.query");
                let ok = match expected {
                    "collection" => matches!(error, ExecutionError::CollectionNotFound(_)),
                    _ => matches!(error, ExecutionError::MutationNotAllowed),
                };
                assert!(ok, "{script}: {error:?}");
            }
            other => panic!("{script}: {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_write_names_operation_and_scope() {
    match of(r#"return graph.create_document("notes", {title = "x"})"#).await {
        ScriptFailure::AccessDenied {
            operation,
            required_scope,
        } => {
            assert_eq!(operation, "graph.create_document");
            assert_eq!(required_scope, "documents:write");
        }
        other => panic!("{other:?}"),
    }
}

/// An error raised outside any script call, by the engine itself, is the
/// engine's: a host answers it as its own fault.
#[test]
fn an_error_outside_the_script_is_an_engine_failure() {
    for error in [
        mlua::Error::external("Lua sandbox left `os` reachable"),
        mlua::Error::MemoryError("not enough memory".into()),
        mlua::Error::StackError,
    ] {
        assert!(
            matches!(ScriptFailure::of(&error), ScriptFailure::Engine),
            "{error}"
        );
    }
}
