//! A paged search with a filter that an earlier search had and no index
//! answers. It finds what the collection has now, the collection is not walked
//! for it again, and of the rows only those written since are judged.
//!
//! The answers are compared with those of a backend in memory that gets the
//! same writes and judges every document in every search.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use cognigraph_core::{
    BatchOp, CollectionType, FieldPredicate, GraphBackend, IndexDef, IndexType, PredicateOp,
    VectorSearchOpts,
};
use serde_json::{Value, json};

use super::super::NativeBackend;
use super::super::paged_tests::Database;

/// A file is built again when more than 64 of its rows were written since.
pub(super) const DOCS: usize = 400;

pub(super) fn field(path: &[&str], op: PredicateOp, value: Value) -> FieldPredicate {
    FieldPredicate {
        path: path.iter().map(|name| name.to_string()).collect(),
        op,
        value,
    }
}

pub(super) fn is(name: &str, value: Value) -> Vec<FieldPredicate> {
    vec![field(&[name], PredicateOp::Eq, value)]
}

pub(super) fn found(
    backend: &NativeBackend,
    query: &[f64],
    limit: usize,
    model: Option<&str>,
    filter: &[FieldPredicate],
) -> Vec<(String, f64)> {
    let opts = VectorSearchOpts {
        threshold: None,
        limit,
        model_name: model.map(str::to_string),
        filter: filter.to_vec(),
    };
    let hits = backend.vector_search_impl("vecs", query, &opts).unwrap();
    let hits = hits.into_iter().map(|hit| {
        let key = hit.document["_key"].as_str().unwrap().to_string();
        (key, hit.score)
    });
    hits.collect()
}

pub(super) fn keys(
    backend: &NativeBackend,
    query: &[f64],
    filter: &[FieldPredicate],
) -> Vec<String> {
    let hits = found(backend, query, 3, None, filter).into_iter();
    hits.map(|(key, _)| key).collect()
}

pub(super) fn walks(backend: &NativeBackend) -> u64 {
    backend.filtered_scans.load(Ordering::SeqCst)
}

fn vector(i: usize) -> [f64; 2] {
    let angle = i as f64 / DOCS as f64;
    [angle.cos(), angle.sin()]
}

pub(super) fn document(i: usize) -> Value {
    json!({"_key": format!("v{i:03}"), "group": i % 40, "n": i, "embedding": vector(i),
        "model_name": if i.is_multiple_of(2) { "even" } else { "odd" }})
}

/// The paged backend and the one in memory, with the same writes.
pub(super) struct Pair {
    pub(super) paged: Arc<NativeBackend>,
    pub(super) memory: NativeBackend,
    // Last, so that the store is closed before its folder goes.
    _db: Database,
}

impl Pair {
    /// Without a document cache, so that every row a search reads is counted.
    pub(super) async fn new() -> Self {
        let db = Database::new();
        let pair = Self {
            paged: Arc::new(db.open_with_cache(0)),
            memory: NativeBackend::new(),
            _db: db,
        };
        for backend in pair.both() {
            let kind = CollectionType::Document;
            backend.ensure_collection("vecs", kind).await.unwrap();
        }
        pair.insert((0..DOCS).map(document).collect());
        pair
    }

    pub(super) fn both(&self) -> [&NativeBackend; 2] {
        [&self.paged, &self.memory]
    }

    pub(super) fn insert(&self, docs: Vec<Value>) {
        for backend in self.both() {
            let outcome = backend.bulk_insert("vecs", docs.clone());
            outcome.unwrap();
        }
    }

    pub(super) async fn update(&self, key: &str, change: Value) {
        for backend in self.both() {
            let change = change.clone();
            backend.update_document("vecs", key, change).await.unwrap();
        }
    }

    pub(super) async fn replace(&self, key: &str, doc: Value) {
        for backend in self.both() {
            let doc = doc.clone();
            backend.replace_document("vecs", key, doc).await.unwrap();
        }
    }

    pub(super) async fn delete(&self, key: &str) {
        for backend in self.both() {
            backend.delete_document("vecs", key).await.unwrap();
        }
    }

    /// Both find the same, for several queries, limits and models.
    pub(super) fn check(&self, filter: &[FieldPredicate], after: &str) {
        for query in [[1.0, 0.0], [0.6, 0.8], [-0.2, 0.7]] {
            for (limit, model) in [(3, None), (1, Some("odd")), (50, Some("even"))] {
                let [paged, memory] = self
                    .both()
                    .map(|backend| found(backend, &query, limit, model, filter));
                assert_eq!(
                    paged, memory,
                    "{filter:?} {query:?} {model:?} after {after}"
                );
            }
        }
    }

    /// The documents and the vectors that `work` reads one by one, and its
    /// walks.
    pub(super) fn reads(&self, work: impl FnOnce()) -> (u64, u64, u64) {
        let store = self.paged.require_store().unwrap();
        let count = || {
            let read = |reads: &AtomicU64| reads.load(Ordering::SeqCst);
            (
                read(&store.row_reads),
                read(&store.vector_reads),
                walks(&self.paged),
            )
        };
        let before = count();
        work();
        let after = count();
        (after.0 - before.0, after.1 - before.1, after.2 - before.2)
    }
}

#[tokio::test]
async fn a_repeated_filter_walks_the_collection_once() {
    let pair = Pair::new().await;
    for filter in [
        is("group", json!(39)),
        is("n", json!(399)),
        is("n", json!("none")),
        vec![field(&["n"], PredicateOp::Ge, json!(250))],
        vec![field(&["group"], PredicateOp::In, json!([1, 39, "x"]))],
        vec![
            field(&["group"], PredicateOp::Eq, json!(7)),
            field(&["n"], PredicateOp::Gt, json!(200)),
        ],
    ] {
        let (_, _, walks) = pair.reads(|| pair.check(&filter, "nothing"));
        assert_eq!(walks, 1, "{filter:?}");
    }
    assert_eq!(pair.paged.sidecar_rebuild_count(), 1);
}

#[tokio::test]
async fn a_repeated_filter_sees_every_kind_of_write() {
    let pair = Pair::new().await;
    let filters = [
        is("group", json!(39)),
        is("group", json!(77)),
        vec![field(&["group"], PredicateOp::Ge, json!(38))],
    ];
    let check = |after: &str| {
        for filter in &filters {
            pair.check(filter, after);
        }
    };
    check("nothing");
    let before = walks(&pair.paged);

    pair.update("v039", json!({"seen": 1})).await;
    check("a change of another field");
    pair.update("v039", json!({"group": 0})).await;
    check("a row that no longer passes");
    pair.update("v000", json!({"group": 77})).await;
    check("a row that passes");
    pair.update("v000", json!({"group": 1})).await;
    check("the same row back");
    pair.update("v001", json!({"group": 39, "embedding": [-1.0, 0.2]}))
        .await;
    check("a row with another vector");
    pair.delete("v079").await;
    check("a delete");
    let mut again = document(79);
    again["group"] = json!(3);
    pair.insert(vec![again]);
    check("a new row with the deleted key that does not pass");
    pair.delete("v079").await;
    pair.insert(vec![document(79)]);
    check("one that does");
    pair.replace("v119", json!({"group": 39})).await;
    check("a row that loses its vector");
    pair.replace("v119", json!({"group": 39, "embedding": [0.3, 0.1]}))
        .await;
    check("a row that has one again");
    pair.replace("v159", json!({"group": 39, "embedding": [0.3, 0.1, 0.2]}))
        .await;
    check("a row with a longer vector");
    pair.insert(vec![
        json!({"_key": "a", "group": 77, "embedding": [1.0, 0.1]}),
        json!({"_key": "z", "group": 39, "embedding": [1.0, 0.1]}),
    ]);
    check("new rows before and after the others");
    for backend in pair.both() {
        let moved = |key: &str, group: i64| BatchOp::Update {
            collection: "vecs".into(),
            key: key.into(),
            merge: json!({"group": group}),
        };
        let ops = vec![moved("a", 39), moved("z", 0), moved("v199", 77)];
        backend.execute_batch(ops).await.unwrap();
        backend
            .create_document("others", json!({"_key": "v002", "group": 39}))
            .await
            .unwrap();
    }
    check("a batch, and a write to another collection");

    assert_eq!(walks(&pair.paged), before);
    assert_eq!(pair.paged.sidecar_rebuild_count(), 1);
}

/// The rows of a file are numbered in the order of their keys, and new ones
/// before the others change every number.
#[tokio::test]
async fn a_new_file_starts_without_what_was_known_of_the_old_one() {
    let pair = Pair::new().await;
    let filter = is("group", json!(39));
    pair.check(&filter, "nothing");
    let first = (0..70).map(
        |i| json!({"_key": format!("a{i:02}"), "group": i, "embedding": [1.0, i as f64 / 1e3]}),
    );
    pair.insert(first.collect());
    let (_, _, walks) = pair.reads(|| pair.check(&filter, "70 rows before the others"));
    assert_eq!((walks, pair.paged.sidecar_rebuild_count()), (1, 2));
}

#[tokio::test]
async fn a_collection_with_the_name_of_a_dropped_one_starts_without_its_sets() {
    let pair = Pair::new().await;
    let filter = is("group", json!(39));
    pair.check(&filter, "nothing");
    for backend in pair.both() {
        backend.drop_collection("vecs").await.unwrap();
        let kind = CollectionType::Document;
        backend.ensure_collection("vecs", kind).await.unwrap();
    }
    let other = (0..DOCS).map(|i| {
        let mut doc = document(i);
        doc["group"] = json!((i + 5) % 40);
        doc
    });
    pair.insert(other.collect());
    pair.check(&filter, "a drop");
}

/// An index answers in the place of what is known, and what is known is right
/// again when the index is gone.
#[tokio::test]
async fn an_index_that_comes_and_goes_changes_no_answer() {
    let pair = Pair::new().await;
    let filter = is("group", json!(39));
    pair.check(&filter, "nothing");
    let before = walks(&pair.paged);
    let index = IndexDef {
        fields: vec!["group".into()],
        unique: false,
        sparse: false,
        index_type: IndexType::Persistent,
        name: Some("by_group".into()),
    };
    pair.paged.ensure_index("vecs", &index).await.unwrap();
    pair.update("v039", json!({"group": 0})).await;
    pair.check(&filter, "a write with an index");
    pair.delete("v079").await;
    pair.insert(vec![
        json!({"_key": "new", "group": 39, "embedding": [1.0, 0.1]}),
    ]);
    pair.check(&filter, "more writes with an index");
    assert_eq!(walks(&pair.paged), before);
    assert!(pair.paged.drop_index("vecs", "by_group").await.unwrap());
    pair.check(&filter, "the end of the index");
    pair.update("v000", json!({"group": 39})).await;
    pair.check(&filter, "a write without an index");
}

/// Rows whose vectors have another length than most are held beside the file.
#[tokio::test]
async fn rows_of_other_lengths_are_known_too() {
    let pair = Pair::new().await;
    let long = |i: usize, group: usize| json!({"_key": format!("m{i}"), "group": group, "embedding": [1.0, 0.0, i as f64]});
    pair.insert((0..12).map(|i| long(i, i % 2)).collect());
    let filter = is("group", json!(1));
    let check = |after: &str| {
        for query in [&[1.0, 0.0, 0.0][..], &[0.0, 0.1, 1.0], &[0.5, 0.5]] {
            let [paged, memory] = pair.both().map(|backend| keys(backend, query, &filter));
            assert_eq!(paged, memory, "{query:?} after {after}");
            assert_eq!(paged.len(), 3);
        }
    };
    check("nothing");
    let before = walks(&pair.paged);
    pair.update("m1", json!({"group": 0})).await;
    pair.update("m2", json!({"group": 1})).await;
    pair.replace("m3", json!({"group": 1, "embedding": [1.0, 0.0]}))
        .await;
    pair.replace("v005", long(5, 1)).await;
    check("writes");
    assert_eq!(walks(&pair.paged), before);
}

#[tokio::test]
async fn filters_that_differ_in_anything_do_not_share_what_is_known() {
    let pair = Pair::new().await;
    pair.insert(vec![
        json!({"_key": "text", "n": "7", "embedding": [0.1, 1.0]}),
        json!({"_key": "deep", "a": {"b": 7}, "embedding": [0.1, 1.0]}),
        json!({"_key": "flat", "a.b": 7, "embedding": [0.1, 1.0]}),
        json!({"_key": "none", "n": null, "embedding": [0.1, 1.0]}),
    ]);
    let filters = [
        vec![field(&["n"], PredicateOp::Eq, json!(7))],
        vec![field(&["n"], PredicateOp::Eq, json!("7"))],
        vec![field(&["n"], PredicateOp::In, json!([7]))],
        vec![field(&["n"], PredicateOp::Lt, json!(7))],
        vec![field(&["n"], PredicateOp::Le, json!(7))],
        vec![field(&["n"], PredicateOp::Ne, json!(7))],
        vec![field(&["n"], PredicateOp::Eq, json!(null))],
        vec![field(&["group"], PredicateOp::Eq, json!(7))],
        vec![field(&["a", "b"], PredicateOp::Eq, json!(7))],
        vec![field(&["a.b"], PredicateOp::Eq, json!(7))],
        vec![
            field(&["group"], PredicateOp::Eq, json!(7)),
            field(&["n"], PredicateOp::Eq, json!(7)),
        ],
    ];
    for round in ["the first round", "the second"] {
        for filter in &filters {
            pair.check(filter, round);
        }
    }
}

/// A list too long to be kept as a filter is answered as before.
#[tokio::test]
async fn a_very_long_filter_is_answered_and_not_kept() {
    let pair = Pair::new().await;
    let list: Vec<usize> = (390..5_000).collect();
    let filter = vec![field(&["n"], PredicateOp::In, json!(list))];
    for walked in [1, 1] {
        let (_, _, walks) = pair.reads(|| {
            let query = [1.0, 0.0];
            let [paged, memory] = pair.both().map(|backend| keys(backend, &query, &filter));
            assert_eq!(paged, memory);
        });
        assert_eq!(walks, walked);
    }
}

/// Many writes in no order, with files built again in between.
#[tokio::test]
async fn any_sequence_of_writes_is_seen() {
    let pair = Pair::new().await;
    let filters = [
        is("group", json!(39)),
        is("group", json!(5)),
        is("n", json!(-1)),
        vec![field(&["n"], PredicateOp::Ge, json!(390))],
    ];
    let mut state = 11u64;
    let mut random = |below: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 33) as usize % below
    };
    for step in 0..500 {
        let key = format!("v{:03}", random(DOCS + 20));
        let exists = pair
            .memory
            .get_document("vecs", &key)
            .await
            .unwrap()
            .is_some();
        let group = [39, 5, 0][random(3)];
        let n = [-1, 395, 7][random(3)];
        // No two rows have the same vector: the order of equal scores is open.
        let angle = (step as f64 + 0.5) / DOCS as f64;
        let at = [angle.cos(), angle.sin()];
        match random(6) {
            0 if exists => pair.delete(&key).await,
            1 | 2 if exists => pair.update(&key, json!({"group": group})).await,
            3 if exists => pair.update(&key, json!({"n": n, "embedding": at})).await,
            4 if exists => pair.replace(&key, json!({"group": group})).await,
            _ if exists => pair.update(&key, json!({"seen": step})).await,
            _ => pair.insert(vec![
                json!({"_key": key, "group": group, "n": n, "embedding": at}),
            ]),
        }
        // Not every filter after every write, so that some come late.
        let filter = &filters[random(filters.len())];
        for query in [[1.0, 0.0], [0.6, 0.8]] {
            let [paged, memory] = pair.both().map(|b| found(b, &query, 5, None, filter));
            assert_eq!(paged, memory, "{filter:?} {query:?} after step {step}");
        }
    }
    let files = pair.paged.sidecar_rebuild_count();
    assert!(files > 2, "{files} files");
    let walks = walks(&pair.paged);
    assert!(
        walks <= files * filters.len() as u64,
        "{walks} walks, {files} files"
    );
}
