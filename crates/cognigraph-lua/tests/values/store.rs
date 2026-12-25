//! A store with one document of every kind of value, and a script runner.

use std::sync::Arc;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_lua::LuaEngine;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

pub struct Store(pub Arc<NativeBackend>);

/// Every empty value, null and nesting that a careless conversion changes.
pub fn sample() -> Value {
    json!({
        "tags": [], "meta": {}, "note": null,
        "list": ["a", "b", "c"],
        "mixed": [null, {}, [], [[]], [{}], {"deep": {}}, {"deep": []}, null],
        "settings": {"color": "red"},
        "by_id": {"1": "one", "2": "two"},
    })
}

impl Store {
    pub async fn new() -> Self {
        let store = NativeBackend::new();
        for name in ["docs", "copies"] {
            store
                .ensure_collection(name, CollectionType::Document)
                .await
                .unwrap();
        }
        store
            .ensure_collection("links", CollectionType::Edge)
            .await
            .unwrap();
        let mut doc = sample();
        doc["_key"] = json!("s");
        store.create_document("docs", doc).await.unwrap();
        Self(Arc::new(store))
    }

    pub async fn run(&self, script: &str) -> Result<Value, String> {
        let backend = self.0.clone();
        let handle = tokio::runtime::Handle::current();
        let script = script.to_string();
        tokio::task::spawn_blocking(move || {
            let engine = LuaEngine::with_backend_mode(backend, handle, true).unwrap();
            engine.execute(&script).map_err(|error| error.to_string())
        })
        .await
        .unwrap()
    }

    pub async fn answer(&self, script: &str) -> Value {
        match self.run(script).await {
            Ok(value) => value,
            Err(error) => panic!("{script}: {error}"),
        }
    }

    /// A stored document without what the store adds to it.
    pub async fn stored(&self, collection: &str, key: &str) -> Value {
        let doc = self.0.get_document(collection, key).await.unwrap();
        plain(doc.unwrap_or_else(|| panic!("{collection}/{key} is not stored")))
    }

    /// Everything in the store, to see that a refused write left no trace.
    pub async fn snapshot(&self) -> Value {
        self.0.export_snapshot().await.unwrap()
    }
}

pub fn plain(mut doc: Value) -> Value {
    for field in ["_key", "_id", "_rev", "created_at", "updated_at"] {
        doc.as_object_mut().unwrap().remove(field);
    }
    doc
}
