//! Within one atomic batch, each operation sees the effects of the earlier
//! operations on the same key, and only those of the same collection.

use serde_json::{Value, json};

use crate::error::CogniGraphError;
use crate::traits::GraphBackend;
use crate::types::BatchOp;

fn insert(collection: &str, doc: Value) -> BatchOp {
    BatchOp::Insert {
        collection: collection.into(),
        doc,
    }
}

fn update(collection: &str, key: &str, merge: Value) -> BatchOp {
    BatchOp::Update {
        collection: collection.into(),
        key: key.into(),
        merge,
    }
}

fn replace(collection: &str, key: &str, doc: Value) -> BatchOp {
    BatchOp::Replace {
        collection: collection.into(),
        key: key.into(),
        doc,
    }
}

fn delete(collection: &str, key: &str) -> BatchOp {
    BatchOp::Delete {
        collection: collection.into(),
        key: key.into(),
    }
}

pub async fn batch_visibility_contract(backend: &dyn GraphBackend, prefix: &str) {
    if !backend.supports_atomic_batches() {
        return;
    }
    let col = format!("{prefix}_batch_visibility");
    let other = format!("{prefix}_batch_visibility_other");
    for name in [&col, &other] {
        backend.drop_collection(name).await.ok();
    }
    backend
        .create_document(&col, json!({ "_key": "stored", "n": 0 }))
        .await
        .unwrap();
    let get = |collection: &str, key: &str| {
        let (collection, key) = (collection.to_string(), key.to_string());
        async move { backend.get_document(&collection, &key).await.unwrap() }
    };

    // Insert then update, insert then delete then insert, replace after an
    // update, and the same key in another collection kept apart.
    let results = backend
        .execute_batch(vec![
            insert(&col, json!({ "_key": "a", "n": 1 })),
            update(&col, "a", json!({ "m": 2 })),
            insert(&col, json!({ "_key": "b", "first": true })),
            delete(&col, "b"),
            insert(&col, json!({ "_key": "b", "second": true })),
            update(&col, "stored", json!({ "n": 1 })),
            replace(&col, "stored", json!({ "r": true })),
            insert(&other, json!({ "_key": "a", "elsewhere": true })),
            update(&col, "a", json!({ "n": 3 })),
        ])
        .await
        .unwrap();
    assert_eq!(results.len(), 9);
    assert_eq!(results[3], Value::Null, "a delete answers null");
    let a = get(&col, "a").await.unwrap();
    assert_eq!((a["n"].clone(), a["m"].clone()), (json!(3), json!(2)));
    assert!(a.get("elsewhere").is_none(), "{a}");
    let b = get(&col, "b").await.unwrap();
    assert!(b.get("first").is_none(), "{b}");
    assert_eq!(b["second"], true);
    let stored = get(&col, "stored").await.unwrap();
    assert!(stored.get("n").is_none(), "{stored}");
    assert_eq!(stored["r"], true);
    assert_eq!(get(&other, "a").await.unwrap()["elsewhere"], true);

    // Refusals, each leaving the store as it was.
    for (ops, what) in [
        (
            vec![
                insert(&col, json!({ "_key": "c" })),
                delete(&col, "c"),
                update(&col, "c", json!({ "n": 1 })),
            ],
            "update after a delete in the batch",
        ),
        (
            vec![delete(&col, "a"), delete(&col, "a")],
            "a second delete of one key",
        ),
        (
            vec![delete(&col, "a"), replace(&col, "a", json!({}))],
            "replace after a delete in the batch",
        ),
        (
            vec![update(&col, "absent", json!({}))],
            "update of a key nothing stored",
        ),
        (
            vec![
                insert(&other, json!({ "_key": "only_there" })),
                update(&col, "only_there", json!({})),
            ],
            "update of a key inserted in another collection",
        ),
    ] {
        let err = backend.execute_batch(ops).await.unwrap_err();
        assert!(
            matches!(err, CogniGraphError::DocumentNotFound { .. }),
            "{what}: {err:?}"
        );
    }
    for (ops, what) in [
        (
            vec![
                insert(&col, json!({ "_key": "d" })),
                insert(&col, json!({ "_key": "d" })),
            ],
            "a duplicate insert in the batch",
        ),
        (
            vec![
                delete(&col, "a"),
                insert(&col, json!({ "_key": "a" })),
                insert(&col, json!({ "_key": "a" })),
            ],
            "a duplicate insert after a delete",
        ),
        (
            vec![insert(&col, json!({ "_key": "stored" }))],
            "an insert of a stored key",
        ),
    ] {
        let err = backend.execute_batch(ops).await.unwrap_err();
        assert!(
            matches!(err, CogniGraphError::DocumentConflict(_)),
            "{what}: {err:?}"
        );
    }
    assert!(get(&col, "c").await.is_none());
    assert!(get(&col, "d").await.is_none());
    assert!(get(&other, "only_there").await.is_none());
    assert_eq!(get(&col, "a").await.unwrap()["n"], 3);

    for name in [&col, &other] {
        backend.drop_collection(name).await.unwrap();
    }
}
