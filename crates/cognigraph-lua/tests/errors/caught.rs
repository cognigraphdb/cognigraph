//! An error of a binding, caught with `pcall`.

use cognigraph_core::{CogniGraphError, GraphBackend};
use cognigraph_lua::{LuaExecutionControl, ScriptFailure, ScriptStop};
use cognigraph_native::NativeBackend;
use cognigraph_query::ExecutionBudget;
use serde_json::json;
use std::sync::Arc;

use super::support::Host;

async fn host() -> Host {
    let store = NativeBackend::new();
    store
        .create_document("docs", json!({"_key": "a", "n": 1}))
        .await
        .unwrap();
    Host::on(Arc::new(store))
}

/// `pcall(CALL)`, and the error's fields.
fn caught(call: &str) -> String {
    format!("local ok, e = pcall({call})\nassert(not ok)\nreturn {{ e.code, e.message, e.line }}")
}

/// The codes are those of the HTTP answers.
#[tokio::test(flavor = "multi_thread")]
async fn a_caught_error_has_a_code_a_message_and_a_line() {
    let host = host().await;
    for (call, code, message) in [
        (
            r#"graph.update_document, "docs", "zz", { n = 1 }"#,
            "document_not_found",
            "graph.update_document: Document not found: docs/zz",
        ),
        (
            r#"graph.create_document, "docs", { _key = "a" }"#,
            "document_conflict",
            "graph.create_document: ",
        ),
        (
            r#"graph.query, "FOR d IN missing RETURN d""#,
            "collection_not_found",
            "graph.query: ",
        ),
        (
            r#"graph.query, "FOR d IN""#,
            "validation_error",
            "graph.query: ",
        ),
        (
            r#"graph.find_documents, "docs", { limt = 1 }"#,
            "validation_error",
            "graph.find_documents: ",
        ),
        (
            r#"graph.get_document, "docs""#,
            "lua_script_error",
            "graph.get_document: `key` is missing",
        ),
        (
            r#"graph.object, 5"#,
            "lua_script_error",
            "graph.object: the argument must be a table or nil, not a number",
        ),
        (
            r#"graph.embed, "text""#,
            "provider_not_configured",
            "graph.embed: ",
        ),
    ] {
        let seen = host.answer(&caught(call)).await;
        assert_eq!(seen[0], code, "{call}: {seen}");
        let text = seen[1].as_str().unwrap();
        assert!(text.starts_with(message), "{call}: {seen}");
        assert!(!text.contains("traceback"), "{call}: {seen}");
    }
    let refused = host
        .clone()
        .read_only()
        .answer(&caught(r#"graph.delete_document, "docs", "a""#))
        .await;
    assert_eq!(
        (&refused[0], &refused[1]),
        (
            &json!("forbidden"),
            &json!("graph.delete_document requires documents:write")
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_line_is_the_one_of_the_call() {
    let host = host().await;
    for (script, line) in [
        (
            "local ok, e = pcall(function()\n  graph.get_document()\nend)\nreturn e.line",
            2,
        ),
        (
            "local function read()\n  local d = graph.get_document()\n  return d\nend\nlocal ok, e = pcall(read)\nreturn e.line",
            2,
        ),
        (
            "local co = coroutine.create(function()\n\n  graph.get_document()\nend)\nlocal ok, e = coroutine.resume(co)\nreturn e.line",
            3,
        ),
        // Called back by a library function.
        (
            "local ok, e = pcall(string.gsub, 'a', 'a', function()\n  graph.get_document()\nend)\nreturn e.line",
            2,
        ),
    ] {
        assert_eq!(host.answer(script).await, json!(line), "{script}");
    }
}

/// Scripts written when an error was text treat it as text.
#[tokio::test(flavor = "multi_thread")]
async fn a_caught_error_reads_as_its_message() {
    let host = host().await;
    let message = "graph.get_document: `key` is missing";
    let script = r#"
        local ok, e = pcall(graph.get_document, "docs")
        local found, last = e:find("is missing", 1, true)
        return {
            type(e), tostring(e), "seen: " .. e, e .. "!", e .. e,
            e:match("`(%w+)`"), e:sub(1, 5), found, last, e:upper(), e:len(),
            string.format("%s", tostring(e)),
        }"#;
    assert_eq!(
        host.answer(script).await,
        json!([
            "table",
            message,
            format!("seen: {message}"),
            format!("{message}!"),
            format!("{message}{message}"),
            "key",
            "graph",
            27,
            36,
            message.to_uppercase(),
            36,
            message
        ])
    );
}

/// It is data as well: a script can return it or store it.
#[tokio::test(flavor = "multi_thread")]
async fn a_caught_error_is_an_object_in_a_result() {
    let host = host().await;
    let script = "local ok, e = pcall(graph.get_document, 'docs')\nreturn { failed = e }";
    assert_eq!(
        host.answer(script).await,
        json!({"failed": {
            "code": "lua_script_error",
            "message": "graph.get_document: `key` is missing",
            "line": 1,
        }})
    );
    let script = "local ok, e = pcall(function()\n graph.get_document('docs')\nend) return e";
    assert_eq!(host.answer(script).await["line"], 2);
}

/// What was caught and is raised again fails as it would have at once, with
/// the line it came from, whatever the script did to the table meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn an_error_raised_again_is_the_same_error() {
    let host = host().await;
    let call = "graph.update_document('docs', 'zz', {})";
    let at_once = host.error(&format!("\n{call}")).await;
    assert_eq!(at_once.line, Some(2));
    for change in [
        "",
        "e.code = 'mine' e.message = 'other' e.line = 77",
        "for k in pairs(e) do e[k] = nil end",
    ] {
        let script = format!(
            "local ok, e = pcall(function()\n {call}\nend)\n{change}\nlocal x = 1\nerror(e)"
        );
        let again = host.error(&script).await;
        assert_eq!(again.message, at_once.message, "{change}");
        assert_eq!(again.line, Some(2), "{change}");
        assert_eq!(again.raised, None);
        let ScriptFailure::Binding { operation, error } = again.failure else {
            panic!("{change}: {:?}", again.failure);
        };
        assert_eq!(operation, "graph.update_document");
        assert!(
            matches!(&*error, CogniGraphError::DocumentNotFound { key, .. } if key == "zz"),
            "{error:?}"
        );
    }
    // Through a function that takes and returns errors.
    let script = format!(
        "local _, e = xpcall(function() local x = {call} return x end, function(e) return e end) error(e)"
    );
    assert!(matches!(
        host.error(&script).await.failure,
        ScriptFailure::Binding { .. }
    ));
}

/// The text of an error, or a table made to look like one, says nothing about
/// whose fault it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_of_an_error_is_the_scripts_own() {
    let host = host().await.read_only();
    for script in [
        "local _, e = pcall(graph.create_document) error(tostring(e))",
        "local _, e = pcall(graph.create_document) error({ code = e.code, message = e.message })",
        "local _, e = pcall(graph.create_document) error(setmetatable({ code = 'forbidden' }, { __index = e }))",
        "error('graph.create_document requires documents:write')",
    ] {
        let failed = host.error(script).await;
        assert!(
            matches!(failed.failure, ScriptFailure::Script),
            "{script}: {:?}",
            failed.failure
        );
    }
}

/// The behaviour is shared by all errors, so no script may reach it.
#[tokio::test(flavor = "multi_thread")]
async fn a_script_cannot_change_what_errors_do() {
    let host = host().await;
    let script = r#"
        local ok, e = pcall(graph.get_document, "docs")
        local replaced = pcall(setmetatable, e, { __tostring = function() return "mine" end })
        string.match = function() return "mine" end
        tostring = function() return "mine" end
        error = function() return "mine" end
        local ok, again = pcall(graph.get_document, "docs")
        return { getmetatable(e), replaced, e:match("`(%w+)`"), "" .. e, ok, again.code }"#;
    assert_eq!(
        host.answer(script).await,
        json!([
            false,
            false,
            "key",
            "graph.get_document: `key` is missing",
            false,
            "lua_script_error"
        ])
    );
}

/// An allocation refused inside a binding can be caught like any other.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_allocation_in_a_binding_is_a_limit() {
    let store = NativeBackend::new();
    let rows = (0..1_000)
        .map(|n| json!({"_key": format!("k{n}"), "text": format!("{n}{}", "x".repeat(4_096))}));
    store
        .create_document("docs", json!({"_key": "small"}))
        .await
        .unwrap();
    for row in rows {
        store.create_document("rows", row).await.unwrap();
    }
    let mut host = Host::on(Arc::new(store));
    host.control = LuaExecutionControl::new(ExecutionBudget {
        max_memory_bytes: Some(1 << 20),
        ..ExecutionBudget::default()
    });
    let call = r#"graph.find_documents, "rows", { limit = 1000 }"#;
    let seen = host
        .answer(&format!(
            "local ok, e = pcall({call})\nreturn {{ ok, e.code, e.message, graph.get_document('docs', 'small')._key }}"
        ))
        .await;
    assert_eq!(
        seen,
        json!([
            false,
            "lua_limit_exceeded",
            "Script exceeded memory limit",
            "small"
        ])
    );
    let again = host
        .error(&format!("local ok, e = pcall({call}) error(e)"))
        .await;
    assert!(matches!(
        again.failure,
        ScriptFailure::Stopped(ScriptStop::MemoryLimit)
    ));
}
