//! Statements of one row, with a change right before their write.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_query::{ExecutionBudget, ExecutionError};
use serde_json::json;

use super::meddler::{Act, Meddler, delete, insert, merge};

const INCREMENT: &str =
    "FOR d IN c FILTER d._key == \"a\" UPDATE d._key WITH {n: d.n + 1} IN c RETURN NEW.n";

#[tokio::test]
async fn an_update_is_computed_from_the_document_it_writes() {
    let store = Meddler::new("c", &[json!({"_key": "a", "n": 0})])
        .await
        .before(0, vec![merge("c", "a", json!({"n": 10}))])
        .before(1, vec![merge("c", "a", json!({"n": 20}))]);
    assert_eq!(store.run(INCREMENT).await.unwrap(), [json!(21)]);
    assert_eq!(store.stored("c", "a", "n").await, 21);
    assert_eq!(store.writes.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn a_change_to_another_document_costs_nothing() {
    let docs = [json!({"_key": "a", "n": 0}), json!({"_key": "b", "n": 0})];
    let store = Meddler::new("c", &docs)
        .await
        .before(0, vec![merge("c", "b", json!({"n": 5}))]);
    assert_eq!(store.run(INCREMENT).await.unwrap(), [json!(1)]);
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_list_expanded_for_the_row_is_read_again_too() {
    let store = Meddler::new("c", &[json!({"_key": "a", "items": [{"n": 1}]})])
        .await
        .before(
            0,
            vec![merge("c", "a", json!({"items": [{"n": 1}, {"n": 2}]}))],
        );
    let query = "FOR d IN c FILTER 1 IN d.items[*].n \
                 UPDATE d._key WITH {all: d.items[*].n} IN c RETURN NEW.all[*]";
    assert_eq!(store.run(query).await.unwrap(), [json!([1, 2])]);
    assert_eq!(store.stored("c", "a", "all").await, json!([1, 2]));

    let store = Meddler::new("c", &[json!({"_key": "a", "items": [{"n": 1}]})])
        .await
        .before(0, vec![merge("c", "a", json!({"items": [{"n": 2}]}))]);
    assert_eq!(store.run(query).await.unwrap(), [json!(null); 0]);
    assert_eq!(store.stored("c", "a", "all").await, json!(null));
}

#[tokio::test]
async fn a_replace_keeps_a_field_another_writer_set() {
    let store = Meddler::new("c", &[json!({"_key": "a", "n": 1, "draft": true})])
        .await
        .before(0, vec![merge("c", "a", json!({"owner": "kim"}))]);
    let query = "FOR d IN c FILTER d.draft REPLACE d._key WITH UNSET(d, \"draft\") IN c";
    store.run(query).await.unwrap();
    assert_eq!(store.stored("c", "a", "owner").await, "kim");
    assert_eq!(store.stored("c", "a", "draft").await, json!(null));
}

#[tokio::test]
async fn a_document_that_no_longer_matches_is_left_alone() {
    for mutation in [
        "UPDATE d._key WITH {seen: true} IN c",
        "REPLACE d._key WITH {seen: true} IN c",
        "REMOVE d._key IN c",
    ] {
        let store = Meddler::new("c", &[json!({"_key": "a", "state": "old"})])
            .await
            .before(0, vec![merge("c", "a", json!({"state": "in use"}))]);
        let query = format!("FOR d IN c FILTER d.state == \"old\" {mutation} RETURN OLD._key");
        assert_eq!(
            store.run(&query).await.unwrap(),
            [json!(null); 0],
            "{query}"
        );
        assert_eq!(store.stored("c", "a", "state").await, "in use", "{query}");
        assert_eq!(store.stored("c", "a", "seen").await, json!(null), "{query}");
    }
}

#[tokio::test]
async fn a_deleted_document_is_left_out_and_not_written_back() {
    for mutation in [
        "UPDATE d._key WITH {n: d.n + 1} IN c",
        "REPLACE d._key WITH {n: d.n + 1} IN c",
        "REMOVE d._key IN c",
    ] {
        let store = Meddler::new("c", &[json!({"_key": "a", "n": 1})])
            .await
            .before(0, vec![delete("c", "a")]);
        let query = format!("FOR d IN c {mutation} RETURN OLD");
        assert_eq!(
            store.run(&query).await.unwrap(),
            [json!(null); 0],
            "{query}"
        );
        assert!(store.keys("c").await.is_empty(), "{query}");
    }
}

#[tokio::test]
async fn a_key_used_again_is_a_new_document() {
    let again = vec![
        delete("c", "a"),
        insert("c", json!({"_key": "a", "n": 100})),
    ];
    let store = Meddler::new("c", &[json!({"_key": "a", "n": 0})])
        .await
        .before(0, again);
    assert_eq!(store.run(INCREMENT).await.unwrap(), [json!(101)]);
}

#[tokio::test]
async fn an_import_or_a_new_collection_of_the_name_is_a_change() {
    let snapshot = json!({"collections": {"c": {
        "type": "document", "documents": {"a": {"_key": "a", "n": 30}}
    }}});
    for (act, expected) in [
        (Act::Import(snapshot), 31),
        (Act::Recreate("c", vec![json!({"_key": "a", "n": 50})]), 51),
    ] {
        let store = Meddler::new("c", &[json!({"_key": "a", "n": 0})])
            .await
            .act(0, act);
        assert_eq!(store.run(INCREMENT).await.unwrap(), [json!(expected)]);
    }
}

#[tokio::test]
async fn old_is_the_document_the_write_replaced() {
    for (query, expected) in [
        ("UPDATE \"a\" WITH {n: 5} IN c RETURN OLD.n", json!([10])),
        ("REPLACE \"a\" WITH {n: 5} IN c RETURN OLD.n", json!([10])),
        ("REMOVE \"a\" IN c RETURN OLD.n", json!([10])),
        ("FOR d IN c REMOVE d._key IN c RETURN OLD.n", json!([10])),
    ] {
        let store = Meddler::new("c", &[json!({"_key": "a", "n": 0})])
            .await
            .before(0, vec![merge("c", "a", json!({"n": 10}))]);
        assert_eq!(json!(store.run(query).await.unwrap()), expected, "{query}");
    }
}

/// A key the statement names itself is not a document it read: with it gone,
/// the answer is that of a statement that started after the delete.
#[tokio::test]
async fn a_named_document_that_was_deleted_answers_as_a_missing_one() {
    for (query, removes) in [
        ("UPDATE \"a\" WITH {n: 5} IN c RETURN OLD.n", false),
        ("REMOVE \"a\" IN c RETURN OLD.n", true),
    ] {
        let store = Meddler::new("c", &[json!({"_key": "a", "n": 0})])
            .await
            .before(0, vec![delete("c", "a")]);
        let answer = store.run(query).await;
        if removes {
            assert_eq!(answer.unwrap(), [json!(null)]);
        } else {
            assert!(
                matches!(answer, Err(ExecutionError::DocumentNotFound { .. })),
                "{answer:?}"
            );
        }
    }
}

#[tokio::test]
async fn a_write_that_depends_on_nothing_read_is_not_repeated() {
    let store = Meddler::new("c", &[json!({"_key": "a", "n": 0})])
        .await
        .before(0, vec![merge("c", "a", json!({"n": 10, "other": 1}))]);
    store.run("UPDATE \"a\" WITH {n: 5} IN c").await.unwrap();
    assert_eq!(store.stored("c", "a", "n").await, 5);
    assert_eq!(store.stored("c", "a", "other").await, 1);
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_claim_takes_the_next_free_job() {
    let docs = [
        json!({"_key": "1", "state": "new"}),
        json!({"_key": "2", "state": "new"}),
    ];
    let store = Meddler::new("jobs", &docs)
        .await
        .before(0, vec![merge("jobs", "1", json!({"state": "taken"}))]);
    let query = "FOR j IN (FOR x IN jobs FILTER x.state == \"new\" SORT x._key LIMIT 1 RETURN x) \
        UPDATE j._key WITH {state: \"taken\", by: \"me\"} IN jobs RETURN NEW._key";
    assert_eq!(store.run(query).await.unwrap(), [json!("2")]);
    assert_eq!(store.stored("jobs", "1", "by").await, json!(null));
}

/// The value was computed from a position another document has taken since.
#[tokio::test]
async fn a_stale_value_that_breaks_a_unique_index_is_computed_again() {
    let docs = [
        json!({"_key": "a", "slot": 1}),
        json!({"_key": "b", "slot": 9}),
    ];
    let store = Meddler::new("c", &docs)
        .await
        .unique("c", "slot")
        .await
        .before(
            0,
            vec![
                merge("c", "a", json!({"slot": 5})),
                merge("c", "b", json!({"slot": 2})),
            ],
        );
    let query = "FOR d IN c FILTER d._key == \"a\" \
        UPDATE d._key WITH {slot: d.slot + 1} IN c RETURN NEW.slot";
    assert_eq!(store.run(query).await.unwrap(), [json!(6)]);
}

#[tokio::test]
async fn an_edge_and_a_vertex_reached_by_one_are_protected_too() {
    let people = [json!({"_key": "a", "n": 0}), json!({"_key": "b", "n": 0})];
    let edge = json!({"_key": "e", "_from": "people/a", "_to": "people/b", "w": 1});
    for (query, change, expected) in [
        (
            "FOR e IN knows UPDATE e._key WITH {w: e.w + 1} IN knows RETURN NEW.w",
            merge("knows", "e", json!({"w": 7})),
            8,
        ),
        (
            "FOR v IN 1..1 OUTBOUND \"people/a\" knows \
             UPDATE v._key WITH {n: v.n + 1} IN people RETURN NEW.n",
            merge("people", "b", json!({"n": 7})),
            8,
        ),
        (
            "FOR v, e IN 1..1 OUTBOUND \"people/a\" knows \
             UPDATE e._key WITH {w: e.w + 1} IN knows RETURN NEW.w",
            merge("knows", "e", json!({"w": 7})),
            8,
        ),
    ] {
        let store = Meddler::new("people", &people)
            .await
            .before(0, vec![change]);
        store
            .store
            .ensure_collection("knows", CollectionType::Edge)
            .await
            .unwrap();
        store
            .store
            .create_edge("knows", edge.clone())
            .await
            .unwrap();
        assert_eq!(
            store.run(query).await.unwrap(),
            [json!(expected)],
            "{query}"
        );
    }
}

/// Somebody who changes the document before every attempt cannot hold the
/// statement for ever, with or without a time budget.
#[tokio::test]
async fn a_statement_that_never_gets_through_ends() {
    let store = Meddler::new("c", &[json!({"_key": "a", "n": 0})])
        .await
        .always(vec![merge("c", "a", json!({"at": "work"}))]);
    let budget = ExecutionBudget {
        time_budget_ms: Some(50),
        ..ExecutionBudget::default()
    };
    let started = Instant::now();
    let refused = store.run_within(INCREMENT, &[], budget).await;
    assert!(
        matches!(refused, Err(ExecutionError::TimeBudgetExceeded)),
        "{refused:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(5));

    for query in [INCREMENT, "UPDATE \"a\" WITH {n: 1} IN c RETURN OLD"] {
        let refused = store.run(query).await;
        assert!(
            matches!(refused, Err(ExecutionError::Conflict(_))),
            "{refused:?}"
        );
    }
    assert_eq!(store.stored("c", "a", "n").await, 0);
}

/// What a refused attempt read and held is given back.
#[tokio::test]
async fn attempts_do_not_add_up_against_the_budgets() {
    let text = "x".repeat(4000);
    let mut store = Meddler::new("c", &[json!({"_key": "a", "n": 0, "text": text})]).await;
    for write in 0..200 {
        store = store.before(write, vec![merge("c", "a", json!({"n": write}))]);
    }
    let budget = ExecutionBudget {
        max_source_rows: Some(3),
        max_intermediate_rows: Some(3),
        max_memory_bytes: Some(40_000),
        time_budget_ms: None,
    };
    let query = "FOR d IN c UPDATE d._key WITH {n: d.n + 1, copy: d.text} IN c RETURN OLD.n";
    assert_eq!(
        store.run_within(query, &[], budget).await.unwrap(),
        [json!(199)]
    );
}

/// A claim that had to wait must not write a time from before the wait.
#[tokio::test]
async fn a_single_row_that_is_computed_again_reads_the_clock_again() {
    let pause = || Act::Wait(Duration::from_millis(5));
    let store = Meddler::new("c", &[json!({"_key": "a"})])
        .await
        .act(0, pause())
        .act(0, Act::Query("UPDATE \"a\" WITH {changed: NOW()} IN c"))
        .act(0, pause());
    let query = "FOR d IN c UPDATE d._key WITH {t: NOW()} IN c RETURN NEW.t > NEW.changed";
    assert_eq!(store.run(query).await.unwrap(), [json!(true)]);
}
