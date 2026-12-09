//! Gemini on Vertex AI: the settings that turn it on, the endpoint each
//! location uses, and the requests the embedding provider and the completion
//! lane send. Vertex and the token source are one local mock.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use super::*;
use crate::EmbeddingProvider;
use crate::completion::CompletionProvider;
use crate::google_auth::GoogleCredentials;
use crate::google_auth::tests::{
    Answer, ManualClock, Mock, Seen, TempDir, env, quick, token_answers,
};

const TOKEN_PATH: &str = "/computeMetadata/v1/instance/service-accounts/default/token";

fn settings(pairs: &[(&str, &str)]) -> Result<Option<VertexSettings>, Vec<SettingProblem>> {
    let pairs: Vec<(&str, String)> = pairs.iter().map(|(n, v)| (*n, (*v).to_owned())).collect();
    VertexSettings::read(env(&pairs))
}

fn problems(pairs: &[(&str, &str)]) -> Vec<&'static str> {
    settings(pairs)
        .expect_err("refused")
        .into_iter()
        .map(|problem| problem.name)
        .collect()
}

// ---------------------------------------------------------------- settings

#[test]
fn vertex_mode_is_off_without_a_project() {
    assert_eq!(settings(&[]).unwrap(), None);
    assert_eq!(settings(&[(PROJECT, "  ")]).unwrap(), None);
    assert_eq!(settings(&[("GEMINI_API_KEY", "k")]).unwrap(), None);
}

#[test]
fn the_location_defaults_to_global() {
    let found = settings(&[(PROJECT, "synthetic-project")])
        .unwrap()
        .unwrap();
    assert_eq!(found.project, "synthetic-project");
    assert_eq!(found.location, "global");
    assert_eq!(found.origin(), "https://aiplatform.googleapis.com");
}

#[test]
fn a_regional_location_uses_its_regional_host() {
    let found = settings(&[(PROJECT, "synthetic-project"), (LOCATION, "europe-west4")])
        .unwrap()
        .unwrap();
    assert_eq!(
        found.origin(),
        "https://europe-west4-aiplatform.googleapis.com"
    );
}

#[test]
fn an_api_key_with_vertex_mode_is_refused() {
    assert_eq!(
        problems(&[
            (PROJECT, "synthetic-project"),
            ("GEMINI_API_KEY", "synthetic-key")
        ]),
        ["GEMINI_API_KEY"]
    );
    let text = settings(&[
        (PROJECT, "synthetic-project"),
        ("GEMINI_API_KEY", "synthetic-key"),
    ])
    .unwrap_err()[0]
        .problem
        .clone();
    assert!(text.contains(PROJECT), "{text}");
    assert!(!text.contains("synthetic-key"), "{text}");
}

#[test]
fn a_base_url_with_vertex_mode_is_refused() {
    assert_eq!(
        problems(&[
            (PROJECT, "synthetic-project"),
            ("GEMINI_BASE_URL", "http://127.0.0.1:1")
        ]),
        ["GEMINI_BASE_URL"]
    );
}

#[test]
fn a_location_without_a_project_is_refused() {
    assert_eq!(problems(&[(LOCATION, "us-central1")]), [LOCATION]);
}

#[test]
fn a_project_or_location_that_cannot_be_in_a_url_is_refused() {
    for project in [
        "a/b",
        "proj?x=1",
        "has space",
        "UPPER",
        "-lead",
        "proj#frag",
    ] {
        assert_eq!(problems(&[(PROJECT, project)]), [PROJECT], "{project}");
    }
    for location in ["us/central1", "us-central1.", "Global", "x?y"] {
        assert_eq!(
            problems(&[(PROJECT, "synthetic-project"), (LOCATION, location)]),
            [LOCATION],
            "{location}"
        );
    }
    // A domain-scoped project and a project number are project ids too.
    for project in ["example.com:synthetic-project", "123456789012"] {
        assert!(
            settings(&[(PROJECT, project)]).unwrap().is_some(),
            "{project}"
        );
    }
}

// ---------------------------------------------------------------- requests

struct Rig {
    mock: Mock,
    vertex: Vertex,
    clock: ManualClock,
    _home: TempDir,
}

/// One mock answering both the metadata token endpoint (tokens `t-1`, `t-2`,
/// ...) and Vertex (through `answer`).
async fn rig(location: &str, answer: impl Fn(&Seen) -> Answer + Send + Sync + 'static) -> Rig {
    let tokens = token_answers("t", 3600, Duration::ZERO);
    let mock = Mock::start(move |seen| {
        if seen.path.split('?').next() == Some(TOKEN_PATH) {
            tokens(seen)
        } else {
            answer(seen)
        }
    })
    .await;
    let home = TempDir::new();
    let clock = ManualClock::new();
    let credentials = GoogleCredentials::from_lookup(env(&[
        ("HOME", home.path().display().to_string()),
        ("APPDATA", home.path().display().to_string()),
        ("GCE_METADATA_HOST", mock.host.clone()),
    ]))
    .unwrap()
    .with_retry(quick())
    .with_clock(clock.clock());
    let settings = VertexSettings::new("synthetic-project", location).unwrap();
    let vertex = Vertex::new(settings, Arc::new(credentials)).with_origin(mock.base.clone());
    Rig {
        mock,
        vertex,
        clock,
        _home: home,
    }
}

/// An embedding whose values say which text it is for.
fn embedding_of(seen: &Seen) -> Answer {
    let text = seen.json()["content"]["parts"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    Answer::json(
        200,
        json!({"embedding": {"values": [text.len() as f64, 1.0]}}),
    )
}

fn embedder(rig: &Rig) -> crate::gemini::GeminiProvider {
    crate::gemini::GeminiProvider::vertex(rig.vertex.clone(), None, None)
        .unwrap()
        .with_retry(quick())
}

const EMBED_PATH: &str = "/v1/projects/synthetic-project/locations/global/publishers/google/models/gemini-embedding-2:embedContent";

#[tokio::test]
async fn embeddings_send_one_text_per_request_and_keep_input_order() {
    // Shorter texts answer later, so answers arrive out of order.
    let rig = rig("global", |seen| {
        let length = seen.json()["content"]["parts"][0]["text"]
            .as_str()
            .unwrap()
            .len() as u64;
        embedding_of(seen).delayed(Duration::from_millis(60 - 10 * length))
    })
    .await;
    let vectors = embedder(&rig)
        .embed(&["a", "bb", "ccc", "dddd"])
        .await
        .unwrap();
    assert_eq!(
        vectors,
        vec![
            vec![1.0, 1.0],
            vec![2.0, 1.0],
            vec![3.0, 1.0],
            vec![4.0, 1.0]
        ]
    );
    let requests = rig.mock.to("/v1/");
    assert_eq!(requests.len(), 4);
    for seen in &requests {
        assert_eq!(seen.method, "POST");
        assert_eq!(seen.path, EMBED_PATH);
        assert_eq!(seen.bearer(), Some("t-1"));
        let body = seen.json();
        assert_eq!(body["content"]["role"], "user");
        assert!(body.get("outputDimensionality").is_none());
        assert!(body.get("taskType").is_none());
        assert!(body.get("model").is_none());
    }
    // One token for all four requests.
    assert_eq!(rig.mock.to(TOKEN_PATH).len(), 1);
    assert!(embedder(&rig).embed(&[]).await.unwrap().is_empty());
}

#[tokio::test]
async fn embeddings_in_flight_are_bounded() {
    let rig = rig("global", |seen| {
        embedding_of(seen).delayed(Duration::from_millis(40))
    })
    .await;
    let texts: Vec<String> = (0..20).map(|n| format!("text {n}")).collect();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    let provider = embedder(&rig).with_concurrency(4);
    assert_eq!(provider.embed(&texts).await.unwrap().len(), 20);
    assert!(rig.mock.peak() <= 4, "peak {}", rig.mock.peak());
    assert!(rig.mock.peak() >= 2, "peak {}", rig.mock.peak());
    assert_eq!(DEFAULT_EMBED_CONCURRENCY, 8);
}

#[tokio::test]
async fn embeddings_carry_the_output_size_and_task_type() {
    let rig = rig("global", embedding_of).await;
    let provider = crate::gemini::GeminiProvider::vertex(
        rig.vertex.clone(),
        Some("text-embedding-005".into()),
        Some(2),
    )
    .unwrap()
    .with_input_hints(true)
    .with_retry(quick());
    provider
        .embed_as(&["q"], crate::InputKind::Query)
        .await
        .unwrap();
    let seen = &rig.mock.to("/v1/")[0];
    assert!(
        seen.path
            .ends_with("/models/text-embedding-005:embedContent")
    );
    let body = seen.json();
    assert_eq!(body["outputDimensionality"], 2);
    assert_eq!(body["taskType"], "RETRIEVAL_QUERY");
}

#[tokio::test]
async fn a_regional_location_is_in_the_request_path() {
    let rig = rig("us-central1", embedding_of).await;
    embedder(&rig).embed(&["a"]).await.unwrap();
    assert_eq!(
        rig.mock.to("/v1/")[0].path,
        "/v1/projects/synthetic-project/locations/us-central1/publishers/google/models/gemini-embedding-2:embedContent"
    );
}

#[tokio::test]
async fn a_401_forces_one_token_refresh() {
    let rig = rig("global", |seen| {
        if seen.bearer() == Some("t-1") {
            Answer::json(401, json!({"error": {"message": "token expired"}}))
        } else {
            embedding_of(seen)
        }
    })
    .await;
    assert_eq!(
        embedder(&rig).embed(&["a"]).await.unwrap(),
        vec![vec![1.0, 1.0]]
    );
    assert_eq!(rig.mock.to(TOKEN_PATH).len(), 2);
    let bearers: Vec<_> = rig
        .mock
        .to("/v1/")
        .iter()
        .map(|seen| seen.bearer().unwrap().to_owned())
        .collect();
    assert_eq!(bearers, ["t-1", "t-2"]);
}

#[tokio::test]
async fn a_second_401_is_an_error_not_a_loop() {
    let rig = rig("global", |_| {
        Answer::json(401, json!({"error": {"message": "permission denied"}}))
    })
    .await;
    let error = format!("{:#}", embedder(&rig).embed(&["a"]).await.unwrap_err());
    assert!(error.contains("401"), "{error}");
    assert!(crate::is_provider_failure(
        &embedder(&rig).embed(&["a"]).await.unwrap_err()
    ));
    assert!(!error.contains("t-1") && !error.contains("t-2"), "{error}");
    // Two embed calls: each sent twice and refreshed once.
    assert_eq!(rig.mock.to("/v1/").len(), 4);
}

#[tokio::test]
async fn an_expired_token_is_replaced_mid_run() {
    let rig = rig("global", embedding_of).await;
    let provider = embedder(&rig);
    provider.embed(&["a"]).await.unwrap();
    rig.clock.advance(Duration::from_secs(3600));
    provider.embed(&["b"]).await.unwrap();
    let bearers: Vec<_> = rig
        .mock
        .to("/v1/")
        .iter()
        .map(|seen| seen.bearer().unwrap().to_owned())
        .collect();
    assert_eq!(bearers, ["t-1", "t-2"]);
}

#[tokio::test]
async fn a_vertex_error_names_its_status_and_message() {
    let rig = rig("global", |_| {
        Answer::json(
            404,
            json!({"error": {"message": "Publisher model was not found"}}),
        )
    })
    .await;
    let error = embedder(&rig).embed(&["a"]).await.unwrap_err();
    assert!(crate::is_provider_failure(&error));
    let text = format!("{error:#}");
    assert!(text.contains("404"), "{text}");
    assert!(text.contains("Publisher model was not found"), "{text}");
}

#[tokio::test]
async fn a_failed_token_is_a_provider_failure() {
    let rig = rig("global", embedding_of).await;
    let credentials = GoogleCredentials::from_lookup(env(&[
        ("HOME", rig._home.path().display().to_string()),
        ("GCE_METADATA_HOST", "127.0.0.1:1".into()),
    ]))
    .unwrap()
    .with_retry(quick());
    let vertex = Vertex::new(
        VertexSettings::new("synthetic-project", "global").unwrap(),
        Arc::new(credentials),
    )
    .with_origin(rig.mock.base.clone());
    let provider = crate::gemini::GeminiProvider::vertex(vertex, None, None).unwrap();
    let error = provider.embed(&["a"]).await.unwrap_err();
    assert!(crate::is_provider_failure(&error), "{error:#}");
    assert!(rig.mock.to("/v1/").is_empty());
}

#[tokio::test]
async fn the_completion_lane_calls_generate_content() {
    let rig = rig("global", |_| {
        Answer::json(
            200,
            json!({"candidates": [{"content": {"parts": [{"text": "{\"answer\":\"ok\"}"}]}}]}),
        )
    })
    .await;
    let provider = crate::completion::GeminiCompletion::vertex(
        rig.vertex.clone(),
        Some("gemini-synthetic".into()),
    )
    .unwrap()
    .with_retry(quick());
    assert_eq!(provider.model_name(), "gemini-synthetic");
    let schema = json!({"type": "object"});
    let answer = provider
        .complete_json("system text", "user text", &schema)
        .await
        .unwrap();
    assert_eq!(answer, json!({"answer": "ok"}));
    let seen = &rig.mock.to("/v1/")[0];
    assert_eq!(
        seen.path,
        "/v1/projects/synthetic-project/locations/global/publishers/google/models/gemini-synthetic:generateContent"
    );
    assert_eq!(seen.bearer(), Some("t-1"));
    let body: Value = seen.json();
    assert_eq!(body["contents"][0]["role"], "user");
    assert_eq!(body["contents"][0]["parts"][0]["text"], "user text");
    assert_eq!(body["systemInstruction"]["parts"][0]["text"], "system text");
    assert_eq!(
        body["generationConfig"]["responseMimeType"],
        "application/json"
    );
    assert_eq!(body["generationConfig"]["responseJsonSchema"], schema);
}

#[tokio::test]
async fn the_completion_lane_refreshes_once_on_401() {
    let rig = rig("global", |seen| {
        if seen.bearer() == Some("t-1") {
            Answer::json(401, json!({"error": {"message": "expired"}}))
        } else {
            Answer::json(
                200,
                json!({"candidates": [{"content": {"parts": [{"text": "{}"}]}}]}),
            )
        }
    })
    .await;
    let provider = crate::completion::GeminiCompletion::vertex(rig.vertex.clone(), None)
        .unwrap()
        .with_retry(quick());
    provider
        .complete_json("s", "u", &json!({"type": "object"}))
        .await
        .unwrap();
    assert_eq!(rig.mock.to(TOKEN_PATH).len(), 2);
}

#[tokio::test]
async fn user_credentials_name_a_quota_project() {
    // gcloud user credentials need a project to bill; service accounts and the
    // metadata server do not, so only user credentials send one.
    let mock = Mock::start({
        let tokens = token_answers("u", 3600, Duration::ZERO);
        move |seen| {
            if seen.path == "/token" {
                tokens(seen)
            } else {
                embedding_of(seen)
            }
        }
    })
    .await;
    let home = TempDir::new();
    let file = home.write(
        "adc.json",
        &crate::google_auth::tests::authorized_user(&format!("{}/token", mock.base)),
    );
    let credentials = GoogleCredentials::from_lookup(env(&[
        ("HOME", home.path().display().to_string()),
        ("GOOGLE_APPLICATION_CREDENTIALS", file.display().to_string()),
    ]))
    .unwrap()
    .with_retry(quick());
    let vertex = Vertex::new(
        VertexSettings::new("synthetic-project", "global").unwrap(),
        Arc::new(credentials),
    )
    .with_origin(mock.base.clone());
    crate::gemini::GeminiProvider::vertex(vertex, None, None)
        .unwrap()
        .embed(&["a"])
        .await
        .unwrap();
    assert_eq!(
        mock.to("/v1/")[0].headers["x-goog-user-project"],
        "synthetic-project"
    );

    let rig = rig("global", embedding_of).await;
    embedder(&rig).embed(&["a"]).await.unwrap();
    assert!(
        !rig.mock.to("/v1/")[0]
            .headers
            .contains_key("x-goog-user-project")
    );
}
