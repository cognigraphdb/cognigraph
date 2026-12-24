//! `UPSERT` searches, then writes: the document it found, or a new one.

use std::sync::atomic::Ordering;

use cognigraph_query::ExecutionError;
use serde_json::json;

use super::meddler::{Meddler, delete, insert, merge};

#[tokio::test]
async fn a_document_that_stopped_matching_is_not_updated() {
    let store = Meddler::new("c", &[json!({"_key": "a", "email": "x", "n": 1})])
        .await
        .before(0, vec![merge("c", "a", json!({"email": "y"}))]);
    let query = "UPSERT {email: \"x\"} INSERT {_key: \"b\", email: \"x\", n: 5} UPDATE {n: 6} IN c \
        RETURN [OLD, NEW.n]";
    assert_eq!(store.run(query).await.unwrap(), [json!([null, 5])]);
    assert_eq!(store.stored("c", "a", "n").await, 1);
}

#[tokio::test]
async fn a_document_that_was_deleted_is_inserted() {
    let store = Meddler::new("c", &[json!({"_key": "a", "n": 1})])
        .await
        .before(0, vec![delete("c", "a")]);
    let query = "UPSERT {_key: \"a\"} INSERT {_key: \"a\", n: 5} UPDATE {n: 6} IN c RETURN NEW.n";
    assert_eq!(store.run(query).await.unwrap(), [json!(5)]);
}

#[tokio::test]
async fn a_document_another_writer_inserted_first_is_updated() {
    // By key, however often it comes and goes.
    let theirs = || insert("c", json!({"_key": "a", "email": "x", "n": 1}));
    let query = "UPSERT {_key: \"a\"} INSERT {_key: \"a\", n: 5} UPDATE {n: 6} IN c \
        RETURN [OLD.n, NEW.n]";
    let store = Meddler::new("c", &[])
        .await
        .before(0, vec![theirs()])
        .before(1, vec![delete("c", "a")])
        .before(2, vec![theirs()]);
    assert_eq!(store.run(query).await.unwrap(), [json!([1, 6])]);

    // By a field with a unique index.
    let query = "UPSERT {email: \"x\"} INSERT {email: \"x\", n: 5} UPDATE {n: 6} IN c \
        RETURN [OLD.n, NEW.n]";
    let store = Meddler::new("c", &[])
        .await
        .unique("c", "email")
        .await
        .before(0, vec![theirs()]);
    assert_eq!(store.run(query).await.unwrap(), [json!([1, 6])]);
    assert_eq!(store.keys("c").await, ["a"]);
}

/// A document that was there all along is a conflict, not a race.
#[tokio::test]
async fn an_insert_that_cannot_be_made_is_still_refused() {
    let docs = [json!({"_key": "taken", "email": "y", "tag": "t"})];
    for query in [
        "UPSERT {email: \"x\"} INSERT {_key: \"taken\", email: \"x\"} UPDATE {} IN c",
        "UPSERT {email: \"x\"} INSERT {email: \"x\", tag: \"t\"} UPDATE {} IN c",
    ] {
        let store = Meddler::new("c", &docs).await.unique("c", "tag").await;
        let answer = store.run(query).await;
        assert!(answer.is_err(), "{query}: {answer:?}");
        assert!(
            !matches!(answer, Err(ExecutionError::TimeBudgetExceeded)),
            "{answer:?}"
        );
        assert_eq!(store.keys("c").await, ["taken"]);
        assert_eq!(store.writes.load(Ordering::SeqCst), 1, "{query}");
    }
}

/// The search finds the current document, but the values are from the one the
/// body read.
#[tokio::test]
async fn values_the_body_read_are_not_written_over_a_change() {
    let query = "FOR d IN c UPSERT {_key: d._key} INSERT {_key: d._key, n: 1} \
        UPDATE {n: d.n + 1} IN c RETURN NEW.n";
    let store = Meddler::new(
        "c",
        &[json!({"_key": "a", "n": 0}), json!({"_key": "b", "n": 0})],
    )
    .await
    .before(0, vec![merge("c", "b", json!({"n": 10}))]);
    assert_eq!(store.run(query).await.unwrap(), [json!(1), json!(11)]);

    // Deleted after the body read it: nothing brings it back.
    let store = Meddler::new(
        "c",
        &[json!({"_key": "a", "n": 0}), json!({"_key": "b", "n": 0})],
    )
    .await
    .before(0, vec![delete("c", "b")]);
    assert_eq!(store.run(query).await.unwrap(), [json!(1)]);
    assert_eq!(store.keys("c").await, ["a"]);
}

/// The first row is computed again, because another writer has taken the tag
/// it was going to use. What it then inserts is the statement's own document:
/// the second row updates it at once.
#[tokio::test]
async fn a_row_computed_again_still_writes_for_its_statement() {
    let query = "FOR i IN [1, 2] \
        LET tag = FIRST((FOR y IN c FILTER y._key == \"next\" RETURN y.free)) \
        UPSERT {name: \"x\"} INSERT {_key: \"new\", name: \"x\", tag: tag} \
        UPDATE {times: i} IN c RETURN [NEW.tag, NEW.times]";
    let docs = [
        json!({"_key": "next", "tag": "-", "free": "one"}),
        json!({"_key": "other", "tag": "?"}),
    ];
    let taken = vec![
        merge("c", "other", json!({"tag": "one"})),
        merge("c", "next", json!({"free": "two"})),
    ];
    let store = Meddler::new("c", &docs)
        .await
        .unique("c", "tag")
        .await
        .before(0, taken);
    let answer = store.run(query).await.unwrap();
    assert_eq!(json!(answer), json!([["two", null], ["two", 2]]));
    assert_eq!(store.writes.load(Ordering::SeqCst), 3);
}
