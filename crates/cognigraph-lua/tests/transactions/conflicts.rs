//! When the function runs again, and when it does not.

use serde_json::{Value, json};

use crate::meddler::{edge, meddling, seed, stored};
use crate::support::Host;
use crate::support::stores::{Folder, stores};

/// Answers what `body` returns and how often it has run.
fn counted(body: &str) -> String {
    format!(
        "local runs = 0
        local answer = graph.transaction(function()
            runs = runs + 1
            {body}
        end)
        return {{ answer = answer, runs = runs }}"
    )
}

async fn small() -> Host {
    let host = Host::empty();
    let docs = vec![
        json!({ "_key": "a", "n": 1 }),
        json!({ "_key": "b", "n": 1 }),
    ];
    seed(&*host.store, "c", docs.clone()).await;
    seed(&*host.store, "v", docs).await;
    edge(&*host.store, "v/a", "v/b").await;
    host
}

/// What another client writes, as the text of `graph.embed`.
const SET_A: &str = r#"[{"op":"update","collection":"c","key":"a","merge":{"n":10}}]"#;
const SET_B: &str = r#"[{"op":"update","collection":"c","key":"b","merge":{"n":10}}]"#;
const ADD: &str = r#"[{"op":"insert","collection":"c","doc":{"_key":"new","n":5}}]"#;

#[tokio::test]
async fn a_change_of_what_was_read_runs_the_function_again() {
    let folder = Folder::new();
    for (mode, store) in stores(&folder) {
        let host = meddling(Host::on(store), 1);
        seed(&*host.store, "c", vec![json!({ "_key": "a", "n": 1 })]).await;
        let script = counted(&format!(
            r#"local doc = graph.get_document("c", "a")
            graph.embed([=[{SET_A}]=])
            graph.update_document("c", "a", {{ n = doc.n + 1 }})
            return doc.n"#
        ));
        assert_eq!(
            host.answer(&script).await,
            json!({ "answer": 10, "runs": 2 }),
            "{mode}"
        );
        assert_eq!(stored(&host, "c", "a").await["n"], json!(11), "{mode}");
    }
}

/// Each of these reads something that the other client changes.
#[tokio::test]
async fn every_kind_of_read_counts() {
    let cases = [
        ("a missing key", r#"graph.get_document("c", "new")"#, ADD),
        ("a list", r#"graph.find_documents("c")"#, ADD),
        (
            "a page",
            r#"graph.find_documents("c", { limit = 1 })"#,
            SET_B,
        ),
        (
            "a query",
            r#"graph.query("FOR d IN c FILTER d.n == 5 RETURN d")"#,
            ADD,
        ),
        (
            "a count",
            r#"graph.query("FOR d IN c COLLECT WITH COUNT INTO many RETURN many")"#,
            ADD,
        ),
        (
            "the greatest value",
            r#"graph.query("FOR d IN c COLLECT AGGREGATE m = MAX(d._key) RETURN m")"#,
            ADD,
        ),
        (
            "a text search",
            r#"graph.text_search("c", "word", { fields = { "text" } })"#,
            ADD,
        ),
        ("a vector search", r#"graph.similarity("c", { 1, 0 })"#, ADD),
        (
            "the edges of a vertex",
            r#"graph.neighbors("v/a", { edge_collection = "links" })"#,
            r#"[{"op":"insert","collection":"links","doc":{"_from":"v/a","_to":"v/a"}}]"#,
        ),
        (
            "the vertex a path ends at",
            r#"graph.traverse("v/a", { edge_collection = "links" })"#,
            r#"[{"op":"update","collection":"v","key":"b","merge":{"n":2}}]"#,
        ),
        (
            "the vertex a path starts at",
            r#"graph.traverse("v/a", { edge_collection = "links" })"#,
            r#"[{"op":"update","collection":"v","key":"a","merge":{"n":2}}]"#,
        ),
        (
            "an edge of a path",
            r#"graph.traverse("v/a", { edge_collection = "links" })"#,
            r#"[{"op":"delete","collection":"links","key":"a-b"}]"#,
        ),
        (
            "a shorter path to a target",
            r#"graph.traverse("v/a", { edge_collection = "links", target_vertex = "v/c" })"#,
            r#"[{"op":"insert","collection":"links","doc":{"_from":"v/a","_to":"v/c"}}]"#,
        ),
        (
            "a path to a target where there was none",
            r#"graph.traverse("v/a", { edge_collection = "links", target_vertex = "v/new" })"#,
            r#"[{"op":"insert","collection":"links","doc":{"_from":"v/b","_to":"v/new"}}]"#,
        ),
        (
            "the target of a path",
            r#"graph.traverse("v/a", { edge_collection = "links", target_vertex = "v/b" })"#,
            r#"[{"op":"update","collection":"v","key":"b","merge":{"n":2}}]"#,
        ),
        (
            "the edge that is there",
            r#"graph.upsert_edge("v/a", "v/b", "related_to", {}, { edge_collection = "links" })"#,
            r#"[{"op":"delete","collection":"links","key":"a-b"}]"#,
        ),
        (
            "an edge that is not there",
            r#"graph.upsert_edge("v/b", "v/a", "x", {}, { edge_collection = "links" })"#,
            r#"[{"op":"insert","collection":"links",
                "doc":{"_from":"v/b","_to":"v/a","relation_type":"x"}}]"#,
        ),
    ];
    for (name, read, change) in cases {
        let host = meddling(small().await, 1);
        let script = counted(&format!("local got = {read}\ngraph.embed([=[{change}]=])"));
        assert_eq!(host.answer(&script).await["runs"], json!(2), "{name}");
    }
}

#[tokio::test]
async fn a_change_of_something_else_does_not() {
    let cases = [
        ("another document", r#"graph.get_document("c", "a")"#, SET_B),
        ("a new document", r#"graph.get_document("c", "a")"#, ADD),
        ("another collection", r#"graph.find_documents("v")"#, ADD),
        (
            "a vertex on no path",
            r#"graph.traverse("v/b", { edge_collection = "links" })"#,
            r#"[{"op":"update","collection":"v","key":"a","merge":{"n":2}}]"#,
        ),
        (
            "another edge than the one found",
            r#"graph.upsert_edge("v/a", "v/b", "related_to", {}, { edge_collection = "links" })"#,
            r#"[{"op":"insert","collection":"links","doc":{"_from":"v/a","_to":"v/a"}}]"#,
        ),
    ];
    for (name, read, change) in cases {
        let host = meddling(small().await, 1);
        let script = counted(&format!("local got = {read}\ngraph.embed([=[{change}]=])"));
        assert_eq!(host.answer(&script).await["runs"], json!(1), "{name}");
    }
}

/// A read-only transaction gives values of one moment.
#[tokio::test]
async fn what_is_returned_was_true_at_one_moment() {
    let both = r#"[{"op":"update","collection":"c","key":"a","merge":{"n":7}},
                   {"op":"update","collection":"c","key":"b","merge":{"n":7}}]"#;
    let body = format!(
        r#"local a = graph.get_document("c", "a").n
        graph.embed([=[{both}]=])
        return {{ a, graph.get_document("c", "b").n }}"#
    );
    let host = meddling(small().await.read_only(), 1);
    assert_eq!(
        host.answer(&counted(&body)).await,
        json!({ "answer": [7, 7], "runs": 2 })
    );
    // The same calls outside a transaction see two moments.
    let host = meddling(small().await.read_only(), 1);
    let plain = format!("return (function() {body} end)()");
    assert_eq!(host.answer(&plain).await, json!([1, 7]));
}

/// An error that comes from two moments is not the script's.
#[tokio::test]
async fn an_error_from_reads_that_do_not_fit_together_is_not_raised() {
    let body = format!(
        r#"local a = graph.get_document("c", "a").n
        graph.embed([=[{SET_A}]=])
        if a ~= graph.get_document("c", "a").n then error("torn") end
        return a"#
    );
    let host = meddling(small().await, 1);
    assert_eq!(
        host.answer(&counted(&body)).await,
        json!({ "answer": 10, "runs": 2 })
    );
}

#[tokio::test]
async fn it_gives_up_with_a_conflict_and_writes_nothing() {
    let host = meddling(small().await, usize::MAX);
    let script = format!(
        r#"local ok, failed = pcall(graph.transaction, function()
            local doc = graph.get_document("c", "a")
            graph.embed([=[{SET_A}]=])
            graph.update_document("c", "a", {{ mine = true }})
        end)
        return {{ ok = ok, code = failed.code, message = failed.message }}"#
    );
    let answer = host.answer(&script).await;
    assert_eq!(answer["code"], json!("document_conflict"), "{answer}");
    let message = answer["message"].as_str().unwrap();
    assert!(message.contains("nothing is written"), "{message}");
    assert_eq!(stored(&host, "c", "a").await["mine"], Value::Null);
}

/// What the transaction made itself is no change by somebody else.
#[tokio::test]
async fn its_own_new_edge_collection_is_not_in_the_way() {
    let host = Host::empty();
    let script = r#"graph.transaction(function()
        graph.create_document("v", { _key = "a" })
        graph.create_document("v", { _key = "b" })
        graph.upsert_edge("v/a", "v/b", "knows", nil, { edge_collection = "fresh" })
    end)
    return #graph.neighbors("v/a", { edge_collection = "fresh", direction = "outbound" })"#;
    assert_eq!(host.answer(script).await, json!(1));
    let collections = host.store.list_collections().await.unwrap();
    let fresh = collections.iter().find(|info| info.name == "fresh");
    assert_eq!(fresh.unwrap().collection_type, "edge");
}

/// What an index knows is not read from the documents in a transaction either.
#[tokio::test]
async fn a_count_reads_no_document() {
    let host = small().await;
    let script = r#"return graph.transaction(function()
        return graph.query([=[EXPLAIN ANALYZE FOR d IN c
            COLLECT AGGREGATE m = MAX(d._key) WITH COUNT INTO n RETURN [m, n]]=])[1].sources[1]
    end)"#;
    let source = host.answer(script).await;
    assert_eq!(source["rows"], 0, "{source}");
    let by_key = json!({ "index": "primary", "field": "_key" });
    assert_eq!(source["aggregates"], json!({ "m": by_key, "n": by_key }));
}
