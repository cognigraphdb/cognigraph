//! Statements of several rows, with a change between two of their writes.

use std::sync::atomic::Ordering;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_query::{ExecutionBudget, ExecutionError};
use serde_json::{Value, json};

use super::meddler::{Meddler, delete, merge};

fn counters() -> [Value; 3] {
    ["a", "b", "c"].map(|key| json!({"_key": key, "n": 0, "group": 1}))
}

/// Each statement adds 1 to a, b and c. Another writer adds 10 to b, before
/// b is written and after a has been.
#[tokio::test]
async fn only_the_changed_row_is_computed_again_in_every_kind_of_source() {
    for source in [
        "FOR d IN c",
        "FOR d IN c FILTER d.group == 1",
        "FOR d IN (FOR x IN c FILTER x.group == 1 SORT x._key LIMIT 10 RETURN x)",
        "FOR d IN (FOR x IN c SORT x._key LIMIT 0, 3 RETURN x)",
        "FOR k IN [\"a\", \"b\", \"c\"] LET d = FIRST((FOR x IN c FILTER x._key == k RETURN x))",
        "FOR k IN @keys LET d = FIRST((FOR x IN c FILTER x._key == k RETURN x))",
        "FOR k IN (FOR l IN lists RETURN l.k) \
         LET d = FIRST((FOR x IN c FILTER x._key == k RETURN x))",
        "FOR l IN lists LET d = FIRST((FOR x IN c FILTER x._key == l.k RETURN x))",
        "FOR d IN 1..1 OUTBOUND \"lists/0\" has",
        "FOR d IN TEXT_SEARCH(c, \"word\", [\"text\"])",
        "FOR d IN VECTOR_SEARCH(c, [1, 0])",
    ] {
        let docs = counters().map(|mut doc| {
            doc["text"] = json!("a word");
            doc["embedding"] = json!([1.0, 0.0]);
            doc
        });
        let store = Meddler::new("c", &docs)
            .await
            .before(1, vec![merge("c", "b", json!({"n": 10}))]);
        for (n, key) in ["a", "b", "c"].iter().enumerate() {
            let list = json!({"_key": n.to_string(), "k": key});
            store.store.create_document("lists", list).await.unwrap();
        }
        store
            .store
            .ensure_collection("has", CollectionType::Edge)
            .await
            .unwrap();
        for key in ["a", "b", "c"] {
            let edge = json!({"_key": key, "_from": "lists/0", "_to": format!("c/{key}")});
            store.store.create_edge("has", edge).await.unwrap();
        }
        let query =
            format!("{source} UPDATE d._key WITH {{n: d.n + 1}} IN c RETURN [NEW._key, NEW.n]");
        let binds: &[_] = match source.contains("@keys") {
            true => &[("keys", json!(["a", "b", "c"]))],
            false => &[],
        };
        let answer = store
            .run_within(&query, binds, ExecutionBudget::default())
            .await;
        assert_eq!(
            json!(answer.unwrap_or_else(|e| panic!("{source}: {e}"))),
            json!([["a", 1], ["b", 11], ["c", 1]]),
            "{source}"
        );
        assert_eq!(store.writes.load(Ordering::SeqCst), 4, "{source}");
    }
}

#[tokio::test]
async fn a_row_that_no_longer_matches_is_left_out_of_the_answer() {
    for change in [merge("c", "b", json!({"group": 2})), delete("c", "b")] {
        for source in [
            "FOR d IN c FILTER d.group == 1",
            "FOR d IN (FOR x IN c FILTER x.group == 1 SORT x._key LIMIT 3 RETURN x)",
        ] {
            let store = Meddler::new("c", &counters())
                .await
                .before(1, vec![change.clone()]);
            let query = format!("{source} UPDATE d._key WITH {{n: 1}} IN c RETURN NEW._key");
            assert_eq!(
                store
                    .run(&query)
                    .await
                    .unwrap_or_else(|e| panic!("{source}: {e}")),
                [json!("a"), json!("c")],
                "{source}"
            );
        }
    }
}

/// The first of them is not in the list again by itself, but it was when the
/// rows were made.
#[tokio::test]
async fn a_row_keeps_its_place_after_an_offset() {
    let store = Meddler::new("c", &counters())
        .await
        .before(1, vec![merge("c", "c", json!({"n": 10}))]);
    let query = "FOR d IN (FOR x IN c SORT x._key LIMIT 1, 2 RETURN x) \
        UPDATE d._key WITH {n: d.n + 1} IN c RETURN [NEW._key, NEW.n]";
    let answer = store.run(query).await.unwrap();
    assert_eq!(json!(answer), json!([["b", 1], ["c", 11]]));
}

/// The row is written where its turn is, so the place it frees is there for
/// the next one.
#[tokio::test]
async fn a_unique_value_is_still_handed_on_from_row_to_row() {
    let docs = [2, 3, 4].map(|pos| json!({"_key": pos.to_string(), "pos": pos}));
    let store = Meddler::new("c", &docs)
        .await
        .unique("c", "pos")
        .await
        .before(0, vec![merge("c", "2", json!({"note": "x"}))]);
    let query = "FOR d IN c UPDATE d._key WITH {pos: d.pos - 1} IN c RETURN NEW.pos";
    assert_eq!(
        store.run(query).await.unwrap(),
        [json!(1), json!(2), json!(3)]
    );
}

/// The rows before a failing one are written, one that had to be computed
/// again included.
#[tokio::test]
async fn a_failing_row_keeps_the_rows_before_it() {
    let docs = [
        json!({"_key": "a", "n": 0, "to": "a"}),
        json!({"_key": "b", "n": 0, "to": "no such document"}),
    ];
    let store = Meddler::new("c", &docs)
        .await
        .before(0, vec![merge("c", "a", json!({"n": 10}))]);
    let answer = store
        .run("FOR d IN c UPDATE d.to WITH {n: d.n + 1} IN c")
        .await;
    assert!(
        matches!(answer, Err(ExecutionError::DocumentNotFound { .. })),
        "{answer:?}"
    );
    assert_eq!(store.stored("c", "a", "n").await, 11);
}

/// The statement's own writes to a document are not somebody else's.
#[tokio::test]
async fn rows_that_write_one_document_do_not_stop_each_other() {
    let query = "FOR x IN [1, 2, 3] \
        LET d = FIRST((FOR y IN c FILTER y._key == \"a\" RETURN y)) \
        UPDATE \"a\" WITH {n: d.n + x} IN c RETURN NEW.n";
    let store = Meddler::new("c", &counters()).await;
    assert_eq!(
        store.run(query).await.unwrap(),
        [json!(1), json!(2), json!(3)]
    );
    assert_eq!(store.writes.load(Ordering::SeqCst), 3);

    let upserts = "FOR x IN [1, 2] LET all = LENGTH((FOR y IN c RETURN 1)) \
        UPSERT {name: \"new\"} INSERT {name: \"new\", n: x} UPDATE {n: x, all: all} IN c";
    let store = Meddler::new("c", &counters()).await;
    store.run(upserts).await.unwrap();
    assert_eq!(store.keys("c").await.len(), 4);
    assert_eq!(store.writes.load(Ordering::SeqCst), 2);
}

/// Every row was computed before the statement wrote anything. A row that is
/// computed again reads what it wrote, so a result that differs may be its
/// own doing: it is refused, never written or left out in silence.
#[tokio::test]
async fn a_row_that_would_read_the_statements_own_writes_is_refused() {
    let change = || vec![merge("c", "b", json!({"note": "changed"}))];
    for query in [
        // An aggregate over documents that are being written.
        "FOR d IN c LET total = SUM((FOR x IN c RETURN x.n + 1)) \
         UPDATE d._key WITH {n: total} IN c",
        // Fewer are open now, because the statement closed one.
        "FOR d IN c LET open = LENGTH((FOR x IN c FILTER x.group == 1 RETURN 1)) \
         FILTER d.group == 1 AND open > 2 UPDATE d._key WITH {group: 2, n: 7} IN c",
        // The list the key is taken from has moved on.
        "FOR i IN [0, 1] LET free = (FOR x IN c FILTER x.group == 1 SORT x._key RETURN x._key) \
         UPDATE free[i] WITH {group: 3 + i} IN c",
        // A list of values that no longer say which document they are from.
        "FOR v IN (FOR x IN c SORT x._key RETURN {k: x._key, s: LENGTH(x.done)}) \
         UPDATE v.k WITH {n: v.s, done: [1]} IN c RETURN NEW",
    ] {
        let store = Meddler::new("c", &counters()).await.before(1, change());
        let last = query.contains("done");
        if last {
            // Its values are the same, so the row is written.
            store.run(query).await.unwrap();
            continue;
        }
        let answer = store.run(query).await;
        assert!(
            matches!(answer, Err(ExecutionError::Conflict(_))),
            "{query}: {answer:?}"
        );
        assert_eq!(store.stored("c", "b", "group").await, 1, "{query}");
        assert_eq!(store.stored("c", "b", "n").await, 0, "{query}");
    }
}

#[tokio::test]
async fn two_rows_for_one_document_with_a_change_between_them() {
    // The values are taken from the document: which part is the first row's?
    let sum = "FOR s IN src LET cur = FIRST((FOR d IN c FILTER d._key == s.t RETURN d.n)) \
        UPDATE s.t WITH {n: cur + s.n} IN c";
    let source = async |store: &Meddler| {
        for n in [1, 2] {
            let doc = json!({"_key": n.to_string(), "t": "a", "n": n});
            store.store.create_document("src", doc).await.unwrap();
        }
    };
    let store = Meddler::new("c", &counters())
        .await
        .before(1, vec![merge("c", "a", json!({"n": 10}))]);
    source(&store).await;
    let answer = store.run(sum).await;
    assert!(
        matches!(answer, Err(ExecutionError::Conflict(_))),
        "{answer:?}"
    );
    assert_eq!(store.stored("c", "a", "n").await, 10);

    // The values do not depend on it.
    let last = "FOR s IN src LET cur = FIRST((FOR d IN c FILTER d._key == s.t RETURN d.group)) \
        UPDATE s.t WITH {n: cur + s.n} IN c RETURN NEW.n";
    let store = Meddler::new("c", &counters())
        .await
        .before(1, vec![merge("c", "a", json!({"other": 1}))]);
    source(&store).await;
    assert_eq!(store.run(last).await.unwrap(), [json!(2), json!(3)]);
    assert_eq!(store.stored("c", "a", "other").await, 1);
}

#[tokio::test]
async fn many_changed_rows_stay_within_the_memory_budget() {
    let text = "x".repeat(2000);
    let docs: Vec<Value> = (0..300)
        .map(|n| json!({"_key": format!("{n:03}"), "n": 0, "text": text}))
        .collect();
    let mut store = Meddler::new("c", &docs).await;
    // Every row is refused once: writes 0, 2, 4 and so on.
    for n in 0..300 {
        store = store.before(
            2 * n,
            vec![merge("c", &format!("{n:03}"), json!({"n": 10}))],
        );
    }
    let budget = |bytes| ExecutionBudget {
        max_memory_bytes: Some(bytes),
        ..ExecutionBudget::default()
    };
    let query =
        "FOR d IN c UPDATE d._key WITH {n: d.n + 1, size: LENGTH(d.text)} IN c RETURN NEW.n";
    // What the statement needs when nobody else writes.
    let (mut short, mut enough) = (0, 10_000_000);
    while enough - short > 1000 {
        let middle = (short + enough) / 2;
        let quiet = Meddler::new("c", &docs).await;
        match quiet.run_within(query, &[], budget(middle)).await {
            Ok(_) => enough = middle,
            Err(_) => short = middle,
        }
    }
    // One document more, which is read again while the others are held.
    let enough = enough + 10_000;
    let answer = store.run_within(query, &[], budget(enough)).await.unwrap();
    assert_eq!(answer, vec![json!(11); 300]);
}

#[tokio::test]
async fn distinct_and_the_order_of_the_answer_do_not_change() {
    let store = Meddler::new("c", &counters())
        .await
        .before(0, vec![merge("c", "a", json!({"group": 5}))]);
    let query = "FOR d IN c UPDATE d._key WITH {n: 1} IN c RETURN DISTINCT NEW.group";
    assert_eq!(store.run(query).await.unwrap(), [json!(5), json!(1)]);
}

/// A star with two edges to one vertex: `hub` to `a` (e1), `b` (e2, e3) and
/// from `b` on to `c` (e4). The vertices are in `c`.
async fn graph(store: &Meddler) {
    let collection = store.store.ensure_collection("has", CollectionType::Edge);
    collection.await.unwrap();
    for (key, from, to) in [
        ("e1", "hub", "a"),
        ("e2", "hub", "b"),
        ("e3", "hub", "b"),
        ("e4", "b", "c"),
    ] {
        let (from, to) = (format!("c/{from}"), format!("c/{to}"));
        let edge = json!({"_key": key, "_from": from, "_to": to, "w": 1});
        store.store.create_edge("has", edge).await.unwrap();
    }
}

#[tokio::test]
async fn an_edge_is_told_from_another_one_to_the_same_vertex() {
    let query = "FOR v, e IN 1..1 OUTBOUND \"c/hub\" has \
        UPDATE e._key WITH {w: e.w + 1} IN has RETURN [NEW._key, NEW.w]";
    // The edges are written in the order of their keys.
    for (write, edge) in [(0, 0), (1, 1), (1, 2), (2, 2)] {
        let store = Meddler::new("c", &counters()).await;
        graph(&store).await;
        let mut expected = json!([["e1", 2], ["e2", 2], ["e3", 2]]);
        expected[edge][1] = json!(11);
        let key = expected[edge][0].as_str().unwrap();
        let store = store.before(write, vec![merge("has", key, json!({"w": 10}))]);
        assert_eq!(json!(store.run(query).await.unwrap()), expected);
        for row in expected.as_array().unwrap() {
            assert_eq!(
                store.stored("has", row[0].as_str().unwrap(), "w").await,
                row[1]
            );
        }
    }
}

/// Two edges lead to `b`: the statement removes it once, after a change by
/// somebody else, and the second row finds it gone.
#[tokio::test]
async fn a_document_the_statement_has_removed_itself_is_left_out() {
    let query = "FOR v IN 1..1 OUTBOUND \"c/hub\" has REMOVE v._key IN c RETURN v._key";
    let store = Meddler::new("c", &counters()).await;
    graph(&store).await;
    let store = store.before(1, vec![merge("c", "b", json!({"n": 5}))]);
    assert_eq!(store.run(query).await.unwrap(), [json!("a"), json!("b")]);
    assert_eq!(store.keys("c").await, ["c"]);
}

/// The walk to `e4` leads over `e2`, which the statement has just removed.
#[tokio::test]
async fn a_walk_over_what_the_statement_removed_is_refused() {
    let query = "FOR v, e IN 1..2 OUTBOUND \"c/hub\" has OPTIONS {uniqueVertices: \"global\"} \
        REMOVE e._key IN has RETURN OLD._key";
    let store = Meddler::new("c", &counters()).await;
    graph(&store).await;
    let quiet = store.run(query).await.unwrap();
    assert_eq!(quiet, [json!("e1"), json!("e2"), json!("e4")]);

    // Over `e3` the walk still gets there.
    let store = Meddler::new("c", &counters()).await;
    graph(&store).await;
    let change = || vec![merge("has", "e4", json!({"w": 5}))];
    let store = store.before(2, change());
    assert_eq!(store.run(query).await.unwrap(), quiet);

    let store = Meddler::new("c", &counters()).await;
    graph(&store).await;
    store.store.delete_document("has", "e3").await.unwrap();
    let store = store.before(2, change());
    let answer = store.run(query).await;
    assert!(
        matches!(answer, Err(ExecutionError::Conflict(_))),
        "{answer:?}"
    );
    assert_eq!(store.keys("has").await, ["e4"]);
}
