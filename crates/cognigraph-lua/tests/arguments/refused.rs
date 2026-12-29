//! Arguments that a binding used to ignore or to read as something else.

use std::sync::Arc;

use cognigraph_core::{CogniGraphError, GraphBackend};
use cognigraph_lua::ScriptFailure;
use cognigraph_native::NativeBackend;
use serde_json::json;

use super::support::Host;

async fn store() -> Arc<NativeBackend> {
    let store = NativeBackend::new();
    for key in ["a", "b"] {
        store
            .create_document(
                "docs",
                json!({"_key": key, "title": "alpha", "embedding": [1.0, 0.0]}),
            )
            .await
            .unwrap();
    }
    store
        .upsert_edge("knows", "docs/a", "docs/b", "knows", json!({}))
        .await
        .unwrap();
    Arc::new(store)
}

/// By position: the call itself is wrong, a fault of the script.
#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_argument_is_refused_by_name() {
    let store = store().await;
    let before = store.export_snapshot().await.unwrap();
    let host = Host::on(store.clone());
    for (script, message) in [
        ("graph.query()", "graph.query: `query` is missing"),
        (
            "graph.query({})",
            "graph.query: `query` must be text, not a table",
        ),
        (
            "graph.query('RETURN 1', {}, 5)",
            "graph.query: takes 2 arguments, and more were given",
        ),
        (
            "graph.get_document('docs', 7)",
            "graph.get_document: `key` must be text, not a number: use tostring()",
        ),
        (
            "graph.get_document('docs', graph.null)",
            "graph.get_document: `key` must be text, not null",
        ),
        (
            "graph.get_document('docs', '\\255')",
            "graph.get_document: `key` is not valid UTF-8 text",
        ),
        (
            "graph.get_document('docs', 'a', 'b')",
            "graph.get_document: takes 2 arguments, and more were given",
        ),
        (
            "graph.get_document({ collection = 'docs', key = 'a' })",
            "graph.get_document: `collection` must be text, not a table",
        ),
        (
            "graph.create_document('docs')",
            "graph.create_document: `doc` is missing",
        ),
        (
            "graph.create_document('docs', 'text')",
            "graph.create_document: `doc` must be a table, not text",
        ),
        (
            "graph.create_document('docs', { 1, 2 })",
            "graph.create_document: `doc` must be an object, not a list",
        ),
        (
            "graph.create_document('docs', { x = 1 }, { y = 2 })",
            "graph.create_document: takes 2 arguments, and more were given",
        ),
        (
            "graph.update_document('docs', { n = 1 })",
            "graph.update_document: `key` must be text, not a table",
        ),
        (
            "graph.update_document('docs', 'a', { 1 })",
            "graph.update_document: `merge` must be an object, not a list",
        ),
        (
            "graph.replace_document('docs', 'a')",
            "graph.replace_document: `doc` is missing",
        ),
        (
            "graph.delete_document('docs')",
            "graph.delete_document: `key` is missing",
        ),
        ("graph.batch()", "graph.batch: `ops` is missing"),
        (
            "graph.batch({}, true)",
            "graph.batch: takes 1 argument, and more were given",
        ),
        ("graph.neighbors()", "graph.neighbors: `vertex` is missing"),
        (
            "graph.neighbors('docs/a', { edge_collection = 'knows' }, 'x')",
            "graph.neighbors: takes 2 arguments, and more were given",
        ),
        (
            "graph.traverse({ max_depth = 1 })",
            "graph.traverse: `vertex` must be text, not a table",
        ),
        (
            "graph.upsert_edge('docs/a', 'docs/b')",
            "graph.upsert_edge: `relation_type` is missing",
        ),
        (
            "graph.upsert_edge('docs/a', 'docs/b', 'knows', { edge_collection = 'knows' })",
            "graph.upsert_edge: the options come after `data`",
        ),
        (
            "graph.similarity('docs')",
            "graph.similarity: `vector` is missing",
        ),
        (
            "graph.similarity('docs', { limit = 1 })",
            "graph.similarity: `vector` must be a list",
        ),
        (
            "graph.text_search('docs')",
            "graph.text_search: `query` is missing",
        ),
        ("graph.embed()", "graph.embed: `text` is missing"),
    ] {
        let failed = host.error(script).await;
        assert!(failed.message.starts_with(message), "{script}: {failed}");
        assert!(
            matches!(failed.failure, ScriptFailure::Script),
            "{script}: {:?}",
            failed.failure
        );
    }
    assert_eq!(store.export_snapshot().await.unwrap(), before);
}

/// In the options: a value the request cannot have, like a wrong field of an
/// HTTP body. A misspelled one was ignored and the default used.
#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_option_is_refused_by_name() {
    let store = store().await;
    let before = store.export_snapshot().await.unwrap();
    let host = Host::on(store.clone());
    for (script, message) in [
        (
            "graph.find_documents('docs', { limt = 1 })",
            "there is no option `limt`; there is `limit` and `offset`",
        ),
        (
            "graph.find_documents('docs', { 5 })",
            "there is no option `[1]`; there is",
        ),
        (
            "graph.find_documents('docs', { [true] = 5 })",
            "there is no option `[boolean]`",
        ),
        (
            "graph.find_documents('docs', 5)",
            "the options must be a table with `limit` and `offset`, not a number",
        ),
        (
            "graph.find_documents('docs', graph.null)",
            "the options must be a table with `limit` and `offset`, not null",
        ),
        (
            "graph.neighbors('docs/a', 'inbound')",
            "the options must be a table with `direction`, `edge_collection`, `limit` and `after_key`, not text",
        ),
        (
            "graph.neighbors('docs/a', { directon = 'any' })",
            "there is no option `directon`",
        ),
        (
            "graph.neighbors('docs/a', { direction = 'INBOUND' })",
            "`direction` must be \"outbound\" or \"inbound\" or \"any\", not \"INBOUND\"",
        ),
        (
            "graph.neighbors('docs/a', { direction = 5 })",
            "not a number",
        ),
        (
            "graph.neighbors('docs/a', { edge_collection = 5 })",
            "`edge_collection` must be text, not a number",
        ),
        (
            "graph.neighbors('docs/a', { after_key = {} })",
            "`after_key` must be text, not a table",
        ),
        (
            "graph.traverse('docs/a', { depth = 2 })",
            "there is no option `depth`",
        ),
        (
            "graph.traverse('docs/a', { max_depth = 'two' })",
            "`max_depth` must be a whole number, not text",
        ),
        (
            "graph.traverse('docs/a', { max_depth = 1.5 })",
            "`max_depth` must be a whole number",
        ),
        (
            "graph.traverse('docs/a', { max_depth = -1 })",
            "`max_depth` must be at least 0",
        ),
        (
            "graph.traverse('docs/a', { max_depth = 11 })",
            "`max_depth` is 11; the maximum is 10",
        ),
        (
            "graph.traverse('docs/a', { min_depth = 4 })",
            "`min_depth` is 4 and `max_depth` is 3",
        ),
        (
            "graph.traverse('docs/a', { min_confidence = 'high' })",
            "`min_confidence` must be a number, not text",
        ),
        (
            "graph.traverse('docs/a', { path_decay = 0/0 })",
            "`path_decay` must be a finite number",
        ),
        (
            "graph.traverse('docs/a', { unique_vertices = 'all' })",
            "`unique_vertices` must be \"path\" or \"global\", not \"all\"",
        ),
        (
            "graph.traverse('docs/a', { prefer = 'score' })",
            "`prefer` needs a `target_vertex`",
        ),
        (
            "graph.traverse('docs/a', { k = 2 })",
            "`k` needs a `target_vertex`",
        ),
        (
            "graph.traverse('docs/a', { target_vertex = 'docs/b', k = -1 })",
            "`k` is -1; it must be between 1 and 100",
        ),
        (
            "graph.traverse('docs/a', { target_vertex = 'docs/b', k = 0 })",
            "`k` is 0; it must be between 1 and 100",
        ),
        (
            "graph.traverse('docs/a', { target_vertex = 'docs/b', k = 101 })",
            "`k` is 101; it must be between 1 and 100",
        ),
        (
            "graph.traverse('docs/a', { target_vertex = 'docs/b', k = 1.5 })",
            "`k` must be a whole number",
        ),
        (
            "graph.traverse('docs/a', { target_vertex = 'docs/b', prefer = 'best' })",
            "`prefer` must be \"steps\" or \"score\", not \"best\"",
        ),
        (
            "graph.traverse('docs/a', { target_vertex = { _id = 'docs/b' } })",
            "`target_vertex` must be text, not a table",
        ),
        (
            "graph.traverse('docs/a', { target_vertex = 'docs/b', unique_vertices = 'path' })",
            "`unique_vertices` does not go with a `target_vertex`",
        ),
        (
            "graph.traverse('docs/a', { target_vertex = 'docs/b', max_depth = 101 })",
            "`max_depth` is 101; the maximum is 100",
        ),
        (
            "graph.traverse('docs/a', { target_vertex = 'docs/b', min_depth = 2 })",
            "`min_depth` is 2; with a target it is 0 or 1",
        ),
        (
            "graph.traverse('docs/a', { target_vertex = 'docs/b', max_depth = 0 })",
            "`min_depth` is 1 and `max_depth` is 0",
        ),
        (
            "graph.traverse('docs/a', { target_vertex = 'docs/b', prefer = 'score', path_decay = 2 })",
            "`path_decay` is 2; to prefer the best score",
        ),
        (
            "graph.traverse('docs/a', { edge_collections = 'knows' })",
            "`edge_collections` must be a list, not text",
        ),
        (
            "graph.traverse('docs/a', { edge_collections = {} })",
            "edge collection",
        ),
        (
            "graph.traverse('docs/a', { edge_collections = { 5 } })",
            "`edge_collections[1]` does not fit: expected the name of an edge collection",
        ),
        (
            "graph.traverse('docs/a', { edge_collections = { { edge_collection = 'knows', depth = 1 } } })",
            "`edge_collections[1]` does not fit",
        ),
        (
            "graph.traverse('docs/a', { edge_collection = 'knows', edge_collections = { 'knows' } })",
            "cannot both be given",
        ),
        (
            "graph.upsert_edge('docs/a', 'docs/b', 'knows', {}, 'knows')",
            "the options must be a table with `edge_collection`, not text",
        ),
        (
            "graph.upsert_edge('docs/a', 'docs/b', 'knows', {}, { collection = 'knows' })",
            "there is no option `collection`; there is `edge_collection`",
        ),
        (
            "graph.similarity('docs', { 1, 0 }, { threshold = 2 })",
            "`threshold` is 2; it must be between -1 and 1",
        ),
        (
            "graph.similarity('docs', { 1, 0 }, { threshold = '0.5' })",
            "`threshold` must be a number, not text",
        ),
        (
            "graph.similarity('docs', { 1, 0 }, { model = 'x' })",
            "there is no option `model`",
        ),
        (
            "graph.text_search('docs', 'alpha', { 'title' })",
            "there is no option `[1]`; there is `fields` and `limit`",
        ),
        (
            "graph.text_search('docs', 'alpha', { fields = { 'title', function() end } })",
            "`fields[2]`",
        ),
        (
            "graph.text_search('docs', 'alpha', { fields = 'title' })",
            "`fields` must be a list, not text",
        ),
    ] {
        let failed = host.error(script).await;
        assert!(failed.message.contains(message), "{script}: {failed}");
        let ScriptFailure::Binding { error, .. } = &failed.failure else {
            panic!("{script}: {:?}", failed.failure);
        };
        assert!(
            matches!(**error, CogniGraphError::ValidationError(_)),
            "{script}: {error:?}"
        );
    }
    assert_eq!(store.export_snapshot().await.unwrap(), before);
}

/// `nil` is nothing, wherever it stands.
#[tokio::test(flavor = "multi_thread")]
async fn an_argument_that_is_nil_is_left_out() {
    let host = Host::on(store().await);
    for (script, expected) in [
        ("return #graph.find_documents('docs', nil)", json!(2)),
        (
            "return #graph.find_documents('docs', { limit = nil })",
            json!(2),
        ),
        ("return #graph.find_documents('docs', nil, nil)", json!(2)),
        ("return graph.query('RETURN 1', nil)[1]", json!(1)),
        (
            "return graph.get_document('docs', 'a', nil).title",
            json!("alpha"),
        ),
        (
            "return graph.upsert_edge('docs/b', 'docs/a', 'x', nil, { edge_collection = 'knows' }).relation_type",
            json!("x"),
        ),
        (
            "return #graph.neighbors('docs/a', { edge_collection = 'knows', direction = 'any' })",
            json!(2),
        ),
    ] {
        assert_eq!(host.answer(script).await, expected, "{script}");
    }
}

/// Options are what the table holds: a metatable cannot add or hide one.
#[tokio::test(flavor = "multi_thread")]
async fn options_are_read_without_the_metatable() {
    let host = Host::on(store().await);
    let script = "return #graph.find_documents('docs', setmetatable({}, { __index = { limit = 1, limt = 1 } }))";
    assert_eq!(host.answer(script).await, json!(2));
}

/// A field that is called like an option can still be stored.
#[tokio::test(flavor = "multi_thread")]
async fn an_edge_can_have_a_field_named_like_the_option() {
    let host = Host::on(store().await);
    let script = "return graph.upsert_edge('docs/a', 'docs/b', 'x', { edge_collection = 'kept' }, {}).edge_collection";
    assert_eq!(host.answer(script).await, json!("kept"));
}
