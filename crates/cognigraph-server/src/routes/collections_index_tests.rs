//! The index routes declare, list and drop unique constraints on
//! document collections, and refuse everything the backend refuses before
//! any constraint is stored.

use axum::Json;
use axum::extract::{Path, State};
use cognigraph_core::{CogniGraphError, CollectionType};
use cognigraph_native::NativeBackend;
use serde_json::json;

use super::{IndexRequest, drop_index, ensure_index, list_indexes};
use crate::state::AppState;

fn request(fields: &[&str]) -> IndexRequest {
    serde_json::from_value(json!({ "fields": fields })).unwrap()
}

#[tokio::test]
async fn declare_list_enforce_and_drop() {
    let state = AppState::new(NativeBackend::new());
    state
        .backend
        .ensure_collection("users", CollectionType::Document)
        .await
        .unwrap();
    let Json(made) = ensure_index(
        State(state.clone()),
        Path("users".into()),
        Json(request(&["email"])),
    )
    .await
    .unwrap();
    assert_eq!(made["collection"], "users");
    assert_eq!(made["index"]["name"], "email_unique");
    assert_eq!(
        made["index"]["unique"], true,
        "the route defaults to unique"
    );

    // Idempotent, and listed once.
    let Json(_) = ensure_index(
        State(state.clone()),
        Path("users".into()),
        Json(request(&["email"])),
    )
    .await
    .unwrap();
    let Json(listed) = list_indexes(State(state.clone()), Path("users".into()))
        .await
        .unwrap();
    assert_eq!(listed["count"], 1, "{listed}");
    assert_eq!(listed["indexes"][0]["fields"], json!(["email"]));

    // Enforced on the write path.
    state
        .backend
        .create_document("users", json!({ "_key": "a", "email": "x" }))
        .await
        .unwrap();
    let err = state
        .backend
        .create_document("users", json!({ "_key": "b", "email": "x" }))
        .await
        .unwrap_err();
    assert!(
        matches!(err, CogniGraphError::UniqueViolation { .. }),
        "{err:?}"
    );

    let Json(dropped) = drop_index(
        State(state.clone()),
        Path(("users".into(), "email_unique".into())),
    )
    .await
    .unwrap();
    assert_eq!(dropped["dropped"], true);
    let Json(again) = drop_index(
        State(state.clone()),
        Path(("users".into(), "email_unique".into())),
    )
    .await
    .unwrap();
    assert_eq!(again["dropped"], false);
    state
        .backend
        .create_document("users", json!({ "_key": "b", "email": "x" }))
        .await
        .unwrap();
}

#[tokio::test]
async fn refusals_happen_before_any_constraint_is_stored() {
    let state = AppState::new(NativeBackend::new());
    state
        .backend
        .ensure_collection("links", CollectionType::Edge)
        .await
        .unwrap();
    // Edge collection: validation error from the backend.
    let err = ensure_index(
        State(state.clone()),
        Path("links".into()),
        Json(request(&["x"])),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err.0, CogniGraphError::ValidationError(_)),
        "{err:?}"
    );
    // System and managed names: refused by the guard as forbidden.
    for name in ["_users", "neurons", "side_views"] {
        let err = ensure_index(
            State(state.clone()),
            Path(name.into()),
            Json(request(&["x"])),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(
                err.0,
                CogniGraphError::Forbidden(_) | CogniGraphError::ValidationError(_)
            ),
            "{name}: {err:?}"
        );
    }
    // Malformed definitions: 400 before the backend.
    for body in [
        json!({ "fields": [] }),
        json!({ "fields": ["a"], "index_type": "fulltext" }),
        json!({ "fields": ["a"], "name": "bad/name" }),
    ] {
        let req: IndexRequest = serde_json::from_value(body.clone()).unwrap();
        let err = ensure_index(State(state.clone()), Path("users".into()), Json(req))
            .await
            .unwrap_err();
        assert!(
            matches!(err.0, CogniGraphError::ValidationError(_)),
            "{body}: {err:?}"
        );
    }
    // Declaring over existing duplicates is a 409 and stores nothing.
    for key in ["a", "b"] {
        state
            .backend
            .create_document("users", json!({ "_key": key, "email": "same" }))
            .await
            .unwrap();
    }
    let err = ensure_index(
        State(state.clone()),
        Path("users".into()),
        Json(request(&["email"])),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err.0, CogniGraphError::UniqueViolation { .. }),
        "{err:?}"
    );
    let Json(listed) = list_indexes(State(state.clone()), Path("users".into()))
        .await
        .unwrap();
    assert_eq!(listed["count"], 0);
    // Listing an unknown collection is an empty catalog, not an error.
    let Json(none) = list_indexes(State(state), Path("nothing".into()))
        .await
        .unwrap();
    assert_eq!(none["count"], 0);
}

/// The listing says which declarations answer equality reads: a
/// single-field unique constraint and every non-unique index do; a compound
/// unique constraint is enforced but never read.
#[tokio::test]
async fn listing_reports_which_indexes_serve_reads() {
    let state = AppState::new(NativeBackend::new());
    for body in [
        json!({ "fields": ["email"] }),
        json!({ "fields": ["first", "last"] }),
        json!({ "fields": ["team"], "unique": false }),
        json!({ "fields": ["profile.handle"], "sparse": true }),
        json!({ "fields": ["org", "role"], "unique": false }),
    ] {
        let Json(_) = ensure_index(
            State(state.clone()),
            Path("users".into()),
            Json(serde_json::from_value(body).unwrap()),
        )
        .await
        .unwrap();
    }
    let Json(listed) = list_indexes(State(state), Path("users".into()))
        .await
        .unwrap();
    let reads: Vec<(String, bool)> = listed["indexes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|index| {
            (
                index["name"].as_str().unwrap().to_string(),
                index["used_for_reads"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        reads,
        [
            ("email_unique".to_string(), true),
            ("first_last_unique".to_string(), false),
            ("team_idx".to_string(), true),
            ("profile.handle_unique".to_string(), true),
            ("org_role_idx".to_string(), true),
        ]
    );
}

/// The definition one POST reports, from a request body.
async fn ensure(state: &AppState, body: serde_json::Value) -> serde_json::Value {
    let Json(made) = ensure_index(
        State(state.clone()),
        Path("users".into()),
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
    .unwrap();
    made["index"].clone()
}

async fn listed_names(state: &AppState) -> Vec<String> {
    let Json(listed) = list_indexes(State(state.clone()), Path("users".into()))
        .await
        .unwrap();
    let mut names: Vec<String> = listed["indexes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|index| index["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn each_declaration_reports_the_definition_it_ensured() {
    let state = AppState::new(NativeBackend::new());
    state
        .backend
        .ensure_collection("users", CollectionType::Document)
        .await
        .unwrap();
    let declarations = [
        // (request, the definition it reports)
        (
            json!({"fields": ["x"], "name": "by_x"}),
            json!({"index_type": "persistent", "fields": ["x"], "unique": true, "sparse": false, "name": "by_x"}),
        ),
        // The same field, uniqueness and sparsity under another name.
        (
            json!({"fields": ["x"], "name": "second_x"}),
            json!({"index_type": "persistent", "fields": ["x"], "unique": true, "sparse": false, "name": "second_x"}),
        ),
        // No name: the default one, though named definitions share the field.
        (
            json!({"fields": ["x"]}),
            json!({"index_type": "persistent", "fields": ["x"], "unique": true, "sparse": false, "name": "x_unique"}),
        ),
        (
            json!({"fields": ["x"], "unique": false, "name": "x_persistent"}),
            json!({"index_type": "persistent", "fields": ["x"], "unique": false, "sparse": false, "name": "x_persistent"}),
        ),
        // The same definition but its type.
        (
            json!({"fields": ["x"], "unique": false, "index_type": "hash", "name": "x_hash"}),
            json!({"index_type": "hash", "fields": ["x"], "unique": false, "sparse": false, "name": "x_hash"}),
        ),
        (
            json!({"fields": ["x"], "unique": false}),
            json!({"index_type": "persistent", "fields": ["x"], "unique": false, "sparse": false, "name": "x_idx"}),
        ),
        (
            json!({"fields": ["x"], "sparse": true, "name": "x_sparse"}),
            json!({"index_type": "persistent", "fields": ["x"], "unique": true, "sparse": true, "name": "x_sparse"}),
        ),
    ];
    let mut failures = Vec::new();
    // Twice: a repeated ensure reports the same definition.
    for pass in ["first", "repeated"] {
        for (request, expected) in &declarations {
            let reported = ensure(&state, request.clone()).await;
            if reported != *expected {
                failures.push(format!(
                    "{pass} {request}: reported {reported}, expected {expected}"
                ));
            }
        }
    }
    let names = listed_names(&state).await;
    assert_eq!(
        names,
        [
            "by_x",
            "second_x",
            "x_hash",
            "x_idx",
            "x_persistent",
            "x_sparse",
            "x_unique"
        ],
        "every declaration is listed once"
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[tokio::test]
async fn dropping_the_reported_name_leaves_the_earlier_constraint() {
    let state = AppState::new(NativeBackend::new());
    state
        .backend
        .ensure_collection("users", CollectionType::Document)
        .await
        .unwrap();
    ensure(&state, json!({"fields": ["x"], "name": "by_x"})).await;
    let second = ensure(&state, json!({"fields": ["x"], "name": "second_x"})).await;
    let name = second["name"].as_str().unwrap().to_string();
    let Json(dropped) = drop_index(State(state.clone()), Path(("users".into(), name)))
        .await
        .unwrap();
    assert_eq!(dropped["dropped"], true);
    assert_eq!(listed_names(&state).await, ["by_x"]);
    state
        .backend
        .create_document("users", json!({ "_key": "a", "x": 1 }))
        .await
        .unwrap();
    let err = state
        .backend
        .create_document("users", json!({ "_key": "b", "x": 1 }))
        .await
        .unwrap_err();
    assert!(
        matches!(err, CogniGraphError::UniqueViolation { .. }),
        "the first constraint still holds: {err:?}"
    );
}

#[tokio::test]
async fn dot_index_names_are_refused_before_declaration() {
    let state = AppState::new(NativeBackend::new());
    state
        .backend
        .ensure_collection("users", CollectionType::Document)
        .await
        .unwrap();
    for name in [".", ".."] {
        let mut req = request(&["email"]);
        req.name = Some(name.into());
        let err = ensure_index(State(state.clone()), Path("users".into()), Json(req))
            .await
            .unwrap_err();
        assert!(matches!(err.0, CogniGraphError::ValidationError(_)));
    }
    assert!(
        state
            .backend
            .list_indexes("users")
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn dot_index_names_are_the_only_query_drop_targets() {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;
    let state = AppState::new(NativeBackend::new());
    ensure(&state, json!({"fields":["email"],"name":"email.v1"})).await;
    let app = super::router().with_state(state.clone());
    for (query, expected) in [
        ("?name=.", 200),
        ("?name=..", 200),
        ("", 400),
        ("?name=email.v1", 400),
        ("?name=.&name=..", 400),
        ("?name=.&other=x", 400),
    ] {
        let request = Request::delete(format!("/users/indexes{query}"))
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status().as_u16(), expected, "{query}");
    }
    assert_eq!(listed_names(&state).await, ["email.v1"]);
}
