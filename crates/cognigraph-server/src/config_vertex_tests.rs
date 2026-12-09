//! Gemini on Vertex AI is checked with the rest of the configuration: a
//! combination that cannot work stops the start, naming the setting.

use cognigraph_core::settings::Settings;
use cognigraph_embeddings::vertex::{LOCATION, PROJECT};

use super::{Config, EmbeddingProvider};

fn refused(pairs: &[(&str, &str)]) -> Vec<String> {
    match Config::from_settings(Settings::from_pairs(pairs)) {
        Ok(_) => Vec::new(),
        Err(error) => error.0.into_iter().map(|e| e.name).collect(),
    }
}

fn accepted(pairs: &[(&str, &str)]) -> Config {
    Config::from_settings(Settings::from_pairs(pairs))
        .unwrap_or_else(|error| panic!("refused: {error}"))
}

#[test]
fn a_project_turns_vertex_mode_on_with_the_global_location() {
    let config = accepted(&[
        ("COGNIGRAPH_EMBEDDING_PROVIDER", "gemini"),
        (PROJECT, "synthetic-project"),
    ]);
    assert_eq!(config.embedding_provider, EmbeddingProvider::Gemini);
    let vertex = config.gemini_vertex.unwrap();
    assert_eq!(vertex.project, "synthetic-project");
    assert_eq!(vertex.location, "global");

    let config = accepted(&[(PROJECT, "synthetic-project"), (LOCATION, "us-central1")]);
    assert_eq!(config.gemini_vertex.unwrap().location, "us-central1");
    assert!(accepted(&[]).gemini_vertex.is_none());
}

#[test]
fn an_api_key_with_vertex_mode_is_refused() {
    assert_eq!(
        refused(&[
            ("COGNIGRAPH_EMBEDDING_PROVIDER", "gemini"),
            ("GEMINI_API_KEY", "synthetic-key"),
            (PROJECT, "synthetic-project"),
        ]),
        ["GEMINI_API_KEY"]
    );
    // Whatever uses Gemini: the key alone is refused with the project.
    assert_eq!(
        refused(&[
            ("GEMINI_API_KEY", "synthetic-key"),
            (PROJECT, "synthetic-project")
        ]),
        ["GEMINI_API_KEY"]
    );
}

#[test]
fn a_location_without_a_project_and_a_base_url_with_one_are_refused() {
    assert_eq!(refused(&[(LOCATION, "us-central1")]), [LOCATION]);
    assert_eq!(
        refused(&[
            (PROJECT, "synthetic-project"),
            ("GEMINI_BASE_URL", "http://127.0.0.1:1")
        ]),
        ["GEMINI_BASE_URL"]
    );
    assert_eq!(refused(&[(PROJECT, "bad/project")]), [PROJECT]);
}

#[test]
fn gemini_embeddings_need_a_key_or_a_project() {
    assert_eq!(
        refused(&[("COGNIGRAPH_EMBEDDING_PROVIDER", "gemini")]),
        ["GEMINI_API_KEY"]
    );
    accepted(&[
        ("COGNIGRAPH_EMBEDDING_PROVIDER", "gemini"),
        ("GEMINI_API_KEY", "synthetic-key"),
    ]);
}

#[test]
fn the_vertex_settings_are_known_names() {
    let names = [PROJECT.to_owned(), LOCATION.to_owned()];
    let config = Config::load(&names, |name| match name {
        PROJECT => Some("synthetic-project".into()),
        LOCATION => Some("global".into()),
        _ => None,
    });
    assert!(config.is_ok(), "{}", config.err().unwrap());
}
