//! What a filtered search reads in paged mode, where no document is in
//! memory, and that a candidate is decided by the row it returns.

use std::sync::atomic::Ordering;

use cognigraph_core::{
    CollectionType, FieldPredicate, GraphBackend, IndexDef, IndexType, PredicateOp,
    VectorSearchOpts,
};
use serde_json::{Value, json};
use uuid::Uuid;

use super::super::{NativeBackend, StorageMode, VectorMode};

const DOCS: usize = 400;

fn field(path: &str, op: PredicateOp, value: Value) -> FieldPredicate {
    FieldPredicate {
        path: vec![path.into()],
        op,
        value,
    }
}

fn opts(limit: usize, filter: Vec<FieldPredicate>) -> VectorSearchOpts {
    VectorSearchOpts {
        threshold: None,
        limit,
        model_name: None,
        filter,
    }
}

async fn paged_backend(dir: &std::path::Path) -> NativeBackend {
    sidecar_backend(dir, StorageMode::Paged).await
}

async fn sidecar_backend(dir: &std::path::Path, storage: StorageMode) -> NativeBackend {
    // No document cache, so every row the search returns comes from the store.
    let backend =
        NativeBackend::open_with_modes(dir.join("store.redb"), VectorMode::Sidecar, storage, 0)
            .unwrap();
    backend
        .ensure_collection("vecs", CollectionType::Document)
        .await
        .unwrap();
    let docs = (0..DOCS)
        .map(|i| {
            let angle = i as f64 / DOCS as f64;
            json!({"_key": format!("v{i:03}"), "group": i % 40, "n": i,
                "embedding": [angle.cos(), angle.sin()]})
        })
        .collect();
    backend.bulk_insert("vecs", docs).unwrap();
    backend
}

#[tokio::test]
async fn an_index_on_the_field_is_used_and_only_what_passes_is_ranked() {
    let dir = std::env::temp_dir().join(format!("cg-vector-filter-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let backend = paged_backend(&dir).await;
    let group = || vec![field("group", PredicateOp::Eq, json!(39))];
    let index = IndexDef {
        fields: vec!["group".into()],
        unique: false,
        sparse: false,
        index_type: IndexType::Persistent,
        name: None,
    };
    backend.ensure_index("vecs", &index).await.unwrap();
    // Opens the sidecar and builds the index's lookup.
    let search = async |opts: &VectorSearchOpts| {
        let hits = backend.vector_search("vecs", &[1.0, 0.0], opts).await;
        let key = |hit: &cognigraph_core::SearchHit| hit.document["_key"].clone();
        hits.unwrap().iter().map(key).collect::<Vec<_>>()
    };
    search(&opts(3, group())).await;

    let store = backend.require_store().unwrap();
    let scans = backend.filtered_scans.load(Ordering::SeqCst);
    let read = || [&store.row_reads, &store.vector_reads].map(|n| n.load(Ordering::SeqCst));
    let before = read();
    let found = search(&opts(3, group())).await;
    let after = read();
    assert_eq!(found, ["v039", "v079", "v119"]);
    // Ten documents have the group: each is read to be filtered, and its
    // vector to be ranked. The best three are read to be returned.
    assert_eq!([after[0] - before[0], after[1] - before[1]], [10 + 3, 10]);
    assert_eq!(backend.filtered_scans.load(Ordering::SeqCst), scans);

    // Without an index the collection is walked once, whatever passes.
    let late = opts(3, vec![field("n", PredicateOp::Ge, json!(200))]);
    let found = search(&late).await;
    assert_eq!(found, ["v200", "v201", "v202"]);
    assert_eq!(backend.filtered_scans.load(Ordering::SeqCst), scans + 1);
    drop(backend);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Without an index the nearest documents are judged first, so a filter that
/// many documents pass reads a few of them. One that few pass costs no more
/// than a quarter of the collection before it is walked instead.
#[tokio::test]
async fn a_filter_that_many_pass_reads_only_the_nearest() {
    let dir = std::env::temp_dir().join(format!("cg-vector-near-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let backend = paged_backend(&dir).await;
    let more = (DOCS..3 * DOCS).map(|i| {
        json!({"_key": format!("w{i:04}"), "group": i % 40, "n": i, "model_name": "far",
            "embedding": [-1.0, i as f64]})
    });
    backend.bulk_insert("vecs", more.collect()).unwrap();
    let store = backend.require_store().unwrap();
    // The keys found, the documents and the vectors read one by one and the
    // walks.
    let search = async |opts: VectorSearchOpts| {
        let (reads, vectors, walks) = (
            store.row_reads.load(Ordering::SeqCst),
            store.vector_reads.load(Ordering::SeqCst),
            backend.filtered_scans.load(Ordering::SeqCst),
        );
        let hits = backend.vector_search("vecs", &[1.0, 0.0], &opts).await;
        let key = |hit: &cognigraph_core::SearchHit| hit.document["_key"].clone();
        (
            hits.unwrap().iter().map(key).collect::<Vec<_>>(),
            store.row_reads.load(Ordering::SeqCst) - reads,
            store.vector_reads.load(Ordering::SeqCst) - vectors,
            backend.filtered_scans.load(Ordering::SeqCst) - walks,
        )
    };
    let (found, reads, vectors, walks) =
        search(opts(3, vec![field("group", PredicateOp::Ge, json!(20))])).await;
    assert_eq!(found, ["v020", "v021", "v022"]);
    // 32 candidates pass among the 72 nearest: 20 to 39 and 60 to 71. Each
    // of those 72 is read to be judged, the vectors of the 32 to be ranked
    // and the best three to be returned.
    assert_eq!((reads, vectors, walks), (72 + 3, 32, 0));

    // 5 of 40 pass, so the 32nd is the 277th nearest: found in the last step,
    // which ends at a quarter of the 1,200 documents.
    let (found, reads, vectors, walks) =
        search(opts(3, vec![field("group", PredicateOp::Ge, json!(35))])).await;
    assert_eq!(found, ["v035", "v036", "v037"]);
    assert_eq!((reads, vectors, walks), (277 + 3, 32, 0));

    // None of the 128 nearest passes, so 32 are not to be expected among 300,
    // and one walk finds the ten that do.
    let late = field("n", PredicateOp::Ge, json!(3 * DOCS - 10));
    let (found, reads, vectors, walks) = search(opts(3, vec![late])).await;
    assert_eq!((found.len(), vectors, walks), (3, 10, 1));
    assert_eq!(reads, 128 + 3);

    // With a model, its own vectors are all there is to judge.
    let few = VectorSearchOpts {
        model_name: Some("none".into()),
        ..opts(3, vec![field("n", PredicateOp::Ge, json!(0))])
    };
    assert_eq!(search(few).await, (Vec::new(), 0, 0, 0));
    drop(backend);
    let _ = std::fs::remove_dir_all(&dir);
}

fn keys(hits: Vec<cognigraph_core::SearchHit>) -> Vec<Value> {
    let key = |hit: &cognigraph_core::SearchHit| hit.document["_key"].clone();
    hits.iter().map(key).collect()
}

/// Rows written since the index file was built are searched beside it. More
/// of them than a search ranks are nearer and do not pass.
#[tokio::test]
async fn rows_written_after_the_index_was_built_are_filtered_too() {
    for storage in [StorageMode::Resident, StorageMode::Paged] {
        let dir = std::env::temp_dir().join(format!("cg-vector-late-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let backend = sidecar_backend(&dir, storage).await;
        let opts = opts(3, vec![field("group", PredicateOp::Eq, json!(39))]);
        backend
            .vector_search("vecs", &[1.0, 0.0], &opts)
            .await
            .unwrap();
        let built = backend.sidecar_rebuild_count();
        let near = (0..60).map(|i| {
            json!({"_key": format!("near{i:02}"), "group": 1, "n": -1,
                "embedding": [1.0, i as f64 / 10_000.0]})
        });
        backend.bulk_insert("vecs", near.collect()).unwrap();
        backend
            .bulk_insert(
                "vecs",
                vec![json!({"_key": "late", "group": 39, "n": -1, "embedding": [1.0, 0.0]})],
            )
            .unwrap();
        let hits = backend.vector_search("vecs", &[1.0, 0.0], &opts).await;
        assert_eq!(keys(hits.unwrap()), ["late", "v039", "v079"], "{storage:?}");
        assert_eq!(backend.sidecar_rebuild_count(), built, "{storage:?}");
        drop(backend);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// An index names the documents with the value; the other comparisons still
/// decide which of those are ranked.
#[tokio::test]
async fn what_an_index_names_must_pass_the_other_comparisons() {
    let dir = std::env::temp_dir().join(format!("cg-vector-named-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let backend = paged_backend(&dir).await;
    let index = IndexDef {
        fields: vec!["group".into()],
        unique: false,
        sparse: false,
        index_type: IndexType::Persistent,
        name: None,
    };
    backend.ensure_index("vecs", &index).await.unwrap();
    let near = (0..60).map(|i| {
        json!({"_key": format!("near{i:02}"), "group": 39, "n": -1,
            "embedding": [1.0, i as f64 / 10_000.0]})
    });
    backend.bulk_insert("vecs", near.collect()).unwrap();
    let filter = vec![
        field("group", PredicateOp::Eq, json!(39)),
        field("n", PredicateOp::Ge, json!(0)),
    ];
    let walks = backend.filtered_scans.load(Ordering::SeqCst);
    let hits = backend
        .vector_search("vecs", &[1.0, 0.0], &opts(3, filter))
        .await;
    assert_eq!(keys(hits.unwrap()), ["v039", "v079", "v119"]);
    assert_eq!(backend.filtered_scans.load(Ordering::SeqCst), walks);
    drop(backend);
    let _ = std::fs::remove_dir_all(&dir);
}
