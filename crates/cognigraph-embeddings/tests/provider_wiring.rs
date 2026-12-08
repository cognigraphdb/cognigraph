//! Every embedding provider this crate ships is one the server can be
//! configured to use, names its model for the embedding cache, and is
//! compiled in every build. Read from the sources, so a provider added
//! without wiring fails here.

use std::path::Path;

fn crate_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// (provider type, the body of its `impl EmbeddingProvider` block).
fn providers() -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut files: Vec<_> = std::fs::read_dir(crate_dir().join("src"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .collect();
    files.sort();
    for file in files {
        let source = std::fs::read_to_string(&file).unwrap();
        let mut rest = source.as_str();
        while let Some(at) = rest.find("impl EmbeddingProvider for ") {
            rest = &rest[at + "impl EmbeddingProvider for ".len()..];
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            let body = rest.split("\n}\n").next().unwrap_or_default().to_string();
            found.push((name, body));
        }
    }
    found
}

#[test]
fn every_provider_is_constructed_by_the_server() {
    let server =
        std::fs::read_to_string(crate_dir().join("../cognigraph-server/src/main.rs")).unwrap();
    let providers = providers();
    assert!(providers.len() >= 3, "{providers:?}");
    let unwired: Vec<_> = providers
        .iter()
        .map(|(name, _)| name)
        .filter(|name| !server.contains(&format!("{name}::new(")))
        .collect();
    assert!(
        unwired.is_empty(),
        "providers the server never builds: {unwired:?}"
    );
}

#[test]
fn every_provider_names_its_model_for_the_cache() {
    let unnamed: Vec<_> = providers()
        .into_iter()
        .filter(|(_, body)| !body.contains("fn model_name"))
        .map(|(name, _)| name)
        .collect();
    assert!(
        unnamed.is_empty(),
        "providers caching under \"default\": {unnamed:?}"
    );
}

#[test]
fn no_provider_or_client_is_behind_a_feature() {
    let lib = std::fs::read_to_string(crate_dir().join("src/lib.rs")).unwrap();
    let manifest = std::fs::read_to_string(crate_dir().join("Cargo.toml")).unwrap();
    assert!(
        !lib.contains("feature ="),
        "lib.rs gates modules on features"
    );
    assert!(
        !manifest.contains("[features]"),
        "Cargo.toml declares features"
    );
}
