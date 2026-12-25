//! What the writes of a transaction answer, show to its reads and leave.

use serde_json::{Value, json};

use crate::meddler::{edge, seed, stored};
use crate::support::Host;
use crate::support::stores::{Folder, stores};

async fn prepare(host: &Host) {
    let docs = vec![
        json!({ "_key": "a", "n": 1, "tags": { "x": 1 }, "embedding": [1.0, 0.0] }),
        json!({ "_key": "b", "n": 2 }),
    ];
    seed(&*host.store, "v", docs).await;
    edge(&*host.store, "v/a", "v/b").await;
}

const TIMES: [&str; 2] = ["created_at", "updated_at"];

/// The times differ from run to run, but not which documents have them.
fn masked(mut value: Value) -> Value {
    match &mut value {
        Value::Object(fields) => {
            for (name, field) in fields {
                *field = match name.as_str() {
                    time if TIMES.contains(&time) => "a time".into(),
                    _ => masked(field.take()),
                };
            }
        }
        Value::Array(items) => {
            for item in items {
                *item = masked(item.take());
            }
        }
        _ => {}
    }
    value
}

/// The store sets the times when it commits, so inside a transaction they are
/// not known.
fn timeless(mut value: Value) -> Value {
    match &mut value {
        Value::Object(fields) => {
            fields.retain(|name, _| !TIMES.contains(&name.as_str()));
            for field in fields.values_mut() {
                *field = timeless(field.take());
            }
        }
        Value::Array(items) => {
            for item in items {
                *item = timeless(item.take());
            }
        }
        _ => {}
    }
    value
}

const WRITES: &[(&str, &str)] = &[
    (
        "create",
        r#"graph.create_document("v", { _key = "c", n = 3 })"#,
    ),
    (
        "create in a new collection",
        r#"graph.create_document("fresh", { _key = "c" })"#,
    ),
    (
        "create with a vector",
        r#"graph.create_document("v", { _key = "c", embedding = { 1, 2, 3 } })"#,
    ),
    (
        "create with a written marker",
        r#"graph.create_document("v", { _key = "c", _vector = { dimension = 9 } })"#,
    ),
    (
        "update",
        r#"graph.update_document("v", "a", { n = 5, tags = { y = 2 } })"#,
    ),
    (
        "update of the identity",
        r#"graph.update_document("v", "a", { _key = "z", _id = "v/z", n = 5 })"#,
    ),
    (
        "update that sets a vector",
        r#"graph.update_document("v", "b", { embedding = { 1, 2, 3 } })"#,
    ),
    (
        "update that sets no vector",
        r#"graph.update_document("v", "a", { embedding = graph.null })"#,
    ),
    (
        "update with a null",
        r#"graph.update_document("v", "a", { n = graph.null })"#,
    ),
    ("replace", r#"graph.replace_document("v", "a", { m = 1 })"#),
    (
        "replace that keeps the vector",
        r#"(function()
            local doc = graph.get_document("v", "a")
            doc.n = 9
            return graph.replace_document("v", "a", doc)
        end)()"#,
    ),
    (
        "replace with a marker and no vector to keep",
        r#"graph.replace_document("v", "b", { _vector = { dimension = 9 } })"#,
    ),
    ("delete", r#"graph.delete_document("v", "b")"#),
    (
        "delete of nothing",
        r#"graph.delete_document("v", "missing")"#,
    ),
    (
        "an edge changed",
        r#"graph.upsert_edge("v/a", "v/b", "related_to", { weight = 2 },
                             { edge_collection = "links" })"#,
    ),
    (
        "an edge updated",
        r#"graph.update_document("links", "a-b", { weight = 2 })"#,
    ),
    (
        "an edge updated after it was changed",
        r#"(function()
            graph.upsert_edge("v/a", "v/b", "related_to", { weight = 2 },
                              { edge_collection = "links" })
            return graph.update_document("links", "a-b", { weight = 3 })
        end)()"#,
    ),
    (
        "an edge changed after it was updated",
        r#"(function()
            graph.update_document("links", "a-b", { weight = 3 })
            return graph.upsert_edge("v/a", "v/b", "related_to", { weight = 2 },
                                     { edge_collection = "links" })
        end)()"#,
    ),
    (
        "an edge replaced",
        r#"graph.replace_document("links", "a-b", { _from = "v/b", _to = "v/a" })"#,
    ),
    (
        "an edge deleted",
        r#"graph.delete_document("links", "a-b")"#,
    ),
    (
        "several of one document",
        r#"(function()
            graph.create_document("v", { _key = "c", n = 1 })
            graph.update_document("v", "c", { m = 1 })
            graph.replace_document("v", "c", { k = 1 })
            graph.delete_document("v", "c")
            graph.create_document("v", { _key = "c", last = true })
            return graph.update_document("v", "c", { n = 2 })
        end)()"#,
    ),
];

async fn everything(host: &Host) -> Value {
    let mut all = serde_json::Map::new();
    for info in host.store.list_collections().await.unwrap() {
        let docs = host.store.list_documents(&info.name, None, None).await;
        all.insert(
            format!("{} {}", info.collection_type, info.name),
            masked(docs.unwrap().into()),
        );
    }
    Value::Object(all)
}

/// A write in a transaction answers and leaves what the same write does
/// outside one, in every storage mode.
#[tokio::test]
async fn a_write_is_the_same_inside_and_outside() {
    for (name, write) in WRITES {
        let (outside, inside) = (Folder::new(), Folder::new());
        let pairs = stores(&outside).into_iter().zip(stores(&inside));
        for ((mode, outside), (_, inside)) in pairs {
            let (outside, inside) = (Host::on(outside), Host::on(inside));
            prepare(&outside).await;
            prepare(&inside).await;
            let plain = outside.answer(&format!("return {write}")).await;
            let block = format!("return graph.transaction(function() return {write} end)");
            let kept = inside.answer(&block).await;
            assert_eq!(timeless(kept), timeless(plain), "{mode}: {name}: answer");
            assert_eq!(
                everything(&inside).await,
                everything(&outside).await,
                "{mode}: {name}: stored"
            );
        }
    }
}

/// `get_document` shows what the transaction has written, and that is what a
/// read finds after the commit.
#[tokio::test]
async fn a_read_shows_the_writes_before_it() {
    let folder = Folder::new();
    for (mode, store) in stores(&folder) {
        let host = Host::on(store);
        prepare(&host).await;
        let answer = host
            .answer(
                r#"
                local seen = graph.transaction(function()
                    graph.create_document("v", { _key = "c", embedding = { 1, 2 } })
                    graph.update_document("v", "a", { n = 5 })
                    graph.replace_document("v", "b", { m = 1 })
                    local edge = graph.upsert_edge("v/a", "v/c", "knows", { w = 1 },
                                                   { edge_collection = "links" })
                    graph.delete_document("links", "a-b")
                    return {
                        a = graph.get_document("v", "a"),
                        b = graph.get_document("v", "b"),
                        c = graph.get_document("v", "c"),
                        edge = graph.get_document("links", edge._key),
                        gone = graph.get_document("links", "a-b") == nil,
                    }
                end)
                return {
                    seen = seen,
                    stored = {
                        a = graph.get_document("v", "a"),
                        b = graph.get_document("v", "b"),
                        c = graph.get_document("v", "c"),
                        edge = graph.get_document("links", seen.edge._key),
                        gone = graph.get_document("links", "a-b") == nil,
                    },
                }"#,
            )
            .await;
        let answer = timeless(answer);
        assert_eq!(answer["seen"], answer["stored"], "{mode}");
        assert_eq!(answer["seen"]["c"]["_vector"], json!({ "dimension": 2 }));
        assert_eq!(answer["seen"]["gone"], json!(true));
    }
}

/// The key of a document that names none is known inside the transaction.
#[tokio::test]
async fn a_new_document_has_its_key_at_once() {
    let host = Host::empty();
    let made = host
        .answer(
            r#"return graph.transaction(function()
                local doc = graph.create_document("v", { n = 1 })
                graph.update_document("v", doc.key, { n = 2 })
                return doc
            end)"#,
        )
        .await;
    let key = made["key"].as_str().unwrap();
    assert_eq!(made["_id"], json!(format!("v/{key}")));
    assert_eq!(stored(&host, "v", key).await["n"], json!(2));
}

/// An edge made in the transaction is the one a second call changes, and one
/// deleted in it is made anew.
#[tokio::test]
async fn an_edge_is_found_among_the_writes() {
    let host = Host::empty();
    prepare(&host).await;
    let answer = host
        .answer(
            r#"return graph.transaction(function()
                local links = { edge_collection = "links" }
                local first = graph.upsert_edge("v/b", "v/a", "knows", { n = 1 }, links)
                local second = graph.upsert_edge("v/b", "v/a", "knows", { n = 2 }, links)
                graph.delete_document("links", "a-b")
                local anew = graph.upsert_edge("v/a", "v/b", "related_to", {}, links)
                return { same = first._key == second._key, n = second.n,
                         anew = anew._key ~= "a-b" }
            end)"#,
        )
        .await;
    assert_eq!(answer, json!({ "same": true, "n": 2, "anew": true }));
    let edges = host.store.list_documents("links", None, None).await;
    assert_eq!(edges.unwrap().len(), 2);
}

#[tokio::test]
async fn nothing_is_visible_before_the_end_and_nothing_stays_after_an_error() {
    let host = Host::empty();
    prepare(&host).await;
    let before = everything(&host).await;
    let error = host
        .error(
            r#"
            graph.transaction(function()
                graph.create_document("v", { _key = "c" })
                graph.update_document("v", "a", { n = 100 })
                graph.upsert_edge("v/a", "v/b", "knows", {}, { edge_collection = "other" })
                error("changed my mind")
            end)"#,
        )
        .await;
    assert!(error.message.contains("changed my mind"), "{error}");
    assert_eq!(error.line, Some(6));
    assert_eq!(everything(&host).await, before);
}

/// What the store refuses at the commit undoes all of it.
#[tokio::test]
async fn a_refused_commit_writes_nothing() {
    let host = Host::empty();
    prepare(&host).await;
    let index = cognigraph_core::IndexDef {
        fields: vec!["n".into()],
        unique: true,
        index_type: cognigraph_core::IndexType::Persistent,
        sparse: false,
        name: None,
    };
    host.store.ensure_index("v", &index).await.unwrap();
    let before = everything(&host).await;
    let answer = host
        .answer(
            r#"
            local ok, failed = pcall(graph.transaction, function()
                graph.create_document("v", { _key = "c", n = 50 })
                graph.update_document("v", "a", { n = 2 })
            end)
            return { ok = ok, code = failed.code }"#,
        )
        .await;
    assert_eq!(answer, json!({ "ok": false, "code": "unique_violation" }));
    assert_eq!(everything(&host).await, before);
}
