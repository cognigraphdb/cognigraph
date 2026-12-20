//! Exercise the real guarded write, holding only the provider call.
use super::*;

struct Paused {
    started: Arc<tokio::sync::Notify>,
    resume: Arc<tokio::sync::Notify>,
}

#[async_trait::async_trait]
impl cognigraph_embeddings::EmbeddingProvider for Paused {
    async fn embed(&self, texts: &[&str]) -> anyhow::Result<Vec<Vec<f64>>> {
        assert_eq!(texts, ["other", "first"]);
        self.started.notify_one();
        self.resume.notified().await;
        Ok(vec![vec![0., 1.], vec![1., 0.]])
    }
}

#[tokio::test]
async fn stale_embedding_refuses_the_whole_batch() {
    for case in [
        "recreate-other",
        "recreate",
        "identical",
        "edit",
        "vector",
        "unrelated",
    ] {
        let started = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        let state = AppState::new(NativeBackend::new()).with_embedder(Paused {
            started: started.clone(),
            resume: resume.clone(),
        });
        let db = &state.backend;
        let original = json!({"_key":"a","title":"first"});
        db.create_document("documents", original.clone())
            .await
            .unwrap();
        db.create_document("documents", json!({"_key":"b"}))
            .await
            .unwrap();
        let mut req = request(vec![
            json!({"_key":"b","text":"other"}),
            json!({"_key":"a","text":"first","embedding_status":"ready"}),
        ]);
        req.batch_size = 2;
        req.update = true;
        let task = tokio::spawn(embed_documents(State(state.clone()), Json(req)));
        tokio::time::timeout(Duration::from_secs(5), started.notified())
            .await
            .unwrap();
        match case {
            "identical" | "recreate" => {
                db.delete_document("documents", "a").await.unwrap();
                let replacement = if case == "identical" {
                    original
                } else {
                    json!({"_key":"a","title":"replacement"})
                };
                db.create_document("documents", replacement).await.unwrap();
            }
            "recreate-other" => {
                // The other key of the batch, removed and written back as it
                // was. Both keys exist again, so only the watch refuses.
                db.delete_document("documents", "b").await.unwrap();
                db.create_document("documents", json!({"_key":"b"}))
                    .await
                    .unwrap();
            }
            "edit" | "vector" => {
                let patch = if case == "edit" {
                    json!({"note":1})
                } else {
                    json!({"embedding":[3.,4.]})
                };
                db.update_document("documents", "a", patch).await.unwrap();
            }
            _ => {
                db.create_document("documents", json!({"_key":"c"}))
                    .await
                    .unwrap();
            }
        }
        let before =
            db.export_snapshot().await.unwrap()["collections"]["documents"]["documents"].clone();
        resume.notify_one();
        let result = task.await.unwrap();
        if case == "unrelated" {
            assert_eq!(result.unwrap().0["keys"], json!(["b", "a"]));
            let snapshot = db.export_snapshot().await.unwrap();
            let rows = &snapshot["collections"]["documents"]["documents"];
            assert_eq!(rows["a"]["embedding"], json!([1.0, 0.0]));
            assert_eq!(rows["b"]["embedding"], json!([0.0, 1.0]));
            continue;
        }
        let err = result.expect_err(case).0;
        assert!(
            matches!(err, CogniGraphError::DocumentConflict(_)),
            "{case}: {err:?}"
        );
        assert_eq!(
            db.export_snapshot().await.unwrap()["collections"]["documents"]["documents"].clone(),
            before,
            "{case}"
        );
    }
}

#[tokio::test]
async fn missing_update_skips_provider_and_repeated_keys_merge_in_order() {
    let (state, calls) = state(Duration::ZERO);
    let mut req = request(vec![
        json!({"_key":"a","text":"first","kept":1}),
        json!({"_key":"a","text":"second"}),
    ]);
    req.update = true;
    let items = req.items.clone();
    let err = embed_documents(State(state.clone()), Json(req))
        .await
        .unwrap_err();
    assert!(matches!(err.0, CogniGraphError::DocumentNotFound { .. }));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    state
        .backend
        .create_document("documents", json!({"_key":"a"}))
        .await
        .unwrap();
    let mut req = request(items);
    req.update = true;
    let Json(response) = embed_documents(State(state.clone()), Json(req))
        .await
        .unwrap();
    assert_eq!(response["stored"], 2);
    let doc = state
        .backend
        .get_document("documents", "a")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(doc["text"], "second");
    assert_eq!(doc["kept"], 1);
}

/// A request cancelled while the provider runs releases its watch, and the
/// same keys embed afterwards, also after a write that the cancelled request
/// would have had to refuse.
#[tokio::test]
async fn a_request_cancelled_during_the_provider_call_leaves_the_keys_embeddable() {
    let started = Arc::new(tokio::sync::Notify::new());
    let resume = Arc::new(tokio::sync::Notify::new());
    let state = AppState::new(NativeBackend::new()).with_embedder(Paused {
        started: started.clone(),
        resume: resume.clone(),
    });
    let db = &state.backend;
    db.create_document("documents", json!({"_key":"a"}))
        .await
        .unwrap();
    db.create_document("documents", json!({"_key":"b"}))
        .await
        .unwrap();
    let req = || {
        let mut req = request(vec![
            json!({"_key":"b","text":"other"}),
            json!({"_key":"a","text":"first"}),
        ]);
        req.batch_size = 2;
        req.update = true;
        req
    };
    let task = tokio::spawn(embed_documents(State(state.clone()), Json(req())));
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    db.update_document("documents", "a", json!({"note": 1}))
        .await
        .unwrap();
    // The next provider call answers at once.
    resume.notify_one();
    let Json(response) = embed_documents(State(state.clone()), Json(req()))
        .await
        .unwrap();
    assert_eq!(response["keys"], json!(["b", "a"]));
    let snapshot = db.export_snapshot().await.unwrap();
    let rows = &snapshot["collections"]["documents"]["documents"];
    assert_eq!(rows["a"]["embedding"], json!([1.0, 0.0]));
    assert_eq!(rows["a"]["note"], json!(1));
    assert_eq!(rows["b"]["embedding"], json!([0.0, 1.0]));
}
