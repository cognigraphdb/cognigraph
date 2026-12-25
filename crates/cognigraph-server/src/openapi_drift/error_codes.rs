//! Every `code` the server answers is documented, and no other.

use std::collections::BTreeSet;

use serde_json::Value;

/// The files that name codes, each up to its tests.
const SOURCES: [&str; 5] = [
    include_str!("../../../cognigraph-core/src/error_code.rs"),
    include_str!("../spa.rs"),
    include_str!("../hardening.rs"),
    include_str!("../panic_boundary.rs"),
    include_str!("../routes/auth.rs"),
];

fn is_code(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

/// `=> "a_code"` in the core list, `"code": "a_code"` in an answer.
fn answered() -> BTreeSet<String> {
    let mut codes = BTreeSet::new();
    for source in SOURCES {
        let source = source.split("#[cfg(test)]").next().unwrap();
        for before in ["=> \"", "\"code\": \""] {
            for rest in source.split(before).skip(1) {
                let word = rest.split('"').next().unwrap();
                if is_code(word) {
                    codes.insert(word.to_string());
                }
            }
        }
    }
    codes
}

#[test]
fn the_specification_and_the_reference_list_every_error_code() {
    let answered = answered();
    for known in ["document_not_found", "rate_limited", "unknown_route"] {
        assert!(
            answered.contains(known),
            "{known} not found in {answered:?}"
        );
    }

    let spec: Value = serde_json::from_str(super::SPEC).unwrap();
    let code = &spec["components"]["schemas"]["Error"]["properties"]["code"];
    let specified: BTreeSet<String> = serde_json::from_value(code["enum"].clone()).unwrap();
    assert_eq!(specified, answered, "openapi.yaml");

    let reference = include_str!("../../../../docs/reference/http-api.md");
    let section = reference.split("### Errors\n").nth(1).unwrap();
    let table = section.split("\n### ").next().unwrap();
    let listed: BTreeSet<String> = table
        .lines()
        .filter_map(|line| line.strip_prefix("| `")?.split('`').next())
        .map(str::to_string)
        .collect();
    assert_eq!(listed, answered, "docs/reference/http-api.md");
}
