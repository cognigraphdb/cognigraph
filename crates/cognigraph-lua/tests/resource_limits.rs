//! What a script may consume besides instructions and time: memory, nesting
//! depth and the rows a typed binding returns.

use std::sync::Arc;

use cognigraph_core::{CogniGraphError, CollectionType, GraphBackend};
use cognigraph_lua::{LuaEngine, LuaExecutionControl, ScriptError, ScriptFailure, ScriptStop};
use cognigraph_native::NativeBackend;
use cognigraph_query::ExecutionBudget;
use serde_json::{Value, json};

const MIB: u64 = 1 << 20;

fn engine_with_memory(bytes: Option<u64>) -> LuaEngine {
    let engine = LuaEngine::with_control(LuaExecutionControl::new(ExecutionBudget {
        max_memory_bytes: bytes,
        ..ExecutionBudget::unlimited()
    }))
    .unwrap();
    engine.set_instruction_limit(None);
    engine
}

fn is_memory_stop(error: &ScriptError) -> bool {
    matches!(
        error.failure,
        ScriptFailure::Stopped(ScriptStop::MemoryLimit)
    )
}

#[test]
fn a_script_stops_at_its_memory_ceiling() {
    let engine = engine_with_memory(Some(64 * MIB));
    for script in [
        // One allocation above the ceiling.
        r#"local t = {} for i = 1, 4000 do t[i] = string.rep("x", 1e8) .. i end return #t"#,
        // Many small allocations that add up past it.
        "local t = {} for i = 1, 1e8 do t[i] = {i} end return #t",
        r#"local s = "x" while true do s = s .. s end"#,
    ] {
        let error = engine.execute(script).unwrap_err();
        assert!(is_memory_stop(&error), "{script}: {error}");
        assert!(
            error.to_string().contains("memory limit"),
            "{script}: {error}"
        );
        // What the failed script built is released for the next one.
        assert_eq!(
            engine.execute("return 1 + 1").unwrap(),
            json!(2),
            "{script}"
        );
    }
}

/// A binding that builds its answer in Lua allocates under the same ceiling.
#[tokio::test(flavor = "multi_thread")]
async fn a_ceiling_reached_inside_a_binding_is_the_same_stop() {
    let backend = Arc::new(NativeBackend::new());
    backend
        .ensure_collection("notes", CollectionType::Document)
        .await
        .unwrap();
    backend
        .bulk_insert(
            "notes",
            (0..1_000)
                .map(|n| json!({"_key": format!("k{n}"), "text": format!("{n}{}", "x".repeat(4_096))}))
                .collect(),
        )
        .unwrap();
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let control = LuaExecutionControl::new(ExecutionBudget {
            max_memory_bytes: Some(MIB),
            ..ExecutionBudget::unlimited()
        });
        let engine = LuaEngine::with_backend_control(backend, handle, false, control).unwrap();
        let error = engine
            .execute(r#"return #graph.find_documents("notes", {limit = 1000})"#)
            .unwrap_err();
        assert!(is_memory_stop(&error), "{error}");
        assert_eq!(
            engine
                .execute(r#"return #graph.find_documents("notes", {limit = 10})"#)
                .unwrap(),
            json!(10)
        );
    })
    .await
    .unwrap();
}

#[test]
fn the_default_ceiling_is_the_query_memory_budget() {
    let engine = LuaEngine::new().unwrap();
    engine.set_instruction_limit(None);
    // 1.5 GiB is above the default 1 GiB budget and is refused before it is
    // allocated.
    let error = engine
        .execute(r#"return #string.rep("x", 1.5 * 2^30)"#)
        .unwrap_err();
    assert!(is_memory_stop(&error), "{error}");
}

#[test]
fn a_budget_without_a_memory_cap_sets_no_ceiling() {
    let engine = engine_with_memory(None);
    assert_eq!(
        engine.execute(r#"return #string.rep("x", 1e8)"#).unwrap(),
        json!(100_000_000)
    );
}

#[test]
fn a_ceiling_reached_inside_pcall_still_bounds_the_script() {
    let engine = engine_with_memory(Some(64 * MIB));
    assert_eq!(
        engine
            .execute(r#"local ok = pcall(string.rep, "x", 1e8) return ok"#)
            .unwrap(),
        json!(false)
    );
}

#[test]
fn print_is_not_available() {
    let engine = LuaEngine::new().unwrap();
    assert_eq!(engine.execute("return type(print)").unwrap(), json!("nil"));
}

fn nested_table(depth: usize) -> String {
    format!("local t = 1 for i = 1, {depth} do t = {{t}} end")
}

#[test]
fn a_result_nested_beyond_128_levels_is_refused() {
    let engine = LuaEngine::new().unwrap();
    let shallow = engine
        .execute(&format!("{} return t", nested_table(100)))
        .unwrap();
    assert!(shallow.is_array());
    for script in [
        format!("{} return t", nested_table(200)),
        "local t = {} t[1] = t return t".to_string(),
    ] {
        let error = engine.execute(&script).unwrap_err();
        assert!(
            matches!(error.failure, ScriptFailure::Script),
            "{script}: {error}"
        );
    }
}

fn deep_json(depth: usize) -> Value {
    (0..depth).fold(json!(1), |inner, _| json!({ "n": inner }))
}

#[tokio::test(flavor = "multi_thread")]
async fn bind_variables_and_documents_nested_beyond_128_levels_are_refused() {
    let backend = Arc::new(NativeBackend::new());
    backend
        .ensure_collection("deep", CollectionType::Document)
        .await
        .unwrap();
    // The store keeps no document a binding could read that is deeper
    // still: it refuses one past 100 levels.
    let mut stored = deep_json(101);
    stored["_key"] = json!("d");
    let refused = backend.create_document("deep", stored).await.unwrap_err();
    assert!(
        refused.to_string().contains("deeper than the limit of 100"),
        "{refused}"
    );
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let engine = LuaEngine::with_backend_mode(backend, handle, true).unwrap();
        let deep = nested_table(200);
        for script in [
            format!(r#"{deep} return graph.query("RETURN @v", {{v = t}})"#),
            format!(r#"{deep} return graph.create_document("deep", {{_key = "x", t = t}})"#),
        ] {
            let error = engine.execute(&script).unwrap_err();
            assert!(
                matches!(error.failure, ScriptFailure::Script),
                "{script}: {error}"
            );
        }
    })
    .await
    .unwrap();
}

async fn graph_with_edges(edges: usize) -> Arc<NativeBackend> {
    let backend = Arc::new(NativeBackend::new());
    backend
        .ensure_collection("notes", CollectionType::Document)
        .await
        .unwrap();
    backend
        .ensure_collection("links", CollectionType::Edge)
        .await
        .unwrap();
    for key in ["a", "b", "c"] {
        backend
            .create_document("notes", json!({"_key": key, "title": "alpha"}))
            .await
            .unwrap();
    }
    for n in 0..edges {
        backend
            .upsert_edge(
                "links",
                "notes/a",
                &format!("notes/t{n}"),
                "links",
                json!({}),
            )
            .await
            .unwrap();
    }
    backend
}

fn validation_message(error: &ScriptError) -> Option<String> {
    match &error.failure {
        ScriptFailure::Binding { error, .. } => match &**error {
            CogniGraphError::ValidationError(message) => Some(message.clone()),
            _ => None,
        },
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn row_returning_bindings_refuse_a_limit_above_the_http_cap() {
    let backend = graph_with_edges(3).await;
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let engine = LuaEngine::with_backend(backend, handle).unwrap();
        for (script, expected) in [
            (
                r#"return graph.find_documents("notes", {limit = 1e12})"#,
                "`limit` is 1000000000000; the maximum is 1000",
            ),
            (
                r#"return graph.find_documents("notes", {limit = 1001})"#,
                "`limit` is 1001; the maximum is 1000",
            ),
            (
                r#"return graph.similarity("notes", {1, 0}, {threshold = -1, limit = 1e9})"#,
                "`limit` is 1000000000; the maximum is 1000",
            ),
            (
                r#"return graph.text_search("notes", "alpha", {limit = 1001})"#,
                "`limit` is 1001; the maximum is 1000",
            ),
            (
                r#"return graph.neighbors("notes/a", {edge_collection = "links", limit = 1001})"#,
                "`limit` is 1001; the maximum is 1000",
            ),
        ] {
            let error = engine.execute(script).unwrap_err();
            assert_eq!(
                validation_message(&error).as_deref(),
                Some(expected),
                "{script}: {error}"
            );
        }
        // A limit that is not a whole number at least 1 is refused, never
        // replaced by the default.
        for script in [
            r#"return graph.find_documents("notes", {limit = -1})"#,
            r#"return graph.find_documents("notes", {limit = 1e20})"#,
            r#"return graph.find_documents("notes", {limit = 2.5})"#,
            r#"return graph.find_documents("notes", {limit = "all"})"#,
            r#"return graph.find_documents("notes", {offset = -1})"#,
            r#"return graph.find_documents("notes", {offset = 0.5})"#,
            r#"return graph.similarity("notes", {1, 0}, {limit = 0})"#,
            r#"return graph.neighbors("notes/a", {edge_collection = "links", limit = 0})"#,
        ] {
            let error = engine.execute(script).unwrap_err();
            assert!(
                validation_message(&error)
                    .is_some_and(|m| m.contains("`limit`") || m.contains("`offset`")),
                "{script}: {error}"
            );
        }
        let at_cap = engine
            .execute(r#"return #graph.find_documents("notes", {limit = 1000})"#)
            .unwrap();
        assert_eq!(at_cap, json!(3));
        let all = engine
            .execute(r#"return #graph.neighbors("notes/a", {edge_collection = "links"})"#)
            .unwrap();
        assert_eq!(all, json!(3));
        let first = engine
            .execute(
                r#"return #graph.neighbors("notes/a", {edge_collection = "links", limit = 2})"#,
            )
            .unwrap();
        assert_eq!(first, json!(2));
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn neighbors_refuses_to_cut_a_vertex_with_more_edges_than_the_cap() {
    let backend = graph_with_edges(1_001).await;
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let engine = LuaEngine::with_backend(backend, handle).unwrap();
        let error = engine
            .execute(r#"return graph.neighbors("notes/a", {edge_collection = "links"})"#)
            .unwrap_err();
        let message = validation_message(&error).unwrap_or_else(|| panic!("{error}"));
        assert!(message.contains("more than 1000 edges"), "{message}");
        // Asked for a page, it returns the page.
        assert_eq!(
            engine
                .execute(r#"return #graph.neighbors("notes/a", {edge_collection = "links", limit = 1000})"#)
                .unwrap(),
            json!(1000)
        );
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn row_returning_bindings_respect_the_script_row_budget() {
    let backend = graph_with_edges(3).await;
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let control = LuaExecutionControl::new(ExecutionBudget {
            max_source_rows: Some(2),
            ..ExecutionBudget::default()
        });
        let engine = LuaEngine::with_backend_control(backend, handle, false, control).unwrap();
        for script in [
            r#"return graph.find_documents("notes", {limit = 3})"#,
            r#"return graph.find_documents("notes", {limit = 1, offset = 2})"#,
            r#"return graph.similarity("notes", {1, 0}, {limit = 3})"#,
            r#"return graph.text_search("notes", "alpha", {limit = 3})"#,
            r#"return graph.neighbors("notes/a", {edge_collection = "links", limit = 3})"#,
            r#"return graph.neighbors("notes/a", {edge_collection = "links"})"#,
        ] {
            let error = engine.execute(script).unwrap_err();
            assert!(
                validation_message(&error).is_some_and(|m| m.contains("row budget (2 rows)")),
                "{script}: {error}"
            );
        }
        // A binding's own default is lowered to the budget.
        for script in [
            r#"return #graph.find_documents("notes", {limit = 2})"#,
            r#"return #graph.find_documents("notes")"#,
        ] {
            assert_eq!(engine.execute(script).unwrap(), json!(2), "{script}");
        }
    })
    .await
    .unwrap();
}
