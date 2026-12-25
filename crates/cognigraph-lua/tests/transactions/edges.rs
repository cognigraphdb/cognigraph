//! Which edge `upsert_edge` changes inside a transaction, and what finding it
//! costs.

use async_trait::async_trait;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use crate::hooked::{Call, Hooked, Then};
use crate::meddler::seed;
use crate::support::Host;
use crate::support::stores::{Folder, stores};

/// Two vertices and, between them, the edges with these keys, all alike.
async fn alike(host: &Host, keys: &[&str]) {
    let docs = ["a", "b", "c"].map(|key| json!({ "_key": key }));
    seed(&*host.store, "v", docs.to_vec()).await;
    for key in keys {
        let edge = json!({
            "_key": key, "_from": "v/a", "_to": "v/b", "relation_type": "knows", "of": key,
        });
        host.store.create_edge("links", edge).await.unwrap();
    }
}

const UPSERT: &str = r#"graph.upsert_edge("v/a", "v/b", "knows", { new = true },
                                          { edge_collection = "links" })._key"#;

/// The edge that the last call of `steps` finds is the one it finds outside a
/// transaction.
#[tokio::test]
async fn it_changes_the_edge_that_a_plain_call_changes() {
    let update =
        |key: &str, merge: &str| format!(r#"graph.update_document("links", "{key}", {merge})"#);
    let delete = |key: &str| format!(r#"graph.delete_document("links", "{key}")"#);
    let cases = [
        ("the first of several", String::new(), Some("e0")),
        (
            "the last was written",
            update("e2", "{ n = 1 }"),
            Some("e0"),
        ),
        (
            "the first was written",
            update("e0", "{ n = 1 }"),
            Some("e0"),
        ),
        ("the first is gone", delete("e0"), Some("e1")),
        (
            "the first leads elsewhere",
            update("e0", r#"{ _to = "v/c" }"#),
            Some("e1"),
        ),
        (
            "the first was written and then leads elsewhere",
            format!(
                "{}\n{}",
                update("e0", "{ n = 1 }"),
                update("e0", r#"{ _to = "v/c" }"#)
            ),
            Some("e1"),
        ),
        (
            "the first was written and is gone",
            format!("{}\n{}", update("e0", "{ n = 1 }"), delete("e0")),
            Some("e1"),
        ),
        (
            "the first is of another relation",
            update("e0", r#"{ relation_type = "likes" }"#),
            Some("e1"),
        ),
        (
            "one was moved here",
            format!(
                "{}\n{}\n{}",
                update("e0", r#"{ _to = "v/c" }"#),
                delete("e1"),
                delete("e2"),
            ) + &format!("\n{}", update("other", r#"{ _to = "v/b" }"#)),
            Some("other"),
        ),
        (
            "all are gone",
            [delete("e0"), delete("e1"), delete("e2")].join("\n"),
            None,
        ),
    ];
    let folder = Folder::new();
    for (mode, store) in stores(&folder) {
        for (name, steps, expected) in &cases {
            for (place, script) in [
                ("outside", format!("{steps}\nreturn {UPSERT}")),
                (
                    "inside",
                    format!("return graph.transaction(function()\n{steps}\nreturn {UPSERT}\nend)"),
                ),
            ] {
                for collection in ["v", "links"] {
                    store.drop_collection(collection).await.unwrap();
                }
                let host = Host::on(store.clone());
                alike(&host, &["e0", "e1", "e2"]).await;
                let other = json!({
                    "_key": "other", "_from": "v/a", "_to": "v/c", "relation_type": "knows",
                });
                host.store.create_edge("links", other).await.unwrap();
                let key = host.answer(&script).await;
                let name = format!("{mode}: {name}: {place}");
                match expected {
                    Some(expected) => assert_eq!(key, json!(expected), "{name}"),
                    None => assert!(key.as_str().unwrap().len() > 30, "{name}: {key}"),
                }
                let changed = host
                    .store
                    .get_document("links", key.as_str().unwrap())
                    .await;
                assert_eq!(changed.unwrap().unwrap()["new"], json!(true), "{name}");
            }
        }
    }
}

/// Fails when all the edges of a vertex are read to find one of them.
struct NoLists;

#[async_trait]
impl Then for NoLists {
    async fn after(&mut self, call: Call, _: &NativeBackend) {
        assert_ne!(call, Call::Edges);
    }
}

#[tokio::test]
async fn an_edge_is_found_without_the_others_of_its_vertex() {
    let host = Host::on(Hooked::new(NativeBackend::new(), NoLists));
    let answer = host
        .answer(
            r#"local links = { edge_collection = "links" }
            local function link()
                local keys = {}
                for n = 1, 50 do
                    keys[n] = graph.upsert_edge("v/a", "v/" .. n, "knows", {}, links)._key
                end
                return keys
            end
            local first = graph.transaction(function()
                local keys, again = link(), link()
                for n = 1, 50 do assert(keys[n] == again[n]) end
                return keys
            end)
            local second = graph.transaction(link)
            for n = 1, 50 do assert(first[n] == second[n]) end
            return #second"#,
        )
        .await;
    assert_eq!(answer, Value::from(50));
}
