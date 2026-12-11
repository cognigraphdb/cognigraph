//! The embedding endpoint settings are checked with the rest of the
//! configuration, so a wrong one stops the start with its name.

use cognigraph_core::settings::Settings;

use super::Config;

fn refused(pairs: &[(&str, &str)]) -> Vec<String> {
    match Config::from_settings(Settings::from_pairs(pairs)) {
        Ok(_) => Vec::new(),
        Err(error) => error.0.into_iter().map(|e| e.name).collect(),
    }
}

#[test]
fn a_sidecar_endpoint_without_a_key_is_accepted() {
    let config = Config::from_settings(Settings::from_pairs(&[
        ("COGNIGRAPH_EMBEDDING_PROVIDER", "openai"),
        ("COGNIGRAPH_EMBEDDING_BASE_URL", "http://127.0.0.1:8081/v1"),
        ("OPENAI_API_KEY", "main-key"),
    ]))
    .unwrap_or_else(|_| panic!("refused"));
    let endpoint = config.openai_embedding.unwrap();
    assert_eq!(endpoint.api_key, "");
    assert_eq!(
        endpoint.base_url.as_deref(),
        Some("http://127.0.0.1:8081/v1")
    );
}

#[test]
fn openai_without_a_key_is_refused_at_start() {
    assert_eq!(
        refused(&[("COGNIGRAPH_EMBEDDING_PROVIDER", "openai")]),
        ["OPENAI_API_KEY"]
    );
}

#[test]
fn a_malformed_endpoint_or_one_for_another_provider_is_refused() {
    assert_eq!(
        refused(&[
            ("COGNIGRAPH_EMBEDDING_PROVIDER", "openai"),
            ("COGNIGRAPH_EMBEDDING_BASE_URL", "embed.local:8081"),
        ]),
        ["COGNIGRAPH_EMBEDDING_BASE_URL"]
    );
    assert_eq!(
        refused(&[
            ("COGNIGRAPH_EMBEDDING_PROVIDER", "gemini"),
            ("GEMINI_API_KEY", "k"),
            ("COGNIGRAPH_EMBEDDING_API_KEY", "embedding-key"),
        ]),
        ["COGNIGRAPH_EMBEDDING_API_KEY"]
    );
}

#[test]
fn the_names_are_known_server_settings() {
    for name in [
        "COGNIGRAPH_EMBEDDING_BASE_URL",
        "COGNIGRAPH_EMBEDDING_API_KEY",
    ] {
        assert!(super::names::SERVER.contains(&name), "{name}");
    }
}

#[test]
fn a_malformed_openai_base_url_is_refused_whatever_the_provider() {
    for value in [
        "https://api.example.test/v1?key=x",
        "https://api.example.test/v1#part",
        "api.example.test/v1",
        "/v1",
        "ftp://api.example.test/v1",
    ] {
        for provider in [
            ("COGNIGRAPH_EMBEDDING_PROVIDER", "none"),
            ("COGNIGRAPH_EMBEDDING_PROVIDER", "openai"),
        ] {
            assert_eq!(
                refused(&[
                    provider,
                    ("OPENAI_API_KEY", "k"),
                    ("OPENAI_BASE_URL", value)
                ]),
                ["OPENAI_BASE_URL"],
                "{value} with {provider:?}"
            );
        }
    }
}

#[test]
fn the_openai_base_url_is_normalised_where_embeddings_use_it() {
    let config = Config::from_settings(Settings::from_pairs(&[
        ("COGNIGRAPH_EMBEDDING_PROVIDER", "openai"),
        ("OPENAI_API_KEY", "k"),
        (
            "OPENAI_BASE_URL",
            "  https://gateway.example.test/openai/v1/  ",
        ),
    ]))
    .unwrap_or_else(|_| panic!("refused"));
    assert_eq!(
        config.openai_base_url.as_deref(),
        Some("https://gateway.example.test/openai/v1")
    );
    assert_eq!(
        config.openai_embedding.unwrap().base_url.as_deref(),
        Some("https://gateway.example.test/openai/v1")
    );
}
