//! A write to the path between two documents. There is one row, so when its
//! document has changed the whole statement is computed again: another path
//! may be the shortest now.

use cognigraph_core::{BatchOp, CollectionType, GraphBackend};
use serde_json::{Value, json};

use super::meddler::{Meddler, delete, insert, merge};

fn edge(key: &str, from: &str, to: &str, confidence: f64) -> Value {
    json!({"_key": key, "_from": format!("n/{from}"), "_to": format!("n/{to}"),
        "confidence": confidence})
}

/// Two parallel edges from `a` to `b`, `k1` the better one, and a way over `c`.
async fn graph() -> Meddler {
    let docs = ["a", "b", "c"].map(|key| json!({"_key": key}));
    let meddler = Meddler::new("n", &docs).await;
    let store = &meddler.store;
    store
        .ensure_collection("rel", CollectionType::Edge)
        .await
        .unwrap();
    let edges = vec![
        edge("k1", "a", "b", 0.9),
        edge("k2", "a", "b", 0.5),
        edge("k3", "a", "c", 0.6),
        edge("k4", "c", "b", 0.6),
    ];
    store.bulk_insert("rel", edges).unwrap();
    meddler
}

/// What the statement returned, and the edges it has marked, when `ops` come
/// before its first write.
async fn marked(query: &str, ops: Vec<BatchOp>) -> (Vec<Value>, Vec<Value>, Meddler) {
    let meddler = graph().await.before(0, ops);
    let returned = meddler.run(query).await.unwrap();
    let marked = "FOR e IN rel FILTER e.seen SORT e._key RETURN e._key";
    let marked = meddler.run(marked).await.unwrap();
    (returned, marked, meddler)
}

const LAST_EDGE: &str = r#"FOR v, e IN 1..3 OUTBOUND "n/a" TO "n/b" rel
    UPDATE e._key WITH { seen: true } IN rel RETURN NEW._key"#;

#[tokio::test]
async fn another_edge_is_written_when_the_path_has_changed() {
    let by_score = LAST_EDGE.replace("rel\n", "rel OPTIONS { prefer: \"score\" }\n");
    for (query, ops, wanted) in [
        // The other edge is the better one now.
        (
            LAST_EDGE,
            vec![merge("rel", "k1", json!({"confidence": 0.1}))],
            vec!["k2"],
        ),
        (LAST_EDGE, vec![delete("rel", "k1")], vec!["k2"]),
        // The way over `c` is what is left, or what scores best.
        (
            LAST_EDGE,
            vec![delete("rel", "k1"), delete("rel", "k2")],
            vec!["k4"],
        ),
        (
            &by_score,
            vec![
                merge("rel", "k1", json!({"confidence": 0.1})),
                merge("rel", "k2", json!({"confidence": 0.1})),
            ],
            vec!["k4"],
        ),
        // Still the shortest.
        (
            LAST_EDGE,
            vec![merge("rel", "k1", json!({"note": "mine"}))],
            vec!["k1"],
        ),
        // No path is left.
        (
            LAST_EDGE,
            vec![
                delete("rel", "k1"),
                delete("rel", "k2"),
                delete("rel", "k3"),
            ],
            vec![],
        ),
    ] {
        let (returned, marked, meddler) = marked(query, ops.clone()).await;
        assert_eq!(returned, wanted, "{query} after {ops:?}");
        assert_eq!(marked, wanted, "{query} after {ops:?}");
        // The other writer's change is kept.
        let first = meddler.store.get_document("rel", "k1").await.unwrap();
        if let Some(BatchOp::Update { merge, .. }) = ops.first() {
            let (name, value) = merge.as_object().unwrap().iter().next().unwrap();
            assert_eq!(first.unwrap()[name], *value, "{query}");
        }
    }
}

/// The document written is the target itself.
#[tokio::test]
async fn the_target_is_written_with_what_the_path_is_now() {
    let query = r#"FOR v, e, p IN 1..3 OUTBOUND "n/a" TO "n/b" rel
        UPDATE v._key WITH { via: e._key, hops: p.depth } IN n RETURN [NEW.via, NEW.hops, NEW.note]"#;
    let ops = vec![
        merge("n", "b", json!({"note": "mine"})),
        delete("rel", "k1"),
        delete("rel", "k2"),
    ];
    let meddler = graph().await.before(0, ops);
    let returned = meddler.run(query).await.unwrap();
    assert_eq!(returned, [json!(["k4", 2, "mine"])]);
    // A target that is gone is not written, though a path still leads there.
    let meddler = graph().await.before(0, vec![delete("n", "b")]);
    let write = r#"FOR v IN 1..3 OUTBOUND "n/a" TO "n/b" rel
        FILTER v._key != null UPDATE v._key WITH { seen: true } IN n RETURN NEW._key"#;
    assert_eq!(meddler.run(write).await.unwrap(), Vec::<Value>::new());
}

/// A list made from the path follows the rule of lists.
#[tokio::test]
async fn a_list_from_the_path_is_made_again() {
    let query = r#"FOR e IN (FOR v, e IN 1..3 OUTBOUND "n/a" TO "n/b" rel RETURN e)
        UPDATE e._key WITH { seen: true } IN rel RETURN NEW._key"#;
    let ops = vec![
        delete("rel", "k1"),
        insert("rel", edge("k0", "a", "b", 1.0)),
    ];
    let (returned, marked, _) = marked(query, ops).await;
    assert_eq!(returned, ["k0"]);
    assert_eq!(marked, ["k0"]);
}
