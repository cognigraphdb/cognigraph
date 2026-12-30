//! Operator documents must name the derivative files and the schema version
//! the store actually writes. Both are read from the sources, so a rename or
//! a schema bump fails here until the documents follow.

use std::path::PathBuf;

fn read(relative: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The derivative suffixes the lifecycle code recognises next to a database.
fn derivative_suffixes() -> Vec<&'static str> {
    let lifecycle = read("crates/cognigraph-native/src/memory/lifecycle.rs");
    let suffixes = [".vectors", ".vectors.tmp", ".tantivy", ".tantivy.tmp"];
    assert!(lifecycle.contains(r#"".vectors" | ".vectors.tmp" => VECTORS"#));
    assert!(lifecycle.contains(r#"const TANTIVY: &str = "tantivy";"#));
    assert!(lifecycle.contains(r#"".tantivy.tmp" => TANTIVY_COPY"#));
    suffixes.to_vec()
}

fn schema_version() -> u32 {
    let storage = read("crates/cognigraph-native/src/storage.rs");
    let line = storage
        .lines()
        .find_map(|line| line.strip_prefix("pub(crate) const SCHEMA_VERSION: u32 = "))
        .expect("SCHEMA_VERSION constant");
    line.trim_end_matches(';')
        .parse()
        .expect("numeric schema version")
}

/// `schema-N` or `schema N` with a digit, as prose states a version.
fn states_a_schema_version(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    for (at, _) in text.match_indices("schema") {
        let rest = &bytes[at + 6..];
        if rest.len() >= 2 && (rest[0] == b'-' || rest[0] == b' ') && rest[1].is_ascii_digit() {
            return Some(text[at..at + 8].to_string());
        }
    }
    None
}

#[test]
fn operator_documents_name_the_real_derivative_files() {
    for document in [
        "docs/operations/recovery.md",
        "deploy/helm/cognigraph/README.md",
        "docs/operations/authentication.md",
    ] {
        let text = read(document);
        for suffix in derivative_suffixes() {
            assert!(
                text.contains(&format!("`{suffix}`")),
                "{document} does not name `{suffix}`"
            );
        }
        assert!(
            !text.contains(".sidecar`"),
            "{document} names a `.sidecar` file, which no build writes"
        );
    }
}

#[test]
fn storage_guide_describes_the_current_schema_and_its_upgrade() {
    let version = schema_version();
    let guide = read("docs/architecture/native-storage.md");
    assert!(guide.contains(&format!("## redb schema (version {version})")));
    assert!(
        guide.contains(&format!("schema marker to {version}")),
        "upgrade text names another version"
    );
    assert!(guide.contains(&format!(
        "A schema-{version} store with missing or malformed"
    )));
    assert!(
        !guide.contains("immutable database identity"),
        "the identity is re-stamped by an upgrade"
    );
}

#[test]
fn authentication_guide_links_the_upgrade_instead_of_restating_a_version() {
    let guide = read("docs/operations/authentication.md");
    assert_eq!(states_a_schema_version(&guide), None);
    assert!(guide.contains("../architecture/native-storage.md#schema-upgrade-and-rollback"));
}
