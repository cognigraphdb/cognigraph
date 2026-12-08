//! The neuron transition table and its append-only review history.
//! proposed → accepted | rejected, accepted → retired; everything else,
//! including a repeat of the current status, is refused with 409 and writes
//! nothing.
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use cognigraph_auth::{Role, User};
use cognigraph_construct::NeuronStatus;
use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use super::{NEURONS, SPACE_TYPES, TransitionRequest, create_neuron, transition};
use crate::state::AppState;

use NeuronStatus::{Accepted, Proposed, Rejected, Retired};

async fn state() -> AppState {
    let backend = NativeBackend::new();
    backend
        .create_document(
            SPACE_TYPES,
            json!({
                "_key": "pharma", "id": "pharma",
                "entities": [
                    {"name": "Meridian", "type": "org", "aliases": []},
                    {"name": "Compound X", "type": "compound", "aliases": []}
                ],
                "relation_rules": [{"source": "Meridian", "relation": "SUPPLIES",
                    "target": "Compound X", "when_any": ["meridian supplies compound x"]}]
            }),
        )
        .await
        .unwrap();
    AppState::new(backend)
}

async fn proposed(state: &AppState, id: &str) {
    let body = json!({
        "space_type": "pharma", "id": id, "type": "relation_hint",
        "confidence": 0.9, "evidence": ["contract text"],
        "source": "Meridian", "relation": "SUPPLIES", "target": "Compound X",
        "triggers": [format!("meridian supplies compound x {id}")]
    });
    let created = create_neuron(
        State(state.clone()),
        None,
        axum::Json(serde_json::from_value(body).unwrap()),
    )
    .await;
    assert!(created.is_ok(), "create {id}");
}

fn reviewer(name: &str) -> Option<Extension<User>> {
    Some(Extension(User {
        key: name.into(),
        username: name.into(),
        role: Role::Editor,
        tenant: "default".into(),
    }))
}

async fn move_to(
    state: &AppState,
    id: &str,
    by: &str,
    note: Option<&str>,
    to: NeuronStatus,
) -> Result<Value, StatusCode> {
    transition(
        State(state.clone()),
        Path(id.to_string()),
        reviewer(by),
        Some(axum::Json(TransitionRequest {
            note: note.map(str::to_string),
        })),
        to,
    )
    .await
    .map(|json| json.0)
    .map_err(|error| error.into_response().status())
}

async fn stored(state: &AppState, id: &str) -> Value {
    state
        .backend
        .get_document(NEURONS, id)
        .await
        .unwrap()
        .unwrap()
}

/// Puts a fresh neuron into `status` through allowed transitions.
async fn neuron_in(state: &AppState, id: &str, status: NeuronStatus) {
    proposed(state, id).await;
    match status {
        Proposed => {}
        Accepted => {
            move_to(state, id, "setup", None, Accepted).await.unwrap();
        }
        Rejected => {
            move_to(state, id, "setup", None, Rejected).await.unwrap();
        }
        Retired => {
            move_to(state, id, "setup", None, Accepted).await.unwrap();
            move_to(state, id, "setup", None, Retired).await.unwrap();
        }
    }
}

#[tokio::test]
async fn every_move_outside_the_table_is_refused_with_409_and_writes_nothing() {
    let state = state().await;
    let all = [Proposed, Accepted, Rejected, Retired];
    let allowed = [
        (Proposed, Accepted),
        (Proposed, Rejected),
        (Accepted, Retired),
    ];
    let mut checked = 0;
    for from in all {
        for to in [Accepted, Rejected, Retired] {
            let id = format!("n-{from:?}-{to:?}").to_lowercase();
            neuron_in(&state, &id, from).await;
            let before = stored(&state, &id).await;
            let result = move_to(&state, &id, "mallory", Some("again"), to).await;
            if allowed.contains(&(from, to)) {
                assert!(result.is_ok(), "{from:?} -> {to:?} must be allowed");
            } else {
                assert_eq!(
                    result.err(),
                    Some(StatusCode::CONFLICT),
                    "{from:?} -> {to:?}"
                );
                assert_eq!(
                    stored(&state, &id).await,
                    before,
                    "{from:?} -> {to:?} wrote"
                );
                checked += 1;
            }
        }
    }
    // Repeats (accepted→accepted, rejected→rejected, retired→retired) are
    // among the nine refused moves.
    assert_eq!(checked, 9);
}

#[tokio::test]
async fn each_transition_appends_actor_from_to_note_and_time() {
    let state = state().await;
    proposed(&state, "audited").await;
    move_to(
        &state,
        "audited",
        "vera",
        Some("verified against p.3"),
        Accepted,
    )
    .await
    .unwrap();
    move_to(&state, "audited", "otto", None, Retired)
        .await
        .unwrap();

    let doc = stored(&state, "audited").await;
    let history = doc["review_history"].as_array().expect("review_history");
    assert_eq!(history.len(), 2);
    assert_eq!(history[0]["sequence"], 0);
    assert_eq!(history[0]["by"], "vera");
    assert_eq!(history[0]["from"], "proposed");
    assert_eq!(history[0]["to"], "accepted");
    assert_eq!(history[0]["note"], "verified against p.3");
    assert!(history[0]["at"].as_u64().unwrap() > 0);
    assert_eq!(history[1]["sequence"], 1);
    assert_eq!(history[1]["by"], "otto");
    assert_eq!(history[1]["from"], "accepted");
    assert_eq!(history[1]["to"], "retired");
    assert!(history[1].get("note").is_none(), "no note given");

    // The latest-review fields describe the latest transition only: the
    // first reviewer's note no longer sits next to the second reviewer.
    assert_eq!(doc["status"], "retired");
    assert_eq!(doc["reviewed_by"], "otto");
    assert!(doc["review_note"].is_null(), "{doc}");
}

#[tokio::test]
async fn a_refused_repeat_keeps_the_first_reviewers_attribution() {
    let state = state().await;
    proposed(&state, "kept").await;
    move_to(&state, "kept", "vera", Some("first"), Accepted)
        .await
        .unwrap();
    assert_eq!(
        move_to(&state, "kept", "mallory", Some("second"), Accepted)
            .await
            .err(),
        Some(StatusCode::CONFLICT)
    );
    let doc = stored(&state, "kept").await;
    assert_eq!(doc["reviewed_by"], "vera");
    assert_eq!(doc["review_note"], "first");
    assert_eq!(doc["review_history"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn the_refusal_names_the_current_status_and_the_allowed_source() {
    let state = state().await;
    neuron_in(&state, "named", Rejected).await;
    let error = transition(
        State(state.clone()),
        Path("named".to_string()),
        None,
        None::<axum::Json<TransitionRequest>>,
        Accepted,
    )
    .await
    .err()
    .expect("refused");
    let message = error.0.to_string();
    assert!(message.contains("rejected"), "{message}");
    assert!(message.contains("proposed"), "{message}");
}
