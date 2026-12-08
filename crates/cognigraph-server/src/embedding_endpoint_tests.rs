//! Where the `openai` embedding provider sends its requests, and with which
//! key. Without the embedding settings nothing changes; a separate endpoint
//! never receives the completion key.

use super::*;

fn resolve(
    provider: EmbeddingProvider,
    embedding_base: Option<&str>,
    embedding_key: Option<&str>,
    openai_base: Option<&str>,
    openai_key: Option<&str>,
) -> Result<Option<OpenAiEmbeddingEndpoint>, (String, String)> {
    openai_embedding_endpoint(&EndpointSettings {
        provider,
        embedding_base_url: embedding_base,
        embedding_api_key: embedding_key,
        openai_base_url: openai_base,
        openai_api_key: openai_key,
    })
    .map_err(|error| (error.name, error.problem))
}

#[test]
fn without_the_embedding_settings_openai_behaves_as_before() {
    let endpoint = resolve(
        EmbeddingProvider::OpenAi,
        None,
        None,
        None,
        Some("main-key"),
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        endpoint,
        OpenAiEmbeddingEndpoint {
            api_key: "main-key".into(),
            base_url: None,
            separate: false,
        }
    );
    let endpoint = resolve(
        EmbeddingProvider::OpenAi,
        None,
        None,
        Some("https://proxy.example/v1"),
        Some("k"),
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        endpoint.base_url.as_deref(),
        Some("https://proxy.example/v1")
    );
}

#[test]
fn openai_without_any_key_or_endpoint_is_refused_naming_both_ways_out() {
    let (name, problem) = resolve(EmbeddingProvider::OpenAi, None, None, None, None).unwrap_err();
    assert_eq!(name, "OPENAI_API_KEY");
    assert!(
        problem.contains("COGNIGRAPH_EMBEDDING_API_KEY"),
        "{problem}"
    );
    assert!(
        problem.contains("COGNIGRAPH_EMBEDDING_BASE_URL"),
        "{problem}"
    );
}

#[test]
fn a_separate_endpoint_never_receives_the_completion_key() {
    let endpoint = resolve(
        EmbeddingProvider::OpenAi,
        Some("http://127.0.0.1:8081/v1/"),
        None,
        Some("https://api.openai.com/v1"),
        Some("main-key"),
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        endpoint,
        OpenAiEmbeddingEndpoint {
            api_key: String::new(),
            base_url: Some("http://127.0.0.1:8081/v1".into()),
            separate: true,
        }
    );
    let endpoint = resolve(
        EmbeddingProvider::OpenAi,
        Some("https://embed.example/v1"),
        Some("embedding-key"),
        None,
        Some("main-key"),
    )
    .unwrap()
    .unwrap();
    assert_eq!(endpoint.api_key, "embedding-key");
}

#[test]
fn a_dedicated_key_alone_goes_to_the_openai_base() {
    let endpoint = resolve(
        EmbeddingProvider::OpenAi,
        None,
        Some("embedding-key"),
        Some("https://proxy.example/v1"),
        Some("main-key"),
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        endpoint,
        OpenAiEmbeddingEndpoint {
            api_key: "embedding-key".into(),
            base_url: Some("https://proxy.example/v1".into()),
            separate: false,
        }
    );
}

#[test]
fn a_malformed_endpoint_is_refused() {
    for base in [
        "embed.local:8081",
        "ftp://host/v1",
        "http://host/v1?x=1",
        "http://host/v1#part",
        "http://",
        " ",
    ] {
        let (name, _) =
            resolve(EmbeddingProvider::OpenAi, Some(base), None, None, None).unwrap_err();
        assert_eq!(name, "COGNIGRAPH_EMBEDDING_BASE_URL", "{base}");
    }
}

#[test]
fn the_embedding_settings_are_refused_where_gemini_or_ollama_would_ignore_them() {
    for provider in [EmbeddingProvider::Gemini, EmbeddingProvider::Ollama] {
        assert_eq!(
            resolve(provider, None, None, None, Some("k")).unwrap(),
            None
        );
        let (name, _) =
            resolve(provider, Some("http://127.0.0.1:8081/v1"), None, None, None).unwrap_err();
        assert_eq!(name, "COGNIGRAPH_EMBEDDING_BASE_URL");
        let (name, _) = resolve(provider, None, Some("embedding-key"), None, None).unwrap_err();
        assert_eq!(name, "COGNIGRAPH_EMBEDDING_API_KEY");
    }
}

#[test]
fn with_embeddings_off_the_settings_are_accepted_but_still_checked() {
    assert_eq!(
        resolve(
            EmbeddingProvider::None,
            Some("http://127.0.0.1:8081/v1"),
            Some("embedding-key"),
            None,
            None,
        )
        .unwrap(),
        None
    );
    let (name, _) = resolve(
        EmbeddingProvider::None,
        Some("embed.local:8081"),
        None,
        None,
        None,
    )
    .unwrap_err();
    assert_eq!(name, "COGNIGRAPH_EMBEDDING_BASE_URL");
}
