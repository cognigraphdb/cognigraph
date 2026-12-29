//! A path to a target over the public surface: neither its ends nor what lies
//! between them may be in a system collection.

use std::collections::HashMap;
use std::sync::Arc;

use cognigraph_core::contract::NoAccessBackend;
use cognigraph_core::{
    CogniGraphError, Direction, EdgeSource, GraphBackend, PathTarget, PreferredPath, TraversalOpts,
};
use cognigraph_native::NativeBackend;
use cognigraph_query::{
    ExecutionBudget, ExecutionError, QueryMode, parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

use super::GuardedBackend;

fn to(vertex: &str, prefer: PreferredPath) -> TraversalOpts {
    TraversalOpts {
        max_depth: 100,
        min_depth: 0,
        edges: vec![EdgeSource::new("rels", Direction::Any)],
        min_confidence: None,
        path_decay: 0.8,
        unique_vertices: Default::default(),
        target: Some(PathTarget {
            vertex: vertex.into(),
            prefer,
            k: 1,
        }),
    }
}

#[tokio::test]
async fn a_system_target_is_refused_before_the_store_is_asked() {
    let probe = Arc::new(NoAccessBackend::default());
    let guarded = GuardedBackend::new(probe.clone());
    for target in ["_users/admin", "_nothing/x"] {
        let opts = to(target, PreferredPath::Steps);
        let error = guarded.traverse("notes/a", &opts).await.unwrap_err();
        assert!(
            matches!(error, CogniGraphError::Forbidden(_)),
            "{target}: {error:?}"
        );
    }
    probe.assert_unused();
}

/// `a` to `c` directly over a system vertex, and by a longer way without one.
async fn over_a_system_vertex() -> GuardedBackend {
    let raw = NativeBackend::new();
    for (collection, key) in [
        ("notes", "a"),
        ("notes", "b"),
        ("notes", "b2"),
        ("notes", "c"),
        ("_users", "admin"),
    ] {
        let doc = json!({ "_key": key, "secret": "bcrypt$secret" });
        raw.create_document(collection, doc).await.unwrap();
    }
    for (from, to) in [
        ("notes/a", "_users/admin"),
        ("_users/admin", "notes/c"),
        ("notes/a", "notes/b"),
        ("notes/b", "notes/b2"),
        ("notes/b2", "notes/c"),
    ] {
        let edge = json!({ "_from": from, "_to": to });
        raw.create_edge("rels", edge).await.unwrap();
    }
    GuardedBackend::new(Arc::new(raw))
}

async fn query(store: &GuardedBackend, text: &str) -> Result<Vec<Value>, ExecutionError> {
    let binds = HashMap::from([("hidden".to_string(), json!("_users/admin"))]);
    let binds = if text.contains("@hidden") {
        binds
    } else {
        HashMap::new()
    };
    let budget = ExecutionBudget::default();
    parse_and_execute_backend_with_options(text, store, &binds, QueryMode::ReadOnly, budget).await
}

/// No way around is searched for: the answer would tell that there is one.
#[tokio::test]
async fn a_path_over_a_system_vertex_is_refused() {
    let guarded = over_a_system_vertex().await;
    for prefer in [PreferredPath::Steps, PreferredPath::Score] {
        let error = guarded.traverse("notes/a", &to("notes/c", prefer)).await;
        let error = error.unwrap_err();
        assert!(matches!(error, CogniGraphError::Forbidden(_)), "{error:?}");
        assert!(!error.to_string().contains("bcrypt"), "{error}");
        // A path that does not lead there is answered.
        let found = guarded.traverse("notes/a", &to("notes/b2", prefer)).await;
        assert_eq!(found.unwrap()[0].depth, 2);
    }
}

/// Every path is looked at, not only the first.
#[tokio::test]
async fn several_paths_with_one_over_a_system_vertex_are_refused() {
    let guarded = over_a_system_vertex().await;
    for prefer in [PreferredPath::Steps, PreferredPath::Score] {
        let mut opts = to("notes/c", prefer);
        let found = guarded.traverse("notes/b", &opts).await.unwrap();
        assert_eq!(found[0].depth, 2);
        opts.target.as_mut().unwrap().k = 2;
        let error = guarded.traverse("notes/b", &opts).await.unwrap_err();
        assert!(matches!(error, CogniGraphError::Forbidden(_)), "{error:?}");
    }
    let text = r#"FOR v, e, p IN 1..9 ANY "notes/b" TO "notes/c" rels OPTIONS { k: 2 } RETURN p"#;
    let error = query(&guarded, text).await.unwrap_err();
    assert!(matches!(error, ExecutionError::Forbidden(_)), "{error:?}");
}

#[tokio::test]
async fn a_query_reaches_no_system_vertex_by_a_target() {
    let guarded = over_a_system_vertex().await;
    for text in [
        r#"FOR v IN 1..9 ANY "notes/a" TO "_users/admin" rels RETURN v"#,
        r#"FOR v IN 1..9 ANY "notes/a" TO "_users/nobody" rels RETURN v"#,
        r#"FOR v IN 1..9 ANY "notes/a" TO @hidden rels RETURN v"#,
        r#"FOR v IN 0..9 ANY @hidden TO @hidden rels RETURN v"#,
        r#"FOR v IN 1..9 ANY "notes/a" TO "notes/c" rels RETURN v"#,
        r#"FOR n IN ["_us"] LET id = CONCAT(n, "ers/admin")
           FOR v IN 1..9 ANY "notes/a" TO id rels RETURN 1"#,
        r#"FOR n IN notes FILTER n._key == "c"
           FOR v IN 1..9 ANY "notes/a" TO n._id rels RETURN 1"#,
    ] {
        let error = query(&guarded, text).await.unwrap_err();
        assert!(
            matches!(error, ExecutionError::Forbidden(_)),
            "{text}: {error:?}"
        );
        assert!(!error.to_string().contains("bcrypt"), "{error}");
    }
    let text = r#"FOR v, e, p IN 1..9 ANY "notes/a" TO "notes/b2" rels RETURN p.depth"#;
    assert_eq!(query(&guarded, text).await.unwrap(), [json!(2)]);
}
