//! Evaluation.

use super::*;

#[tokio::test]
async fn evaluate_measures_recall_and_restraint() {
    let state = seeded_state().await;
    let _ = ingest(
        State(state.clone()),
        Json(IngestRequest {
            space_type: "acme".into(),
            chunks: chunks("Everyone knows DataCloud runs on Nimbus these days."),
        }),
    )
    .await
    .unwrap();

    let spec: EvalSpec = serde_json::from_value(json!({
        "space_id": "acme",
        "questions": [{
            "id": "q1",
            "question": "Who supplies DataCloud?",
            "expected_facts": [
                "Nimbus --SUPPLIES--> DataCloud",
                "Nimbus --HOSTS--> DataCloud"
            ],
            "forbidden_facts": ["DataCloud --SUPPLIES--> Nimbus"]
        }]
    }))
    .unwrap();

    // Inline spec.
    let Json(report) = evaluate_space(
        State(state.clone()),
        Json(EvaluateRequest {
            space_type: "acme".into(),
            eval: Some(spec.clone()),
        }),
    )
    .await
    .unwrap();
    assert_eq!(report["recall"]["found"], 1);
    assert_eq!(report["recall"]["total"], 2);
    assert_eq!(report["restraint"]["violations"], 0);
    assert_eq!(report["recall_ok"], false);
    assert_eq!(report["restraint_ok"], true);
    assert_eq!(report["missing"][0], "Nimbus --HOSTS--> DataCloud");

    // Stored spec: same result from the eval_specs collection.
    let mut doc = serde_json::to_value(&spec).unwrap();
    doc["_key"] = json!("acme");
    state
        .managed_backend
        .create_document(EVAL_SPECS, doc)
        .await
        .unwrap();
    let Json(report) = evaluate_space(
        State(state.clone()),
        Json(EvaluateRequest {
            space_type: "acme".into(),
            eval: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(report["recall"]["found"], 1);

    // No inline spec and nothing stored -> validation error.
    let missing = evaluate_space(
        State(state),
        Json(EvaluateRequest {
            space_type: "other".into(),
            eval: None,
        }),
    )
    .await;
    assert!(missing.is_err());
}
#[tokio::test]
async fn unknown_space_and_empty_chunks_rejected() {
    let state = seeded_state().await;
    assert!(
        ingest(
            State(state.clone()),
            Json(IngestRequest {
                space_type: "nope".into(),
                chunks: chunks("text"),
            }),
        )
        .await
        .is_err()
    );
    assert!(
        ingest(
            State(state),
            Json(IngestRequest {
                space_type: "acme".into(),
                chunks: Vec::new(),
            }),
        )
        .await
        .is_err()
    );
}

/// Each line shape the lenient parser used to drop or misread. Every one must
/// answer a validation error naming the question and the line, inline or
/// stored, on the fact evaluation and answer evaluation routes.
#[tokio::test]
async fn evaluation_routes_refuse_fact_lines_that_do_not_parse() {
    let state = seeded_state()
        .await
        .with_completion(ScriptedCompletion(json!({
            "facts": ["Nimbus --SUPPLIES--> DataCloud"]
        })));
    for (kind, line) in [
        ("forbidden", "DataCloud -SUPPLIES-> Nimbus"),
        ("forbidden", "DataCloud --SUPPLIES-> Nimbus"),
        ("expected", "Nimbus --SUPPLIES--> "),
        ("expected", "Nim--bus --SUPPLIES--> DataCloud"),
    ] {
        let mut question = json!({
            "id": "typo-q",
            "question": "Who supplies DataCloud?",
            "expected_facts": ["Nimbus --SUPPLIES--> DataCloud"],
            "forbidden_facts": ["DataCloud --SUPPLIES--> Nimbus"]
        });
        question[format!("{kind}_facts")] = json!([line]);
        let spec: EvalSpec =
            serde_json::from_value(json!({"space_id": "acme", "questions": [question]})).unwrap();
        let refused = |error: AppError| {
            let message = error.0.to_string();
            assert!(
                matches!(error.0, CogniGraphError::ValidationError(_)),
                "{line}: {message}"
            );
            assert!(
                message.contains("`typo-q`") && message.contains(&format!("`{line}`")),
                "{line}: {message}"
            );
        };
        refused(
            evaluate_space(
                State(state.clone()),
                Json(EvaluateRequest {
                    space_type: "acme".into(),
                    eval: Some(spec.clone()),
                }),
            )
            .await
            .expect_err(line),
        );
        refused(
            answer_eval_route(
                State(state.clone()),
                Json(AnswerEvalRequest {
                    space_type: "acme".into(),
                    eval: Some(spec.clone()),
                    two_pass: false,
                    evidence_sentences: false,
                }),
            )
            .await
            .expect_err(line),
        );
        refused(
            propose(
                State(state.clone()),
                None,
                Json(ProposeRequest {
                    space_type: "acme".into(),
                    gaps: None,
                    eval: Some(spec.clone()),
                    side_views: None,
                }),
            )
            .await
            .expect_err(line),
        );
    }

    // Gap lines passed to propose directly are read the same strict way.
    let error = propose(
        State(state.clone()),
        None,
        Json(ProposeRequest {
            space_type: "acme".into(),
            gaps: Some(vec!["Nim--bus --HOSTS--> DataCloud".into()]),
            eval: None,
            side_views: None,
        }),
    )
    .await
    .expect_err("ambiguous gap");
    assert!(
        error.0.to_string().contains("more than one `--`"),
        "{:?}",
        error.0
    );

    // A stored spec with a typo is refused the same way.
    let mut doc = json!({
        "_key": "acme",
        "space_id": "acme",
        "questions": [{
            "id": "typo-q",
            "expected_facts": ["Nimbus --SUPPLIES--> DataCloud"],
            "forbidden_facts": ["DataCloud -SUPPLIES-> Nimbus"]
        }]
    });
    doc["_key"] = json!("acme");
    state
        .managed_backend
        .create_document(EVAL_SPECS, doc)
        .await
        .unwrap();
    let error = evaluate_space(
        State(state),
        Json(EvaluateRequest {
            space_type: "acme".into(),
            eval: None,
        }),
    )
    .await
    .expect_err("stored typo");
    assert!(
        error
            .0
            .to_string()
            .contains("`DataCloud -SUPPLIES-> Nimbus`")
    );
}
