//! A query vector depends on the model and on how the provider marks a
//! query. The query identity names both, so a cache of query vectors keyed
//! on it never answers one configuration with another's vectors. Without a
//! hint it is the model name, which keeps the keys a cache already holds.

use crate::EmbeddingProvider;
use crate::gemini::GeminiProvider;
use crate::ollama::OllamaProvider;
use crate::openai::OpenAiProvider;

const QWEN3: &str = "Qwen/Qwen3-Embedding-8B";

fn openai(model: &str, hints: bool) -> OpenAiProvider {
    OpenAiProvider::new(String::new(), None, Some(model.into()))
        .unwrap()
        .with_input_hints(hints)
}

fn ollama(model: &str, hints: bool) -> OllamaProvider {
    OllamaProvider::new(None, Some(model.into()))
        .unwrap()
        .with_input_hints(hints)
}

fn gemini(model: &str, hints: bool) -> GeminiProvider {
    GeminiProvider::new("synthetic-test-key".into(), None, Some(model.into()), None)
        .unwrap()
        .with_input_hints(hints)
}

#[test]
fn without_hints_the_identity_is_the_model_name() {
    let providers: [Box<dyn EmbeddingProvider>; 4] = [
        Box::new(openai(QWEN3, false)),
        Box::new(ollama("qwen3-embedding:8b", false)),
        Box::new(gemini("gemini-embedding-2", false)),
        Box::new(gemini("gemini-embedding-001", false)),
    ];
    for provider in providers {
        assert_eq!(provider.query_identity(), provider.model_name());
    }
}

#[test]
fn a_query_hint_changes_the_identity_of_the_same_model() {
    let pairs: [(Box<dyn EmbeddingProvider>, Box<dyn EmbeddingProvider>); 4] = [
        (
            Box::new(openai(QWEN3, false)),
            Box::new(openai(QWEN3, true)),
        ),
        (
            Box::new(ollama("qwen3-embedding:8b", false)),
            Box::new(ollama("qwen3-embedding:8b", true)),
        ),
        (
            Box::new(gemini("gemini-embedding-2", false)),
            Box::new(gemini("gemini-embedding-2", true)),
        ),
        (
            Box::new(gemini("gemini-embedding-001", false)),
            Box::new(gemini("gemini-embedding-001", true)),
        ),
    ];
    for (off, on) in pairs {
        assert_eq!(off.model_name(), on.model_name());
        assert_ne!(
            off.query_identity(),
            on.query_identity(),
            "{}",
            on.model_name()
        );
        assert!(
            on.query_identity().starts_with(on.model_name()),
            "{}",
            on.query_identity()
        );
    }
}

#[test]
fn the_two_gemini_hint_mechanisms_have_their_own_identities() {
    let prefixed = gemini("gemini-embedding-2", true).query_identity();
    let task = gemini("gemini-embedding-001", true).query_identity();
    assert_ne!(
        prefixed.trim_start_matches("gemini-embedding-2"),
        task.trim_start_matches("gemini-embedding-001")
    );
}

#[test]
fn a_hint_a_model_does_not_use_leaves_the_identity_alone() {
    // Input hints are on, but this model gets its text unchanged.
    for provider in [
        openai("text-embedding-3-small", true),
        openai("nomic-embed-text", true),
    ] {
        assert_eq!(provider.query_identity(), provider.model_name());
    }
    let provider = ollama("nomic-embed-text", true);
    assert_eq!(provider.query_identity(), provider.model_name());
}
