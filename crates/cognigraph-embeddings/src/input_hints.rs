//! How a model is told that a text is a search query or a stored document,
//! for the models trained to embed the two differently. Used only when a
//! provider's input hints are on.

/// `gemini-embedding-2` takes the task as a text prefix; it refuses the
/// `taskType` field that earlier Gemini models read.
pub(crate) const GEMINI_2_QUERY: &str = "task: search result | query: ";
pub(crate) const GEMINI_2_DOCUMENT: &str = "title: none | text: ";

/// Earlier Gemini embedding models read a task type.
pub(crate) const GEMINI_QUERY_TASK: &str = "RETRIEVAL_QUERY";
pub(crate) const GEMINI_DOCUMENT_TASK: &str = "RETRIEVAL_DOCUMENT";

/// Qwen3 embeddings instruct the query only; documents go in as they are.
pub(crate) const QWEN3_QUERY: &str =
    "Instruct: Given a web search query, retrieve relevant passages that answer the query\nQuery:";

pub(crate) fn is_gemini_2(model: &str) -> bool {
    model
        .trim_start_matches("models/")
        .starts_with("gemini-embedding-2")
}

/// Ollama names the model `qwen3-embedding:8b`; an OpenAI-compatible server
/// uses the Hugging Face name, `Qwen/Qwen3-Embedding-8B`.
pub(crate) fn is_qwen3(model: &str) -> bool {
    model.to_ascii_lowercase().contains("qwen3-embedding")
}

pub(crate) fn prefixed(prefix: &str, texts: &[&str]) -> Vec<String> {
    texts.iter().map(|text| format!("{prefix}{text}")).collect()
}
