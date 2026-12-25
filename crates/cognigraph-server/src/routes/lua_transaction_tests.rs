//! `graph.transaction` through the wrappers that the server puts around the
//! store: the guard of its own collections, and tenants.

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use cognigraph_auth::Role;
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;

async fn run(state: &AppState, script: &str) -> (StatusCode, Value) {
    let mut request = Request::post("/execute")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "script": script }).to_string()))
        .unwrap();
    request.extensions_mut().insert(User {
        key: "writer".into(),
        username: "writer".into(),
        role: Role::Editor,
        tenant: "acme".into(),
    });
    let router = router().with_state(state.clone());
    let response = router.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

async fn with_facts() -> AppState {
    let store = NativeBackend::new();
    for (collection, document) in [
        ("facts", json!({ "_key": "f", "relation": "supplies" })),
        ("side_views", json!({ "_key": "s", "text": "a view" })),
        ("_users", json!({ "_key": "u" })),
    ] {
        store.create_document(collection, document).await.unwrap();
    }
    AppState::new(store)
}

/// Clients read these collections and only the product writes them.
#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_reads_what_a_script_may_read() {
    let state = with_facts().await;
    for (collection, field) in [("facts", "relation"), ("side_views", "text")] {
        for read in [
            format!("graph.get_document('{collection}', key).{field}"),
            format!("graph.find_documents('{collection}')[1].{field}"),
            format!("graph.query('FOR d IN {collection} RETURN d.{field}')[1]"),
        ] {
            let script = format!(
                "local key = '{}'
                 local plain = {read}
                 return plain == graph.transaction(function()
                   local seen = {read}
                   graph.create_document('notes', {{ seen = seen }})
                   return seen
                 end)",
                &collection[..1]
            );
            assert_eq!(
                run(&state, &script).await,
                (StatusCode::OK, json!({ "result": true })),
                "{read}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_reaches_nothing_a_script_does_not() {
    let state = with_facts().await;
    for call in [
        "graph.get_document('_users', 'u')",
        "graph.find_documents('_users')",
        "graph.create_document('_users', { _key = 'x' })",
        "graph.create_document('facts', { _key = 'x' })",
        "graph.update_document('facts', 'f', { relation = 'buys' })",
        "graph.delete_document('side_views', 's')",
    ] {
        let script = format!("return graph.transaction(function() {call} end)");
        let (status, body) = run(&state, &script).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{call}: {body}");
        assert_eq!(body["code"], "forbidden", "{call}: {body}");
    }
    let facts = state.backend.get_document("facts", "f").await.unwrap();
    assert_eq!(facts.unwrap()["relation"], "supplies");
}

/// Reading such a collection in a transaction gives no way to write to it.
#[tokio::test(flavor = "multi_thread")]
async fn a_statement_that_writes_to_a_managed_collection_is_refused() {
    let state = with_facts().await;
    for query in [
        r#"FOR d IN facts REMOVE d._key IN facts"#,
        r#"FOR d IN facts UPDATE d._key WITH { relation: "buys" } IN facts"#,
        r#"UPSERT { a: 1 } INSERT { a: 1 } UPDATE { a: 2 } IN side_views"#,
        r#"INSERT { a: 1 } INTO facts"#,
    ] {
        let (status, body) = run(&state, &format!("return graph.query([[{query}]])")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{query}: {body}");
    }
}

#[cfg(feature = "enterprise")]
#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_stays_in_its_tenant() {
    use std::sync::Arc;

    use crate::tenancy::{CURRENT_TENANT, RoutedBackend, TenantRegistry};

    let registry = TenantRegistry::new(
        Box::new(|_| Ok(Arc::new(NativeBackend::new()) as Arc<dyn GraphBackend>)),
        None,
    );
    let registry = Arc::new(registry);
    let state = AppState::new_shared(Arc::new(RoutedBackend::new(registry.clone())));
    for (tenant, n) in [("one", 1), ("two", 20)] {
        let store = registry.store(tenant).unwrap();
        let document = json!({ "_key": "a", "n": n });
        store.create_document("counters", document).await.unwrap();
    }
    let script = "return graph.transaction(function()
        local d = graph.get_document('counters', 'a')
        graph.update_document('counters', 'a', { n = d.n + 1 })
        graph.create_document('notes', { _key = 'n', from = d.n })
        return d.n
    end)";
    for (tenant, n) in [("two", 20), ("one", 1), ("two", 21)] {
        let (status, body) = CURRENT_TENANT
            .scope(tenant.to_string(), run(&state, script))
            .await;
        // The second time the note is there already, and nothing is kept.
        let again = n == 21;
        let expected = if again {
            StatusCode::CONFLICT
        } else {
            StatusCode::OK
        };
        assert_eq!(status, expected, "{tenant}: {body}");
        if !again {
            assert_eq!(body["result"], n, "{tenant}");
        }
    }
    for (tenant, n) in [("one", 2), ("two", 21)] {
        let store = registry.store(tenant).unwrap();
        let stored = store.get_document("counters", "a").await.unwrap();
        assert_eq!(stored.unwrap()["n"], n, "{tenant}");
    }
}
