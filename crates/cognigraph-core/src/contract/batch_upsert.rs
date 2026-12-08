//! Upsert inside an atomic batch: insert when the key is absent, merge when
//! it is present, judged against the earlier operations of the same batch.

use serde_json::json;

use crate::error::CogniGraphError;
use crate::traits::GraphBackend;
use crate::types::{BatchOp, IndexDef, IndexType};

pub async fn batch_upsert_contract(backend: &dyn GraphBackend, prefix: &str) {
    if !backend.supports_atomic_batches() {
        return;
    }
    let col = format!("{prefix}_batch_upsert");
    backend
        .create_document(&col, json!({ "_key": "old", "kept": true, "n": 1 }))
        .await
        .unwrap();
    let upsert = |doc: serde_json::Value| BatchOp::Upsert {
        collection: col.clone(),
        doc,
    };

    backend
        .execute_batch(vec![
            upsert(json!({ "_key": "old", "n": 2 })),
            upsert(json!({ "_key": "new", "a": 1 })),
            upsert(json!({ "_key": "new", "b": 2 })),
            upsert(json!({ "_key": "gone", "x": 1 })),
            BatchOp::Delete {
                collection: col.clone(),
                key: "gone".into(),
            },
            upsert(json!({ "_key": "gone", "y": 2 })),
        ])
        .await
        .unwrap();
    let get = |key: &'static str| {
        let col = col.clone();
        async move { backend.get_document(&col, key).await.unwrap().unwrap() }
    };
    let old = get("old").await;
    assert_eq!(
        (old["kept"].clone(), old["n"].clone()),
        (json!(true), json!(2))
    );
    assert_eq!(old["_id"], json!(format!("{col}/old")));
    let new = get("new").await;
    assert_eq!((new["a"].clone(), new["b"].clone()), (json!(1), json!(2)));
    // Deleted earlier in the batch, so the last upsert inserted afresh.
    let gone = get("gone").await;
    assert!(gone.get("x").is_none(), "{gone}");
    assert_eq!(gone["y"], 2);

    // Without a key an upsert inserts under a generated one.
    let stored = backend
        .execute_batch(vec![upsert(json!({ "fresh": true }))])
        .await
        .unwrap();
    let key = stored[0]["_key"].as_str().unwrap().to_string();
    assert_eq!(
        backend.get_document(&col, &key).await.unwrap().unwrap()["fresh"],
        true
    );

    // A later failure rolls the upserts back with everything else.
    let err = backend
        .execute_batch(vec![
            upsert(json!({ "_key": "new", "c": 3 })),
            upsert(json!({ "_key": "later", "c": 3 })),
            BatchOp::Update {
                collection: col.clone(),
                key: "missing".into(),
                merge: json!({}),
            },
        ])
        .await
        .unwrap_err();
    assert!(
        matches!(err, CogniGraphError::DocumentNotFound { .. }),
        "{err:?}"
    );
    assert!(get("new").await.get("c").is_none());
    assert!(backend.get_document(&col, "later").await.unwrap().is_none());

    // A merge frees the indexed value it replaces for a later operation, and
    // an upsert that would duplicate a unique value is refused.
    backend
        .ensure_index(
            &col,
            &IndexDef {
                index_type: IndexType::Persistent,
                fields: vec!["email".into()],
                unique: true,
                sparse: true,
                name: Some("email_unique".into()),
            },
        )
        .await
        .unwrap();
    backend
        .create_document(&col, json!({ "_key": "u1", "email": "a" }))
        .await
        .unwrap();
    backend
        .execute_batch(vec![
            upsert(json!({ "_key": "u1", "email": "b" })),
            upsert(json!({ "_key": "u2", "email": "a" })),
        ])
        .await
        .unwrap();
    let err = backend
        .execute_batch(vec![upsert(json!({ "_key": "u3", "email": "b" }))])
        .await
        .unwrap_err();
    assert!(
        matches!(err, CogniGraphError::UniqueViolation { .. }),
        "{err:?}"
    );

    backend.drop_collection(&col).await.unwrap();
}
