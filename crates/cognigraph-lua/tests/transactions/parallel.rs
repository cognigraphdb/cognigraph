use serde_json::json;

use crate::meddler::{seed, stored};
use crate::support::Host;
use crate::support::stores::{Folder, stores};

async fn together(host: &Host, scripts: Vec<String>) -> Vec<serde_json::Value> {
    let runs = scripts.into_iter().map(|script| {
        // A control belongs to one engine.
        let host = Host::on(host.store.clone());
        tokio::spawn(async move { host.answer(&script).await })
    });
    let mut answers = Vec::new();
    for run in runs.collect::<Vec<_>>() {
        answers.push(run.await.unwrap());
    }
    answers
}

#[tokio::test(flavor = "multi_thread")]
async fn no_parallel_increment_is_lost_in_any_storage_mode() {
    let folder = Folder::new();
    for (mode, store) in stores(&folder) {
        let host = Host::on(store);
        seed(&*host.store, "c", vec![json!({ "_key": "n", "n": 0 })]).await;
        let add = r#"return graph.transaction(function()
            local doc = graph.get_document("c", "n")
            graph.update_document("c", "n", { n = doc.n + 1 })
            return doc.n + 1
        end)"#;
        let answers = together(&host, vec![add.to_string(); 60]).await;
        assert_eq!(stored(&host, "c", "n").await["n"], json!(60), "{mode}");
        // Every one of them saw a state of its own.
        let mut seen: Vec<i64> = answers.iter().map(|n| n.as_i64().unwrap()).collect();
        seen.sort_unstable();
        assert_eq!(seen, (1..=60).collect::<Vec<_>>(), "{mode}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_document_is_made_once() {
    let host = Host::empty();
    let make = |n: usize| {
        format!(
            r#"return graph.transaction(function()
                local found = graph.get_document("c", "one")
                if found then return found.by end
                graph.create_document("c", {{ _key = "one", by = {n} }})
                return {n}
            end)"#
        )
    };
    let answers = together(&host, (1..=20).map(make).collect()).await;
    let by = stored(&host, "c", "one").await["by"].clone();
    assert!(answers.iter().all(|answer| *answer == by), "{answers:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rule_over_a_collection_holds() {
    let host = Host::empty();
    let people = (0..10).map(|n| json!({ "_key": format!("p{n}"), "on_call": true }));
    seed(&*host.store, "people", people.collect()).await;
    // Each checks that somebody else stays; none writes what another reads by
    // key.
    let leave = |n: usize| {
        format!(
            r#"return graph.transaction(function()
                local on = graph.query([[
                    FOR p IN people FILTER p.on_call == true RETURN p._key
                ]])
                if #on < 2 then return false end
                graph.update_document("people", "p{n}", {{ on_call = false }})
                return true
            end)"#
        )
    };
    let answers = together(&host, (0..10).map(leave).collect()).await;
    let left = answers.iter().filter(|left| **left == json!(true)).count();
    assert_eq!(left, 9);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_edge_is_made_once() {
    let host = Host::empty();
    seed(
        &*host.store,
        "v",
        vec![json!({ "_key": "a" }), json!({ "_key": "b" })],
    )
    .await;
    let join = r#"return graph.transaction(function()
        local edge = graph.upsert_edge("v/a", "v/b", "knows", { seen = true },
                                       { edge_collection = "links" })
        return edge._key
    end)"#;
    let answers = together(&host, vec![join.to_string(); 20]).await;
    let edges = host
        .store
        .list_documents("links", None, None)
        .await
        .unwrap();
    assert_eq!(edges.len(), 1);
    assert!(answers.iter().all(|key| *key == edges[0]["_key"]));
}
