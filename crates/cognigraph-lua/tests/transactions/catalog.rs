//! Collections that somebody creates or drops while the function runs.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use cognigraph_core::{CollectionType, GraphBackend, IndexDef, IndexType};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use crate::hooked::{Call, Hooked, Then};
use crate::meddler::{edge, seed};
use crate::support::Host;
use crate::support::stores::{Folder, stores};

/// Does what the text of `graph.embed` says, once: "document name" and "edge
/// name" create an empty collection, "drop name" drops one.
fn changing(mut host: Host) -> Host {
    let (store, done) = (host.store.clone(), Arc::new(AtomicBool::new(false)));
    host.embedder = Some(Arc::new(move |text| {
        let (store, done) = (store.clone(), done.swap(true, Ordering::Relaxed));
        Box::pin(async move {
            for step in text.split(", ").filter(|_| !done) {
                match step.split_once(' ').unwrap() {
                    ("drop", name) => store.drop_collection(name).await?,
                    ("edge", name) => store.ensure_collection(name, CollectionType::Edge).await?,
                    (_, name) => {
                        let kind = CollectionType::Document;
                        store.ensure_collection(name, kind).await?;
                    }
                }
            }
            Ok(vec![1.0])
        })
    }));
    host
}

async fn kind(host: &Host, name: &str) -> Option<String> {
    let known = host.store.list_collections().await.unwrap();
    let found = known.into_iter().find(|info| info.name == name);
    found.map(|info| info.collection_type)
}

async fn count(host: &Host, name: &str) -> usize {
    let found = host.store.list_documents(name, None, None).await;
    found.unwrap_or_default().len()
}

/// What `body` ends with, and how often it has run.
fn counted(body: &str) -> String {
    format!(
        r#"local runs = 0
        local ok, got = pcall(graph.transaction, function()
            runs = runs + 1
            {body}
        end)
        return {{ ok = ok, code = not ok and got.code or nil, runs = runs }}"#
    )
}

const DOCUMENT: &str = r#"graph.create_document("later", { _key = "d" })"#;
const EDGE: &str = r#"graph.upsert_edge("v/a", "v/b", "knows", {}, { edge_collection = "later" })"#;

/// The other client is first with the collection the function writes to.
#[tokio::test]
async fn a_collection_that_appears_keeps_its_type() {
    let folder = Folder::new();
    for (mode, store) in stores(&folder) {
        for (write, created, fits) in [
            (DOCUMENT, "document", true),
            (DOCUMENT, "edge", false),
            (EDGE, "edge", true),
            (EDGE, "document", false),
        ] {
            store.drop_collection("later").await.unwrap();
            let host = changing(Host::on(store.clone()));
            let body = format!("{write}\ngraph.embed(\"{created} later\")");
            let answer = host.answer(&counted(&body)).await;
            let name = format!("{mode}: {write} into {created}");
            assert_eq!(answer["runs"], json!(2), "{name}: {answer}");
            assert_eq!(answer["ok"], json!(fits), "{name}: {answer}");
            if !fits {
                assert_eq!(answer["code"], json!("validation_error"), "{name}");
            }
            assert_eq!(kind(&host, "later").await.as_deref(), Some(created));
            assert_eq!(count(&host, "later").await, usize::from(fits), "{name}");
        }
    }
}

/// Creates `later` right after the first look at the collections.
struct Creates(Option<CollectionType>);

#[async_trait]
impl Then for Creates {
    async fn after(&mut self, call: Call, store: &NativeBackend) {
        if call == Call::Collections
            && let Some(kind) = self.0.take()
        {
            store.ensure_collection("later", kind).await.unwrap();
        }
    }
}

/// Also when it appears at the moment its type is being read.
#[tokio::test]
async fn a_collection_that_appears_while_it_is_looked_for_counts() {
    for (write, created, ok) in [
        (DOCUMENT, CollectionType::Document, true),
        (DOCUMENT, CollectionType::Edge, false),
        (EDGE, CollectionType::Edge, true),
        (EDGE, CollectionType::Document, false),
    ] {
        let store = Hooked::new(NativeBackend::new(), Creates(Some(created)));
        let answer = Host::on(store).answer(&counted(write)).await;
        let name = format!("{write} into {created:?}");
        assert_eq!(answer["runs"], json!(2), "{name}: {answer}");
        assert_eq!(answer["ok"], json!(ok), "{name}: {answer}");
    }
}

/// The type is read again when the collection is another one.
#[tokio::test]
async fn a_collection_that_is_made_anew_is_read_anew() {
    for (write, was, is) in [
        (DOCUMENT, "edge", "document"),
        (EDGE, "document", "edge"),
        // It is there twice, and its key is free only the second time.
        (DOCUMENT, "document", "document"),
    ] {
        let host = changing(Host::empty());
        let old = match was {
            "edge" => CollectionType::Edge,
            _ => CollectionType::Document,
        };
        host.store.ensure_collection("later", old).await.unwrap();
        if was == is {
            seed(&*host.store, "later", vec![json!({ "_key": "d" })]).await;
        }
        let body = format!(
            r#"local ok, failed = pcall(function() return {write} end)
            graph.embed("drop later, {is} later")
            if not ok then error(failed) end"#
        );
        let answer = host.answer(&counted(&body)).await;
        assert_eq!(answer, json!({ "ok": true, "runs": 2 }), "{was} to {is}");
        assert_eq!(kind(&host, "later").await.as_deref(), Some(is));
        assert_eq!(count(&host, "later").await, 1);
    }
}

/// That there is no such collection is something that was read.
#[tokio::test]
async fn a_read_of_no_collection_counts() {
    for read in [
        r#"graph.find_documents("later")"#,
        r#"graph.get_document("later", "d")"#,
        r#"graph.query("FOR d IN later RETURN d")"#,
        r#"graph.neighbors("v/a", { edge_collection = "later" })"#,
        r#"graph.update_document("later", "d", {})"#,
    ] {
        let host = changing(Host::empty());
        seed(&*host.store, "v", vec![json!({ "_key": "a" })]).await;
        let body = format!(
            "local ok = pcall(function() return {read} end)\ngraph.embed(\"document later\")"
        );
        let answer = host.answer(&counted(&body)).await;
        assert_eq!(answer["runs"], json!(2), "{read}: {answer}");
    }
}

/// Neither is what was read there any more once the collection is dropped.
#[tokio::test]
async fn a_read_of_a_dropped_collection_counts() {
    for read in [
        r#"graph.find_documents("later")"#,
        r#"graph.get_document("later", "d")"#,
        r#"graph.query("FOR d IN later RETURN d")"#,
    ] {
        let host = changing(Host::empty());
        seed(&*host.store, "later", vec![json!({ "_key": "d" })]).await;
        let body = format!(
            r#"local ok = pcall(function() return {read} end)
            graph.embed("drop later")
            graph.create_document("log", {{}})"#
        );
        let answer = host.answer(&counted(&body)).await;
        assert_eq!(answer, json!({ "ok": true, "runs": 2 }), "{read}");
        assert_eq!(count(&host, "log").await, 1, "{read}");
    }
}

/// Another collection than the ones it has used is no reason to run again.
#[tokio::test]
async fn other_collections_do_not_count() {
    let host = changing(Host::empty());
    seed(&*host.store, "gone", vec![json!({ "_key": "a" })]).await;
    let body = format!("{DOCUMENT}\ngraph.embed(\"document other, edge more, drop gone\")");
    let answer = host.answer(&counted(&body)).await;
    assert_eq!(answer, json!({ "ok": true, "runs": 1 }));
}

/// A commit that the store refuses leaves no collection behind either.
#[tokio::test]
async fn a_refused_commit_creates_no_collection() {
    let folder = Folder::new();
    for (mode, store) in stores(&folder) {
        let host = Host::on(store);
        let docs = vec![json!({ "_key": "a", "n": 1 }), json!({ "_key": "b" })];
        seed(&*host.store, "v", docs).await;
        edge(&*host.store, "v/a", "v/b").await;
        let unique = IndexDef {
            fields: vec!["n".into()],
            unique: true,
            index_type: IndexType::Persistent,
            sparse: false,
            name: None,
        };
        host.store.ensure_index("v", &unique).await.unwrap();
        let body = format!("{EDGE}\ngraph.create_document(\"v\", {{ n = 1 }})");
        let answer = host.answer(&counted(&body)).await;
        assert_eq!(answer["code"], json!("unique_violation"), "{mode}");
        assert_eq!(kind(&host, "later").await, None, "{mode}");
        // Without what was refused, the same edge makes the collection.
        let answer = host.answer(&counted(EDGE)).await;
        assert_eq!(answer["ok"], json!(true), "{mode}");
        assert_eq!(kind(&host, "later").await.as_deref(), Some("edge"));
        let edges: Vec<Value> = host
            .store
            .get_edges("later", "v/a", cognigraph_core::Direction::Outbound)
            .await
            .unwrap();
        assert_eq!(edges.len(), 1, "{mode}");
    }
}
