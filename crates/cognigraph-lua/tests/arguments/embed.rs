//! `graph.embed` calls what the host gives it.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use cognigraph_core::CogniGraphError;
use cognigraph_lua::{LuaExecutionControl, ScriptFailure, ScriptStop};
use cognigraph_query::ExecutionBudget;
use serde_json::json;

use super::support::Host;

#[tokio::test(flavor = "multi_thread")]
async fn a_text_becomes_a_vector_for_similarity() {
    let mut host = Host::empty().read_only();
    for (key, vector) in [("near", [1.0, 0.0]), ("far", [0.0, 1.0])] {
        host.store
            .create_document("docs", json!({"_key": key, "embedding": vector}))
            .await
            .unwrap();
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    host.embedder = Some(Arc::new(move |text| {
        counted.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            assert_eq!(text, "what is near?");
            Ok(vec![1.0, 0.0])
        })
    }));
    let script = r#"
        local vector = graph.embed("what is near?")
        return { graph.similarity("docs", vector)[1].document._key, vector }"#;
    let seen = host.answer(script).await;
    // A vector that came as floats goes back as floats.
    assert_eq!(seen.to_string(), r#"["near",[1.0,0.0]]"#);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_that_fails_or_is_missing_is_named() {
    let mut host = Host::empty();
    let failed = host.error("return graph.embed('x')").await;
    let ScriptFailure::Binding { operation, error } = &failed.failure else {
        panic!("{failed:?}");
    };
    assert_eq!(operation, "graph.embed");
    assert!(
        matches!(**error, CogniGraphError::ProviderNotConfigured { .. }),
        "{error:?}"
    );
    host.embedder = Some(Arc::new(|_| {
        Box::pin(async { Err(CogniGraphError::ConnectionError("refused".into())) })
    }));
    let code = host
        .answer("local _, e = pcall(graph.embed, 'x') return e.code")
        .await;
    assert_eq!(code, json!("unavailable"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_that_does_not_answer_ends_with_the_time_budget() {
    let mut host = Host::empty();
    host.embedder = Some(Arc::new(|_| Box::pin(std::future::pending())));
    // Enough to have asked the provider by then also on a machine that stalls.
    host.control = LuaExecutionControl::new(ExecutionBudget {
        time_budget_ms: Some(1_500),
        ..ExecutionBudget::default()
    });
    let answer = tokio::time::timeout(
        Duration::from_secs(20),
        host.error("\nreturn (pcall(graph.embed, 'x'))"),
    );
    let failed = answer.await.expect("still waiting for the provider");
    assert!(matches!(
        failed.failure,
        ScriptFailure::Stopped(ScriptStop::TimeBudget)
    ));
    assert_eq!(failed.line, Some(2));
}
