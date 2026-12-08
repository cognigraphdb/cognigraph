//! Answer evaluation asks the completion provider once or twice per
//! question, so it needs write scope and a bounded question list.
//! `/evaluate` and `/advise` spend nothing and stay at read scope. The
//! requests go through the construct router as the server mounts it.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use cognigraph_auth::{AuthProvider, Role};
use tower::ServiceExt;

use super::*;

struct Counting(Arc<AtomicUsize>);

#[async_trait::async_trait]
impl cognigraph_embeddings::completion::CompletionProvider for Counting {
    async fn complete_json(&self, _: &str, _: &str, _: &Value) -> anyhow::Result<Value> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!({"facts": []}))
    }

    fn model_name(&self) -> &str {
        "counting"
    }
}

struct Setup {
    app: Router,
    calls: Arc<AtomicUsize>,
    users: Vec<(Role, User)>,
}

async fn setup() -> Setup {
    let calls = Arc::new(AtomicUsize::new(0));
    let state = seeded_state().await;
    // An empty fact graph: the trace is empty, the provider is still asked.
    state
        .managed_backend
        .ensure_collection("facts", cognigraph_core::CollectionType::Edge)
        .await
        .unwrap();
    let auth = AuthProvider::new(state.managed_backend.clone())
        .await
        .unwrap();
    let mut users = Vec::new();
    for role in [Role::Viewer, Role::ScriptRunner, Role::Editor, Role::Admin] {
        let name = format!("{role:?}").to_lowercase();
        let user = auth
            .create_user(&name, "test-password", role)
            .await
            .unwrap();
        users.push((role, user));
    }
    let state = state
        .with_auth(auth)
        .with_jwt("test-secret".into(), 3600)
        .with_completion(Counting(calls.clone()));
    let app = Router::new()
        .nest(
            "/construct",
            crate::routes::construct::guarded_router(&state),
        )
        .with_state(state);
    Setup { app, calls, users }
}

async fn post(app: &Router, path: &str, user: &User, body: Value) -> (StatusCode, Value) {
    let token = cognigraph_auth::jwt::issue(user, 0, "test-secret", 3600);
    let response = app
        .clone()
        .oneshot(
            Request::post(path)
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn spec(questions: usize) -> Value {
    json!({
        "space_id": "acme",
        "questions": (0..questions).map(|index| json!({
            "id": format!("q{index}"),
            "question": "Who supplies DataCloud?",
            "expected_facts": ["Nimbus --SUPPLIES--> DataCloud"],
            "forbidden_facts": []
        })).collect::<Vec<_>>()
    })
}

#[tokio::test]
async fn answer_eval_needs_write_scope_and_evaluation_stays_readable() {
    let Setup { app, calls, users } = setup().await;
    for (role, user) in &users {
        let writer = matches!(role, Role::Editor | Role::Admin);
        let (status, body) = post(
            &app,
            "/construct/answer-eval",
            user,
            json!({"space_type": "acme", "eval": spec(1), "two_pass": true}),
        )
        .await;
        let expected = if writer {
            StatusCode::OK
        } else {
            StatusCode::FORBIDDEN
        };
        assert_eq!(status, expected, "{role:?}: {body}");

        for (path, body) in [
            (
                "/construct/evaluate",
                json!({"space_type": "acme", "eval": spec(1)}),
            ),
            (
                "/construct/advise",
                json!({"space_type": "acme", "chunks": chunks("Nimbus supplies DataCloud.")}),
            ),
        ] {
            let (status, answer) = post(&app, path, user, body).await;
            assert_eq!(status, StatusCode::OK, "{role:?} {path}: {answer}");
        }
    }
    // Two writers, one question, two passes each.
    assert_eq!(calls.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn answer_eval_refuses_too_many_questions_before_any_model_call() {
    let Setup { app, calls, users } = setup().await;
    let admin = &users
        .iter()
        .find(|(role, _)| *role == Role::Admin)
        .unwrap()
        .1;
    let limit = super::super::MAX_ANSWER_EVAL_QUESTIONS;

    let (status, body) = post(
        &app,
        "/construct/answer-eval",
        admin,
        json!({"space_type": "acme", "eval": spec(limit + 1)}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.to_string().contains(&limit.to_string()), "{body}");
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // Exactly the limit is accepted: one call per question.
    let (status, body) = post(
        &app,
        "/construct/answer-eval",
        admin,
        json!({"space_type": "acme", "eval": spec(limit)}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(calls.load(Ordering::SeqCst), limit);
}
