//! An update may carry the documents the client read. The server embeds only
//! when each still matches the stored document, and refuses before any
//! provider call otherwise.
use super::*;

async fn read(state: &AppState, key: &str) -> Value {
    state
        .backend
        .get_document("documents", key)
        .await
        .unwrap()
        .unwrap()
}

async fn rows(state: &AppState) -> Value {
    state.backend.export_snapshot().await.unwrap()["collections"]["documents"]["documents"].clone()
}

fn update(items: Vec<Value>, expected: Option<Vec<Value>>) -> EmbedBatchRequest {
    let mut req = request(items);
    req.update = true;
    req.expected = expected;
    req
}

/// The copy the client embeds from is checked against the store as it is
/// when the request arrives, whatever changed it in between.
#[tokio::test]
async fn a_copy_older_than_the_stored_document_is_refused_before_the_provider() {
    for case in ["edit", "recreate", "identical", "stamped", "vector"] {
        let (state, calls) = state(Duration::ZERO);
        let db = &state.backend;
        let original = json!({"_key":"a","title":"first","created_at":"2025-01-02T03:04:05Z"});
        db.create_document("documents", original.clone())
            .await
            .unwrap();
        let copy = read(&state, "a").await;
        tokio::time::sleep(Duration::from_millis(2)).await;
        match case {
            "edit" => {
                db.update_document("documents", "a", json!({"title":"second"}))
                    .await
                    .unwrap();
            }
            "vector" => {
                db.update_document("documents", "a", json!({"embedding":[3.0,4.0]}))
                    .await
                    .unwrap();
            }
            _ => {
                db.delete_document("documents", "a").await.unwrap();
                let replacement = match case {
                    "recreate" => json!({"_key":"a","title":"replacement"}),
                    "identical" => json!({"_key":"a","title":"first"}),
                    _ => original.clone(),
                };
                db.create_document("documents", replacement).await.unwrap();
            }
        }
        let before = rows(&state).await;
        let err = embed_documents(
            State(state.clone()),
            Json(update(
                vec![json!({"_key":"a","text":"first"})],
                Some(vec![copy]),
            )),
        )
        .await
        .expect_err(case)
        .0;
        assert!(
            matches!(err, CogniGraphError::DocumentConflict(_)),
            "{case}: {err:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0, "{case}");
        assert_eq!(rows(&state).await, before, "{case}");
    }
}

/// A fresh copy is accepted, also the read of a document that already holds
/// a vector, and a number spelled differently but equal in value.
#[tokio::test]
async fn a_fresh_copy_embeds_and_so_does_the_next_one() {
    let (state, calls) = state(Duration::ZERO);
    let db = &state.backend;
    db.create_document(
        "documents",
        json!({"_key":"a","title":"first","weight":1.0,"zero":0.0,"big":18446744073709551615u64}),
    )
    .await
    .unwrap();
    for round in 0..2 {
        let copy = read(&state, "a").await;
        assert_eq!(copy.get("_vector").is_some(), round == 1, "{copy}");
        let Json(response) = embed_documents(
            State(state.clone()),
            Json(update(
                vec![json!({"_key":"a","text":"first","embedding_status":"ready"})],
                Some(vec![copy]),
            )),
        )
        .await
        .unwrap();
        assert_eq!(response["stored"], 1);
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let mut copy = read(&state, "a").await;
    copy["weight"] = json!(1);
    let Json(response) = embed_documents(
        State(state.clone()),
        Json(update(
            vec![json!({"_key":"a","text":"first"})],
            Some(vec![copy.clone()]),
        )),
    )
    .await
    .unwrap();
    assert_eq!(response["stored"], 1, "1 matches the stored 1.0");
    let mut copy = read(&state, "a").await;
    copy["zero"] = json!(-0.0);
    let err = embed_documents(
        State(state.clone()),
        Json(update(
            vec![json!({"_key":"a","text":"first"})],
            Some(vec![copy]),
        )),
    )
    .await
    .unwrap_err()
    .0;
    assert!(
        matches!(err, CogniGraphError::DocumentConflict(_)),
        "a signed zero is not the stored 0.0: {err:?}"
    );
    let mut copy = read(&state, "a").await;
    copy["weight"] = json!(1.5);
    let err = embed_documents(
        State(state.clone()),
        Json(update(
            vec![json!({"_key":"a","text":"first"})],
            Some(vec![copy]),
        )),
    )
    .await
    .unwrap_err()
    .0;
    assert!(
        matches!(err, CogniGraphError::DocumentConflict(_)),
        "{err:?}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

/// One stale copy in a batch refuses all of it; repeated keys carry the
/// same pre-batch copy and still merge in order.
#[tokio::test]
async fn a_batch_is_checked_item_by_item_and_refused_whole() {
    let (state, calls) = state(Duration::ZERO);
    let db = &state.backend;
    for key in ["a", "b"] {
        db.create_document("documents", json!({"_key":key,"title":key}))
            .await
            .unwrap();
    }
    let (a, b) = (read(&state, "a").await, read(&state, "b").await);
    let items = vec![
        json!({"_key":"a","text":"one"}),
        json!({"_key":"b","text":"two"}),
        json!({"_key":"a","text":"three"}),
    ];
    let Json(response) = embed_documents(
        State(state.clone()),
        Json(update(
            items.clone(),
            Some(vec![a.clone(), b.clone(), a.clone()]),
        )),
    )
    .await
    .unwrap();
    assert_eq!(response["stored"], 3);
    assert_eq!(read(&state, "a").await["text"], "three");
    let before = rows(&state).await;
    let fresh_a = read(&state, "a").await;
    let err = embed_documents(
        State(state.clone()),
        Json(update(items, Some(vec![fresh_a.clone(), b, fresh_a]))),
    )
    .await
    .unwrap_err()
    .0;
    assert!(
        matches!(err, CogniGraphError::DocumentConflict(_)),
        "{err:?}"
    );
    assert_eq!(rows(&state).await, before);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

/// A copy of a document that is gone answers 404 as before; malformed
/// preconditions are refused before anything else.
#[tokio::test]
async fn missing_targets_and_malformed_preconditions_never_reach_the_provider() {
    let (state, calls) = state(Duration::ZERO);
    state
        .backend
        .create_document("documents", json!({"_key":"a"}))
        .await
        .unwrap();
    let copy = read(&state, "a").await;
    state
        .backend
        .delete_document("documents", "a")
        .await
        .unwrap();
    let err = embed_documents(
        State(state.clone()),
        Json(update(
            vec![json!({"_key":"a","text":"x"})],
            Some(vec![copy.clone()]),
        )),
    )
    .await
    .unwrap_err()
    .0;
    assert!(
        matches!(err, CogniGraphError::DocumentNotFound { .. }),
        "{err:?}"
    );
    let item = || vec![json!({"_key":"a","text":"x"})];
    let mut without_update = request(item());
    without_update.expected = Some(vec![copy.clone()]);
    let mut upsert = request(item());
    upsert.upsert = true;
    upsert.expected = Some(vec![copy.clone()]);
    let malformed = [
        without_update,
        upsert,
        update(item(), Some(vec![])),
        update(item(), Some(vec![copy.clone(), copy.clone()])),
        update(item(), Some(vec![json!("a")])),
    ];
    for req in malformed {
        let err = embed_documents(State(state.clone()), Json(req))
            .await
            .unwrap_err()
            .0;
        assert!(
            matches!(err, CogniGraphError::ValidationError(_)),
            "{err:?}"
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(rows(&state).await, json!({}));
}

/// The stored document is read after the watch starts, so a write landing
/// right after that read is still refused at commit.
#[tokio::test]
async fn a_write_right_after_the_check_is_refused_at_commit() {
    let backend = Arc::new(crate::test_faults::FaultyBackend::new(NativeBackend::new()));
    let started = Arc::new(AtomicUsize::new(0));
    let state = AppState::new_shared(backend.clone()).with_embedder(Counting {
        started: started.clone(),
        delay: Duration::ZERO,
    });
    state
        .backend
        .create_document("documents", json!({"_key":"a","title":"first"}))
        .await
        .unwrap();
    let copy = read(&state, "a").await;
    backend.merge_after_next_get("documents", "a", json!({"title":"second"}));
    let err = embed_documents(
        State(state.clone()),
        Json(update(
            vec![json!({"_key":"a","text":"first"})],
            Some(vec![copy]),
        )),
    )
    .await
    .unwrap_err()
    .0;
    assert!(
        matches!(err, CogniGraphError::DocumentConflict(_)),
        "{err:?}"
    );
    let stored = read(&state, "a").await;
    assert_eq!(stored["title"], "second");
    assert!(stored.get("_vector").is_none(), "{stored}");
}

#[test]
fn comparing_numbers_preserves_integer_precision_and_float_sign() {
    use super::super::same_json;

    for (integer, float, equal) in [
        (json!(0), -0.0, false),
        (json!(0), 0.0, true),
        (json!(0), f64::from_bits(1), false),
        (json!(-1), -1.25, false),
        (
            json!(9_007_199_254_740_993u64),
            9_007_199_254_740_992.0,
            false,
        ),
        (
            json!(-9_007_199_254_740_993i64),
            -9_007_199_254_740_992.0,
            false,
        ),
        (json!(i64::MAX), 9_223_372_036_854_775_808.0, false),
        (json!(i64::MIN), -9_223_372_036_854_775_808.0, true),
        (json!(i64::MIN), -9_223_372_036_854_777_856.0, false),
        (json!(u64::MAX), 18_446_744_073_709_551_616.0, false),
        (json!(u64::MAX - 2047), 18_446_744_073_709_549_568.0, true),
    ] {
        let other = json!(float);
        assert_eq!(same_json(&integer, &other), equal, "{integer}, {other}");
        assert_eq!(same_json(&other, &integer), equal, "{other}, {integer}");
    }
}

#[tokio::test]
async fn a_rounded_number_in_the_last_copy_refuses_the_whole_batch() {
    let (state, calls) = state(Duration::ZERO);
    for key in ["a", "b"] {
        state
            .backend
            .create_document(
                "documents",
                json!({"_key":key, "nested":[{"amount":u64::MAX}]}),
            )
            .await
            .unwrap();
    }
    let before = rows(&state).await;
    let items = vec![
        json!({"_key":"a","text":"one"}),
        json!({"_key":"b","text":"two"}),
    ];
    let copies = vec![read(&state, "a").await, read(&state, "b").await];
    let mut rounded = copies.clone();
    rounded[1]["nested"][0]["amount"] = json!(u64::MAX as f64);
    let err = embed_documents(
        State(state.clone()),
        Json(update(items.clone(), Some(rounded))),
    )
    .await
    .unwrap_err()
    .0;
    assert!(matches!(err, CogniGraphError::DocumentConflict(_)));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(rows(&state).await, before);
    let Json(response) = embed_documents(State(state), Json(update(items, Some(copies))))
        .await
        .unwrap();
    assert_eq!(response["stored"], 2);
}
