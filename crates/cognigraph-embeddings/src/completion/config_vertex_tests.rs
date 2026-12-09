//! The completion, side-view and judge lanes in Vertex AI mode: a Vertex
//! project stands in for the Gemini API key, the two together are refused,
//! and every Gemini lane shares one set of credentials.

use std::sync::Arc;

use super::*;
use crate::google_auth::GoogleCredentials;
use crate::google_auth::tests::{TempDir, env, nothing_found};
use crate::vertex::{LOCATION, PROJECT};

/// Settings with a home directory of their own, so no real ADC file is read.
fn config(home: &TempDir, values: &[(&str, &str)]) -> CompletionConfig {
    let mut pairs: Vec<(&str, String)> = nothing_found(home);
    pairs.extend(
        values
            .iter()
            .map(|(name, value)| (*name, (*value).to_owned())),
    );
    let lookup = env(&pairs);
    CompletionConfig::from_lookup(|name| lookup(name))
}

fn vertex_of(spec: &ProviderSpec) -> &crate::vertex::Vertex {
    spec.vertex.as_ref().expect("a Vertex lane")
}

#[test]
fn a_vertex_project_alone_selects_gemini_on_vertex() {
    let home = TempDir::new();
    let settings = config(&home, &[(PROJECT, "synthetic-project")]);
    let spec = settings.completion_spec().unwrap().unwrap();
    assert_eq!(spec.kind, ProviderKind::Gemini);
    assert_eq!(spec.model, DEFAULT_GEMINI_COMPLETION_MODEL);
    assert_eq!(vertex_of(&spec).settings().location, "global");
    let sideviews = settings.sideviews_spec().unwrap().unwrap();
    assert_eq!(sideviews.kind, ProviderKind::Gemini);
    assert!(settings.completion_provider().unwrap().is_some());
}

#[test]
fn an_openai_key_still_comes_first_and_gemini_can_be_named() {
    let home = TempDir::new();
    let both = [
        (PROJECT, "synthetic-project"),
        ("OPENAI_API_KEY", "synthetic-openai"),
    ];
    let settings = config(&home, &both);
    assert_eq!(
        settings.completion_spec().unwrap().unwrap().kind,
        ProviderKind::OpenAi
    );
    let mut named = both.to_vec();
    named.push(("COGNIGRAPH_SIDEVIEWS_PROVIDER", "gemini"));
    let settings = config(&home, &named);
    let sideviews = settings.sideviews_spec().unwrap().unwrap();
    assert_eq!(sideviews.kind, ProviderKind::Gemini);
    assert!(sideviews.vertex.is_some());
}

#[test]
fn every_gemini_lane_shares_one_set_of_credentials() {
    let home = TempDir::new();
    let settings = config(
        &home,
        &[
            (PROJECT, "synthetic-project"),
            ("COGNIGRAPH_SIDEVIEWS_MODEL", "gemini-other"),
        ],
    );
    let main = settings.completion_spec().unwrap().unwrap();
    let sideviews = settings.sideviews_spec().unwrap().unwrap();
    assert!(Arc::ptr_eq(
        vertex_of(&main).credentials(),
        vertex_of(&sideviews).credentials()
    ));

    // The server hands in the credentials it checked at start.
    let given = Arc::new(GoogleCredentials::from_lookup(env(&nothing_found(&home))).unwrap());
    let settings =
        config(&home, &[(PROJECT, "synthetic-project")]).with_google_credentials(given.clone());
    let main = settings.completion_spec().unwrap().unwrap();
    assert!(Arc::ptr_eq(vertex_of(&main).credentials(), &given));
}

#[test]
fn a_key_with_vertex_mode_is_refused_for_a_gemini_lane() {
    let home = TempDir::new();
    let settings = config(
        &home,
        &[
            (PROJECT, "synthetic-project"),
            ("GEMINI_API_KEY", "synthetic-gemini"),
        ],
    );
    let error = format!("{:#}", settings.completion_provider().err().unwrap());
    assert!(error.contains("GEMINI_API_KEY cannot be used"), "{error}");
    assert!(!error.contains("synthetic-gemini"), "{error}");
}

#[test]
fn a_base_url_or_a_stray_location_is_refused_for_a_gemini_lane() {
    let home = TempDir::new();
    let settings = config(
        &home,
        &[
            (PROJECT, "synthetic-project"),
            ("GEMINI_BASE_URL", "http://127.0.0.1:9/v1beta"),
        ],
    );
    let error = format!("{:#}", settings.completion_provider().err().unwrap());
    assert!(error.contains("GEMINI_BASE_URL"), "{error}");

    let settings = config(
        &home,
        &[
            (LOCATION, "us-central1"),
            ("GEMINI_API_KEY", "synthetic-gemini"),
        ],
    );
    let error = format!("{:#}", settings.completion_provider().err().unwrap());
    assert!(error.contains(LOCATION), "{error}");
}

#[test]
fn unusable_credentials_are_refused_naming_where_they_came_from() {
    let home = TempDir::new();
    let file = home.write("adc.json", r#"{"type": "external_account"}"#);
    let file = file.display().to_string();
    let settings = config(
        &home,
        &[
            (PROJECT, "synthetic-project"),
            ("GOOGLE_APPLICATION_CREDENTIALS", file.as_str()),
        ],
    );
    let error = format!("{:#}", settings.completion_provider().err().unwrap());
    assert!(error.contains("COGNIGRAPH_COMPLETION_PROVIDER"), "{error}");
    assert!(error.contains("external_account"), "{error}");
}

#[test]
fn a_gemini_lane_without_key_or_project_names_both() {
    let home = TempDir::new();
    let settings = config(&home, &[("COGNIGRAPH_COMPLETION_PROVIDER", "gemini")]);
    let error = format!("{:#}", settings.completion_provider().err().unwrap());
    assert!(error.contains("GEMINI_API_KEY required"), "{error}");
    assert!(error.contains(PROJECT), "{error}");
}

#[test]
fn the_openai_judge_is_unaffected_by_vertex_mode() {
    let home = TempDir::new();
    let settings = config(
        &home,
        &[
            (PROJECT, "synthetic-project"),
            ("OPENAI_API_KEY", "synthetic-openai"),
            ("COGNIGRAPH_JUDGE_MODEL", "judge"),
        ],
    );
    let judge = settings
        .judge_spec(settings.judge_model.as_ref(), "judge")
        .unwrap()
        .unwrap();
    assert_eq!(judge.kind, ProviderKind::OpenAi);
    assert!(judge.vertex.is_none());
}
