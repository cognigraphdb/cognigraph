//! Rows from a list, a search or a traversal, computed again after a change:
//! none may take the place of another one, or be left out in silence.

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_query::ExecutionError;
use serde_json::{Value, json};

use super::meddler::{Act, Meddler, delete, insert, merge};

fn refused(answer: &Result<Vec<Value>, ExecutionError>) -> bool {
    matches!(answer, Err(ExecutionError::Conflict(_)))
}

/// Entries of one document name the documents to write.
async fn log(entries: Value) -> Meddler {
    let docs = ["a", "b"].map(|key| json!({"_key": key}));
    let store = Meddler::new("c", &docs).await;
    let log = json!({"_key": "log", "entries": entries});
    store.store.create_document("c", log).await.unwrap();
    store
}

const FROM_LOG: &str = "FOR x IN (FOR o IN c FILTER o._key == \"log\" FOR e IN o.entries \
    RETURN {k: e.k, amount: e.amount}) UPDATE x.k WITH {last: x.amount} IN c RETURN NEW.last";

#[tokio::test]
async fn rows_for_one_document_are_not_mistaken_for_each_other() {
    let entry = |key: &str, amount: i32| json!({"k": key, "amount": amount});
    for now in [
        json!([entry("b", 10), entry("b", 20)]),
        // The one that is left was the first row's.
        json!([entry("b", 1)]),
        json!([entry("b", 3)]),
    ] {
        let store = log(json!([entry("b", 1), entry("b", 2)])).await.before(
            1,
            vec![
                merge("c", "log", json!({"entries": now})),
                merge("c", "b", json!({"note": "x"})),
            ],
        );
        let answer = store.run(FROM_LOG).await;
        assert!(refused(&answer), "{now}: {answer:?}");
        assert_eq!(store.stored("c", "b", "last").await, 1, "{now}");
    }

    // Nor can the first of two be told from the second.
    let entries = |b: i32, c: i32| json!([entry("a", 1), entry("b", b), entry("b", c)]);
    let now = json!({"entries": entries(10, 20)});
    let store = log(entries(1, 2)).await.before(
        1,
        vec![
            merge("c", "log", now),
            merge("c", "b", json!({"note": "x"})),
        ],
    );
    let answer = store.run(FROM_LOG).await;
    assert!(refused(&answer), "{answer:?}");
    assert_eq!(store.stored("c", "b", "last").await, Value::Null);

    // Unchanged entries are known by their values, and one that is the only
    // one for its document by its key.
    let touch = || merge("c", "b", json!({"note": "x"}));
    let store = log(json!([entry("b", 1), entry("b", 2)]))
        .await
        .before(1, vec![touch()]);
    assert_eq!(store.run(FROM_LOG).await.unwrap(), [json!(1), json!(2)]);
    let now = json!([entry("a", 10), entry("b", 20)]);
    let store = log(json!([entry("a", 1), entry("b", 2)]))
        .await
        .before(1, vec![merge("c", "log", json!({"entries": now})), touch()]);
    assert_eq!(store.run(FROM_LOG).await.unwrap(), [json!(1), json!(20)]);
}

/// Which row it is cannot be told from what an `UPSERT` searches for.
#[tokio::test]
async fn an_upsert_from_a_list_is_not_mistaken_for_another_one() {
    let query = "FOR x IN (FOR o IN c FILTER o._key == \"log\" FOR e IN o.entries \
        RETURN {n: e.n, amount: e.amount}) \
        UPSERT {name: x.n} INSERT {name: x.n} UPDATE {last: x.amount} IN c";
    let entries = |a: i32, b: i32| json!([{"n": "b", "amount": a}, {"n": "b", "amount": b}]);
    let store = log(entries(1, 2)).await;
    let named = json!({"name": "b"});
    let store = store.before(
        1,
        vec![
            merge("c", "log", json!({"entries": entries(10, 20)})),
            merge("c", "b", json!({"note": "x"})),
        ],
    );
    store.store.update_document("c", "b", named).await.unwrap();
    let answer = store.run(query).await;
    assert!(refused(&answer), "{answer:?}");
    assert_eq!(store.stored("c", "b", "last").await, 1);
}

/// Another writer adds two better hits, so that `b` is not among the two
/// best any more. Has the statement moved it out itself?
#[tokio::test]
async fn a_hit_that_has_lost_its_place_is_not_left_out_in_silence() {
    let docs = [
        json!({"_key": "a", "n": 0, "text": "word word", "embedding": [1.0, 0.0]}),
        json!({"_key": "b", "n": 0, "text": "word and", "embedding": [0.9, 0.1]}),
    ];
    let better = |key: &str| {
        insert(
            "c",
            json!({"_key": key, "text": "word word", "embedding": [1.0, 0.0]}),
        )
    };
    let touch = || merge("c", "b", json!({"n": 10}));
    for source in [
        "TEXT_SEARCH(c, \"word\", [\"text\"]) OPTIONS {k: 2}",
        "VECTOR_SEARCH(c, [1, 0]) OPTIONS {k: 2}",
    ] {
        let query = format!("FOR d IN {source} UPDATE d._key WITH {{n: d.n + 1}} IN c RETURN NEW");
        let store = Meddler::new("c", &docs)
            .await
            .before(1, vec![better("x"), better("y"), touch()]);
        let answer = store.run(&query).await;
        assert!(refused(&answer), "{source}: {answer:?}");
        assert_eq!(store.stored("c", "a", "n").await, 1, "{source}");
        assert_eq!(store.stored("c", "b", "n").await, 10, "{source}");

        // Nothing is written yet: the two best are taken again.
        let store = Meddler::new("c", &docs).await.before(
            0,
            vec![better("x"), better("y"), merge("c", "a", json!({"n": 5}))],
        );
        let query = format!("FOR d IN {source} UPDATE d._key WITH {{n: 7}} IN c RETURN NEW._key");
        assert_eq!(store.run(&query).await.unwrap().len(), 2, "{source}");
        assert_eq!(store.stored("c", "b", "n").await, 0, "{source}");

        // A deleted document is no riddle.
        let store = Meddler::new("c", &docs)
            .await
            .before(1, vec![delete("c", "b")]);
        assert_eq!(store.run(&query).await.unwrap(), [json!("a")], "{source}");
    }
}

/// The row's own document is gone, whatever else it was computed from.
#[tokio::test]
async fn a_deleted_document_is_left_out_beside_a_total_of_what_was_written() {
    let docs = ["a", "b", "c"].map(|key| json!({"_key": key, "n": 1}));
    let store = Meddler::new("c", &docs)
        .await
        .before(1, vec![delete("c", "b")]);
    let query = "FOR d IN c LET all = LENGTH((FOR x IN c RETURN 1)) \
        UPDATE d._key WITH {all: all} IN c RETURN NEW._key";
    assert_eq!(store.run(query).await.unwrap(), [json!("a"), json!("c")]);
}

/// Edges stay when their vertex is deleted, and a walk over them still
/// gives its `_id`.
#[tokio::test]
async fn a_vertex_that_was_deleted_is_left_out() {
    let docs = ["a", "b", "c"].map(|key| json!({"_key": key, "n": 0}));
    for (depth, write) in [("1..1", 0), ("1..1", 1), ("1..2", 0), ("1..2", 1)] {
        for change in ["REMOVE v._key", "UPDATE v._key WITH {n: 1}"] {
            let store = Meddler::new("c", &docs).await;
            store
                .store
                .ensure_collection("has", CollectionType::Edge)
                .await
                .unwrap();
            for key in ["a", "b", "c"] {
                let edge = json!({"_key": key, "_from": "lists/0", "_to": format!("c/{key}")});
                store.store.create_edge("has", edge).await.unwrap();
            }
            // The other writer deletes the document that is written next.
            let gone = ["a", "b"][write];
            let store = store.before(write, vec![delete("c", gone)]);
            let query =
                format!("FOR v IN {depth} OUTBOUND \"lists/0\" has {change} IN c RETURN v._key");
            let expected: Vec<Value> = ["a", "b", "c"]
                .into_iter()
                .filter(|key| *key != gone)
                .map(Value::from)
                .collect();
            let answer = store
                .run(&query)
                .await
                .unwrap_or_else(|e| panic!("{query} {write}: {e}"));
            assert_eq!(answer, expected, "{query} {write}");
        }
    }
}

/// Then every document counts as a changed one, a new one too.
#[tokio::test]
async fn an_upsert_inserts_after_the_collection_was_made_anew() {
    let query = "UPSERT {name: \"x\"} INSERT {name: \"x\", n: 1} UPDATE {n: 2} IN c RETURN NEW.n";
    let store = Meddler::new("c", &[json!({"_key": "a"})])
        .await
        .act(0, Act::Recreate("c", vec![]));
    assert_eq!(store.run(query).await.unwrap(), [json!(1)]);
    assert_eq!(store.keys("c").await.len(), 1);

    let docs = ["a", "b"].map(|key| json!({"_key": key, "x": key}));
    let query = "FOR d IN c UPSERT {name: d.x} INSERT {name: d.x} UPDATE {seen: true} IN c \
        RETURN NEW.name";
    let store = Meddler::new("c", &docs)
        .await
        .act(1, Act::Recreate("c", docs.to_vec()));
    assert_eq!(store.run(query).await.unwrap(), [json!("a"), json!("b")]);
    assert_eq!(store.keys("c").await.len(), 3);
}
