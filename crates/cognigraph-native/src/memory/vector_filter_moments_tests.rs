//! Searches with a filter that overlap: with writes, with each other, and with
//! rows that cannot be read.

use std::sync::{Arc, Barrier};

use cognigraph_core::VectorSearchOpts;
use serde_json::json;

use super::super::paged_tests::PausePoint;
use super::super::paged_traversal_snapshot_tests::{hold, in_thread};
use super::costs_tests::from;
use super::sets_tests::{Pair, found, is, keys, walks};

/// What is written while a search is under way.
#[derive(Clone, Copy, Debug)]
enum Meanwhile {
    /// A row that passed no longer does.
    Leaves,
    /// One that did not does now.
    Joins,
    Deleted,
    LosesVector,
    New,
    /// Deleted, and there again without passing.
    Again,
    Everything,
}

impl Meanwhile {
    async fn write(self, pair: &Pair) {
        match self {
            Self::Leaves => pair.update("v039", json!({"group": 0})).await,
            Self::Joins => pair.update("v001", json!({"group": 39})).await,
            Self::Deleted => pair.delete("v079").await,
            Self::LosesVector => pair.replace("v079", json!({"group": 39})).await,
            Self::New => pair.insert(vec![
                json!({"_key": "new", "group": 39, "embedding": [1.0, 0.0]}),
            ]),
            Self::Again => {
                pair.delete("v079").await;
                pair.insert(vec![json!({"_key": "v079", "embedding": [1.0, 0.0]})]);
            }
            Self::Everything => {
                for write in [Self::Leaves, Self::Joins, Self::Deleted, Self::New] {
                    Box::pin(write.write(pair)).await;
                }
            }
        }
    }

    fn found_after(self) -> [&'static str; 3] {
        match self {
            Self::Leaves => ["v079", "v119", "v159"],
            Self::Joins => ["v001", "v039", "v079"],
            Self::Deleted | Self::LosesVector | Self::Again => ["v039", "v119", "v159"],
            Self::New => ["new", "v039", "v079"],
            Self::Everything => ["new", "v001", "v119"],
        }
    }
}

/// A search that is overtaken by writes answers for the moment it began, needs
/// no walk when another search made one, and does not spoil the next answer.
#[tokio::test]
async fn a_search_overtaken_by_writes_keeps_to_its_moment() {
    let filter = is("group", json!(39));
    let nearest = [1.0, 0.0];
    for write in [
        Meanwhile::Leaves,
        Meanwhile::Joins,
        Meanwhile::Deleted,
        Meanwhile::LosesVector,
        Meanwhile::New,
        Meanwhile::Again,
        Meanwhile::Everything,
    ] {
        for case in 0..8 {
            let [known, meanwhile, written] = [1, 2, 4].map(|bit| case & bit != 0);
            let case = format!(
                "{write:?}, known before {known}, searched meanwhile {meanwhile}, \
                 written before {written}"
            );
            let pair = Pair::new().await;
            // The file exists either way, or the writes would be in it.
            keys(&pair.paged, &nearest, &is("group", json!(1)));
            let before = walks(&pair.paged);
            if known {
                keys(&pair.paged, &nearest, &filter);
            }
            if written {
                // The search has these rows from a write already.
                for key in ["v001", "v039", "v079"] {
                    pair.update(key, json!({"seen": true})).await;
                }
            }
            let pause = hold(&pair.paged, PausePoint::IndexedRows);
            let slow = {
                let filter = filter.clone();
                in_thread(&pair.paged, move |backend| keys(backend, &nearest, &filter))
            };
            pause.wait();
            write.write(&pair).await;
            if meanwhile {
                let now = keys(&pair.paged, &nearest, &filter);
                assert_eq!(now, write.found_after(), "{case}");
            }
            pause.release();
            assert_eq!(slow.join().unwrap(), ["v039", "v079", "v119"], "{case}");
            for _ in 0..2 {
                let now = keys(&pair.paged, &nearest, &filter);
                assert_eq!(now, write.found_after(), "{case}");
            }
            assert_eq!(walks(&pair.paged) - before, 1, "{case}");
            pair.check(&filter, &case);
        }
    }
}

/// The search began when the row had no vector, and it has one again since.
#[tokio::test]
async fn a_search_overtaken_by_a_new_vector_does_not_find_it() {
    let filter = is("group", json!(39));
    let nearest = [1.0, 0.0];
    let pair = Pair::new().await;
    keys(&pair.paged, &nearest, &filter);
    pair.replace("v039", json!({"group": 39})).await;
    let pause = hold(&pair.paged, PausePoint::IndexedRows);
    let slow = {
        let filter = filter.clone();
        in_thread(&pair.paged, move |backend| keys(backend, &nearest, &filter))
    };
    pause.wait();
    let again = json!({"group": 39, "embedding": nearest});
    pair.replace("v039", again).await;
    let now = keys(&pair.paged, &nearest, &filter);
    assert_eq!(now, ["v039", "v079", "v119"]);
    pause.release();
    assert_eq!(slow.join().unwrap(), ["v079", "v119", "v159"]);
    pair.check(&filter, "all of it");
}

#[tokio::test]
async fn searches_that_need_the_same_walk_share_it() {
    let pair = Pair::new().await;
    keys(&pair.paged, &[1.0, 0.0], &is("group", json!(1)));
    let before = walks(&pair.paged);
    let start = Arc::new(Barrier::new(8));
    let searches: Vec<_> = (0..8)
        .map(|_| {
            let start = start.clone();
            in_thread(&pair.paged, move |backend| {
                start.wait();
                keys(backend, &[1.0, 0.0], &is("group", json!(39)))
            })
        })
        .collect();
    for search in searches {
        assert_eq!(search.join().unwrap(), ["v039", "v079", "v119"]);
    }
    assert_eq!(walks(&pair.paged) - before, 1);
}

/// A row that cannot be read fails the search, and nothing of it is kept.
#[tokio::test]
async fn an_unreadable_row_leaves_nothing_wrong_behind() {
    let pair = Pair::new().await;
    let filter = is("group", json!(39));
    let opts = VectorSearchOpts {
        threshold: None,
        limit: 3,
        model_name: None,
        filter: filter.clone(),
    };
    let store = pair.paged.require_store().unwrap();
    let failing = |key: Option<&str>| {
        *store.failing_row.lock().unwrap() = key.map(|key| ("vecs".into(), key.into()));
    };
    let search = || pair.paged.vector_search_impl("vecs", &[1.0, 0.0], &opts);
    // The file is built while every row can be read.
    pair.check(&is("group", json!(1)), "nothing");

    failing(Some("v399"));
    assert!(search().is_err(), "the walk met the row");
    failing(None);
    pair.check(&filter, "a walk that failed");

    pair.update("v002", json!({"group": 39})).await;
    failing(Some("v002"));
    assert!(search().is_err(), "the written row was judged");
    failing(None);
    pair.check(&filter, "a written row that could not be read");
}

/// A row that cannot be read does not fail a search that does not need it.
#[tokio::test]
async fn an_unreadable_row_far_away_fails_no_search_that_the_nearest_answer() {
    let pair = Pair::new().await;
    let filter = from(20);
    let store = pair.paged.require_store().unwrap();
    let failing = |key: Option<&str>| {
        *store.failing_row.lock().unwrap() = key.map(|key| ("vecs".into(), key.into()));
    };
    let search = |after: &str| {
        let [paged, memory] = [&*pair.paged, &pair.memory]
            .map(|backend| found(backend, &[1.0, 0.0], 1, None, &filter));
        assert_eq!(paged, memory, "{after}");
    };
    keys(&pair.paged, &[1.0, 0.0], &is("group", json!(1)));
    let before = walks(&pair.paged);

    failing(Some("v399"));
    for _ in 0..12 {
        search("a row that a walk cannot read");
    }
    assert!(walks(&pair.paged) > before, "a walk was tried");
    failing(None);
    let before = walks(&pair.paged);
    while walks(&pair.paged) == before {
        search("a walk that failed");
    }

    // What the walk found is known, and one row has to be judged.
    pair.update("v398", json!({"seen": true})).await;
    failing(Some("v398"));
    for _ in 0..12 {
        search("a written row that cannot be read");
    }
    failing(None);
    pair.check(&filter, "all of it");
}
