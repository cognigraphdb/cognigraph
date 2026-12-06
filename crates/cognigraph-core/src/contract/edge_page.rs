//! `get_edges_page` returns the edges `get_edges` returns, in `_key` order,
//! one page at a time from a key cursor, and says whether more remain.

use serde_json::{Value, json};

use crate::traits::GraphBackend;
use crate::types::{CollectionType, Direction};

fn key(edge: &Value) -> String {
    edge["_key"].as_str().unwrap().to_string()
}

async fn all_keys(
    backend: &dyn GraphBackend,
    rels: &str,
    vertex: &str,
    dir: Direction,
) -> Vec<String> {
    let mut keys: Vec<String> = backend
        .get_edges(rels, vertex, dir)
        .await
        .unwrap()
        .iter()
        .map(key)
        .collect();
    keys.sort();
    keys
}

/// Follow the cursor from the start with pages of `limit`, checking each
/// page's size and `has_more`, and return every key in the order returned.
async fn walk(
    backend: &dyn GraphBackend,
    rels: &str,
    vertex: &str,
    dir: Direction,
    limit: usize,
) -> Vec<String> {
    let mut keys = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let page = backend
            .get_edges_page(rels, vertex, dir, after.as_deref(), limit)
            .await
            .unwrap();
        assert!(
            page.edges.len() <= limit,
            "{vertex} {dir:?}: a page over its limit"
        );
        keys.extend(page.edges.iter().map(key));
        if !page.has_more {
            return keys;
        }
        assert_eq!(
            page.edges.len(),
            limit,
            "{vertex} {dir:?}: has_more on a short page"
        );
        // A cursor that does not move would repeat the same page forever.
        let next = keys.last().cloned();
        assert!(next > after, "{vertex} {dir:?}: the cursor did not advance");
        after = next;
    }
}

fn edge(docs: &str, key: &str, from: &str, to: &str) -> Value {
    json!({
        "_key": key,
        "_from": format!("{docs}/{from}"),
        "_to": format!("{docs}/{to}"),
        "relation_type": "r",
    })
}

/// Every page size walks the same edges as `get_edges` in each direction,
/// including a self-loop; a cursor between, before or past the keys; a
/// limit past the edge count; writes and deletes between pages; and a
/// missing collection.
pub async fn edge_page_contract(backend: &dyn GraphBackend, prefix: &str) {
    let docs = format!("{prefix}_page_verts");
    let rels = format!("{prefix}_page_rels");
    backend.drop_collection(&rels).await.ok();
    backend.drop_collection(&docs).await.ok();
    backend
        .ensure_collection(&docs, CollectionType::Document)
        .await
        .unwrap();
    backend
        .ensure_collection(&rels, CollectionType::Edge)
        .await
        .unwrap();
    for name in ["hub", "x", "y", "lonely"] {
        backend
            .create_document(&docs, json!({ "_key": name }))
            .await
            .unwrap();
    }
    // Keys are written out of order: pages follow `_key`, not insertion.
    for (key, from, to) in [
        ("k07", "hub", "x"),
        ("k02", "x", "hub"),
        ("k05", "hub", "y"),
        ("k01", "hub", "x"),
        ("k09", "y", "hub"),
        ("k04", "hub", "hub"),
        ("k03", "x", "y"),
        ("k08", "hub", "y"),
        ("k06", "y", "hub"),
    ] {
        backend
            .create_edge(&rels, edge(&docs, key, from, to))
            .await
            .unwrap();
    }
    let v = |name: &str| format!("{docs}/{name}");
    let hub = v("hub");

    for dir in [Direction::Outbound, Direction::Inbound, Direction::Any] {
        let expected = all_keys(backend, &rels, &hub, dir).await;
        assert!(!expected.is_empty());
        for limit in 1..=expected.len() + 1 {
            assert_eq!(
                walk(backend, &rels, &hub, dir, limit).await,
                expected,
                "{dir:?} limit {limit}"
            );
        }
        for vertex in [v("lonely"), v("absent")] {
            let page = backend
                .get_edges_page(&rels, &vertex, dir, None, 3)
                .await
                .unwrap();
            assert!(page.edges.is_empty() && !page.has_more, "{vertex} {dir:?}");
        }
    }
    assert_eq!(
        walk(backend, &rels, &hub, Direction::Outbound, 2).await,
        ["k01", "k04", "k05", "k07", "k08"]
    );
    assert_eq!(
        walk(backend, &rels, &hub, Direction::Inbound, 2).await,
        ["k02", "k04", "k06", "k09"]
    );
    // The self-loop appears once in any direction.
    assert_eq!(
        walk(backend, &rels, &hub, Direction::Any, 4).await,
        ["k01", "k02", "k04", "k05", "k06", "k07", "k08", "k09"]
    );

    // A cursor need not be a returned key: it is a position in key order.
    let page = |after: Option<&'static str>, limit: usize| {
        let rels = rels.clone();
        let hub = hub.clone();
        async move {
            let page = backend
                .get_edges_page(&rels, &hub, Direction::Any, after, limit)
                .await
                .unwrap();
            (
                page.edges.iter().map(key).collect::<Vec<_>>(),
                page.has_more,
            )
        }
    };
    assert_eq!(
        page(Some("k045"), 2).await,
        (vec!["k05".into(), "k06".into()], true)
    );
    assert_eq!(page(Some("a"), 1).await, (vec!["k01".into()], true));
    assert_eq!(page(Some("k08"), 1).await, (vec!["k09".into()], false));
    assert_eq!(page(Some("k09"), 5).await, (vec![], false));
    assert_eq!(page(Some("z"), 5).await, (vec![], false));
    // The page that exactly ends the edges says nothing remains.
    assert_eq!(
        page(Some("k06"), 3).await,
        (vec!["k07".into(), "k08".into(), "k09".into()], false)
    );

    // A page is whole stored documents.
    let first = backend
        .get_edges_page(&rels, &hub, Direction::Inbound, None, 1)
        .await
        .unwrap();
    assert_eq!(first.edges[0]["_from"], json!(v("x")));
    assert_eq!(first.edges[0]["relation_type"], json!("r"));

    // Between pages, a deleted edge past the cursor is gone and a written
    // one past the cursor appears; nothing before the cursor repeats.
    assert!(backend.delete_document(&rels, "k06").await.unwrap());
    backend
        .create_edge(&rels, edge(&docs, "k065", "x", "hub"))
        .await
        .unwrap();
    assert_eq!(
        page(Some("k05"), 3).await,
        (vec!["k065".into(), "k07".into(), "k08".into()], true)
    );

    assert!(
        backend
            .get_edges_page(
                &format!("{prefix}_page_missing"),
                &hub,
                Direction::Any,
                None,
                3
            )
            .await
            .is_err(),
        "a missing edge collection is an error, as for get_edges"
    );

    backend.drop_collection(&rels).await.unwrap();
    backend.drop_collection(&docs).await.unwrap();
}
