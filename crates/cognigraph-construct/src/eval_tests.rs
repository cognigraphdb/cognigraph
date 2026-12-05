use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::json;

use super::*;
use crate::types::EvalQuestion;

fn fact(raw: &str) -> Fact {
    Fact::parse(raw).expect("valid fact fixture")
}

fn spec() -> EvalSpec {
    EvalSpec {
        space_id: "verified-space".into(),
        questions: vec![
            EvalQuestion {
                id: "q1".into(),
                question: String::new(),
                expected_facts: vec!["Alpha --REL--> Beta".into(), "malformed".into()],
                forbidden_facts: vec!["Gamma --BLOCKED--> Delta".into()],
            },
            EvalQuestion {
                id: "q2".into(),
                question: String::new(),
                expected_facts: vec!["Epsilon --REL--> Zeta".into(), "Alpha --REL--> Beta".into()],
                forbidden_facts: vec![
                    "Gamma --BLOCKED--> Delta".into(),
                    "Eta --BLOCKED--> Theta".into(),
                ],
            },
        ],
    }
}

#[test]
fn immutable_fact_scoring_deduplicates_and_preserves_spec_order() {
    let facts = HashSet::from([
        fact("Alpha --REL--> Beta"),
        fact("Gamma --BLOCKED--> Delta"),
    ]);

    let outcome = evaluate_facts("verified-space", &spec(), &facts);

    assert_eq!(outcome.expected_total, 2);
    assert_eq!(outcome.expected_found, 1);
    assert_eq!(
        outcome.missing,
        vec![fact("Epsilon --REL--> Zeta")],
        "missing facts follow their first EvalSpec occurrence"
    );
    assert_eq!(outcome.forbidden_total, 2);
    assert_eq!(outcome.forbidden_triggered, 1);
    assert_eq!(
        outcome.violations,
        vec![fact("Gamma --BLOCKED--> Delta")],
        "duplicate forbidden mentions count once"
    );
}

#[tokio::test]
async fn immutable_fact_scoring_matches_backend_scoring() {
    // The backend evaluator refuses unparsed lines; the immutable scorer keeps
    // dropping them so signed receipts reproduce. Compare on a valid spec.
    let mut valid = spec();
    valid.questions[0]
        .expected_facts
        .retain(|line| line != "malformed");
    let backend = NativeBackend::new();
    let facts = HashSet::from([
        fact("Alpha --REL--> Beta"),
        fact("Gamma --BLOCKED--> Delta"),
    ]);
    for (index, observed) in facts.iter().enumerate() {
        backend
            .create_edge(
                "facts",
                json!({
                    "_key": format!("fact-{index}"),
                    "_from": format!("entities/{}", entity_key(&observed.source)),
                    "_to": format!("entities/{}", entity_key(&observed.target)),
                    "relation_type": observed.relation,
                    "space_id": "verified-space",
                    "evidence_chunk_id": format!("chunk-{index}"),
                }),
            )
            .await
            .unwrap();
    }

    let from_backend = evaluate(&backend, "verified-space", &valid).await.unwrap();
    let from_facts = evaluate_facts("verified-space", &valid, &facts);

    assert_eq!(from_facts, from_backend);
}

/// A forbidden fact with a missing hyphen used to vanish from the spec, so
/// restraint reported 0 of 0 and passed. It is refused instead.
#[tokio::test]
async fn evaluate_refuses_a_line_that_does_not_parse_instead_of_dropping_it() {
    let backend = NativeBackend::new();
    let mut typo = spec();
    typo.questions[0]
        .expected_facts
        .retain(|line| line != "malformed");
    typo.questions[1].forbidden_facts = vec!["Eta -BLOCKED-> Theta".into()];
    let error = evaluate(&backend, "verified-space", &typo)
        .await
        .expect_err("a malformed forbidden fact is refused");
    let message = error.to_string();
    assert!(
        matches!(error, cognigraph_core::CogniGraphError::ValidationError(_)),
        "{message}"
    );
    assert!(
        message.contains("`q2`") && message.contains("`Eta -BLOCKED-> Theta`"),
        "{message}"
    );
}
