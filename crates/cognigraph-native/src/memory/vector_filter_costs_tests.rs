//! What a paged search with a filter reads: it takes the way that costs less,
//! and the ways not taken do not add up without end.

use cognigraph_core::{BatchOp, FieldPredicate, GraphBackend, PredicateOp};
use serde_json::json;

use super::sets_tests::{DOCS, Pair, document, field, found, is, keys};

/// The rows from `group` on: about half of them pass, for a group near 20.
pub(super) fn from(group: usize) -> Vec<FieldPredicate> {
    vec![field(&["group"], PredicateOp::Ge, json!(group))]
}

/// A filter that half of the rows pass is answered from the nearest ones. Once
/// the rows judged for it add up to a walk, one walk ends that. A walk reads
/// the documents without a vector too.
#[tokio::test]
async fn a_filter_answered_from_the_nearest_is_walked_for_when_that_is_cheaper() {
    for without_vector in [0, 1_500] {
        let pair = Pair::new().await;
        let bare = |i: usize| json!({"_key": format!("w{i:04}"), "group": i % 40});
        pair.insert((0..without_vector).map(bare).collect());
        let documents = (DOCS + without_vector) as u64;
        // The file is built first.
        keys(&pair.paged, &[1.0, 0.0], &is("group", json!(1)));
        let search = |filter: &[FieldPredicate]| {
            pair.reads(|| {
                let [paged, memory] = pair
                    .both()
                    .map(|backend| found(backend, &[1.0, 0.0], 1, None, filter));
                assert_eq!(paged, memory);
            })
        };
        let mut judged = 0;
        loop {
            // 32 candidates are ranked, of 100 rows that are judged at most,
            // and the best is read.
            let (reads, ranked, walks) = search(&from(20));
            assert_eq!(ranked, 32);
            if walks == 1 {
                break;
            }
            assert!(reads > 32, "the nearest were judged");
            judged += reads - 1;
            assert!(judged < documents, "no walk after {judged} rows");
        }
        assert!(judged >= documents / 2, "a walk after {judged} rows");
        for _ in 0..20 {
            assert_eq!(search(&from(20)), (1, 32, 0));
        }
        // Filters that differ do not add up.
        for group in 21..25 {
            assert_eq!(search(&from(group)).2, 0);
        }
    }
}

/// When many rows were written, the nearest can answer for less than judging
/// all of them, but not search after search.
#[tokio::test]
async fn many_written_rows_are_judged_when_that_is_cheaper() {
    let pair = Pair::new().await;
    // 2,000 in all, so that 200 can be written before a new file is built.
    pair.insert((DOCS..2_000).map(document).collect());
    let all = vec![field(&["n"], PredicateOp::Ge, json!(0))];
    let search = || {
        pair.reads(|| {
            let [paged, memory] = pair
                .both()
                .map(|backend| found(backend, &[1.0, 0.0], 1, None, &all));
            assert_eq!(paged, memory);
        })
    };
    // So many are asked for that the nearest do not do, and a walk is made.
    found(&pair.paged, &[1.0, 0.0], 150, None, &all);
    assert_eq!(search(), (1, 32, 0));

    let rewrite = async |rows: usize| {
        let update = |i: usize| BatchOp::Update {
            collection: "vecs".into(),
            key: format!("v{}", 1_000 + i),
            merge: json!({"seen": true}),
        };
        for backend in pair.both() {
            let ops = (0..rows).map(update).collect();
            backend.execute_batch(ops).await.unwrap();
        }
    };
    // Every row passes, so the nearest 32 do. One of them costs as much as
    // four that were written.
    rewrite(100).await;
    assert_eq!(search(), (100 + 1, 32, 0), "too few");
    rewrite(150).await;
    assert_eq!(search(), (32 + 1, 32, 0), "the nearest");
    assert_eq!(search(), (150 + 1, 32, 0), "the written ones");
    assert_eq!(search(), (1, 32, 0));
    // The same rows many times are few rows.
    for _ in 0..10 {
        rewrite(20).await;
    }
    assert_eq!(search(), (20 + 1, 32, 0));
    // It starts over: the nearest first.
    rewrite(150).await;
    assert_eq!(search(), (32 + 1, 32, 0));
    assert_eq!(pair.paged.sidecar_rebuild_count(), 1);
    pair.check(&all, "all of it");
}

/// What passes is known: a search reads the ten vectors it ranks, the three
/// documents it returns and, once, each one written since the last search with
/// the filter.
#[tokio::test]
async fn only_the_rows_written_since_are_judged() {
    let pair = Pair::new().await;
    let filter = is("group", json!(39));
    let search = |query: [f64; 2]| pair.reads(|| drop(keys(&pair.paged, &query, &filter)));
    assert_eq!(search([1.0, 0.0]).2, 1);
    assert_eq!(search([0.6, 0.8]), (3, 10, 0));

    for i in 0..20 {
        pair.update(&format!("v{i:03}"), json!({"seen": true}))
            .await;
    }
    assert_eq!(search([1.0, 0.0]), (3 + 20, 10, 0));
    assert_eq!(search([0.6, 0.8]), (3, 10, 0));
    // One of them again, and it passes now.
    pair.update("v003", json!({"group": 39})).await;
    assert_eq!(search([1.0, 0.0]), (3 + 1, 11, 0));
    assert_eq!(search([1.0, 0.0]), (3, 11, 0));
    // A deleted row is neither judged nor ranked.
    pair.delete("v003").await;
    assert_eq!(search([1.0, 0.0]), (3, 10, 0));
    pair.check(&filter, "all of it");
}
