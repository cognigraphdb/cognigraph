//! A `COGNIGRAPH_*` variable that no CogniGraph program reads stops the
//! start and names the nearest one that exists.

use std::path::{Path, PathBuf};

use super::{
    CLI, CONTAINER, KNOWN_PREFIXES, SERVER, SERVER_ENTERPRISE, TOOLING, edit_distance, nearest,
    unknown,
};

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|name| (*name).to_owned()).collect()
}

fn refused(list: &[&str]) -> Vec<(String, String)> {
    unknown(&names(list))
        .into_iter()
        .map(|error| (error.name, error.problem))
        .collect()
}

#[test]
fn a_misspelt_name_is_refused_and_the_nearest_setting_is_named() {
    for (written, meant) in [
        ("COGNIGRAPH_AUTH_ENABLE", "COGNIGRAPH_AUTH_ENABLED"),
        (
            "COGNIGRAPH_RATELIMIT_PER_MINUTE",
            "COGNIGRAPH_RATE_LIMIT_PER_MINUTE",
        ),
        // Two letters swapped count as one slip, not two.
        ("COGNIGRAPH_AUTH_EANBLED", "COGNIGRAPH_AUTH_ENABLED"),
        ("COGNIGRAPH_NATIVE_PATHS", "COGNIGRAPH_NATIVE_PATH"),
        (
            "COGNIGRAPH_QUERY_CACHE_ENABLE",
            "COGNIGRAPH_QUERY_CACHE_ENABLED",
        ),
    ] {
        let found = refused(&[written]);
        assert_eq!(found.len(), 1, "{written}");
        assert_eq!(found[0].0, written);
        assert!(
            found[0].1.contains(&format!("did you mean {meant}?")),
            "{written}: {}",
            found[0].1
        );
        assert_eq!(nearest(written), meant);
    }
}

#[test]
fn the_wrong_case_is_refused_because_names_are_case_sensitive() {
    let found = refused(&["cognigraph_auth_enabled", "Cognigraph_Port"]);
    assert_eq!(found.len(), 2);
    assert!(found[0].1.contains("did you mean COGNIGRAPH_AUTH_ENABLED?"));
    assert!(found[1].1.contains("did you mean COGNIGRAPH_PORT?"));
}

#[test]
fn names_owned_by_the_cli_the_image_and_the_tooling_are_known() {
    let foreign = [
        "COGNIGRAPH_URL",
        "COGNIGRAPH_TOKEN",
        "COGNIGRAPH_PASSWORD",
        "COGNIGRAPH_CLI_TIMEOUT_SECS",
        "COGNIGRAPH_CONTAINER_INIT",
        "COGNIGRAPH_EDITION",
        "COGNIGRAPH_LIVE_LLM",
        "COGNIGRAPH_UI_DEV_API_PORT",
        "COGNIGRAPH_UI_DEV_ANYTHING",
    ];
    assert_eq!(refused(&foreign), []);
}

#[test]
fn every_server_setting_is_known_in_every_edition() {
    let mut all: Vec<&str> = SERVER.to_vec();
    all.extend(SERVER_ENTERPRISE);
    assert_eq!(refused(&all), []);
}

#[test]
fn variables_of_other_programs_are_not_checked() {
    let others = [
        "PATH",
        "HOME",
        "OPENAI_API_KEY",
        "OLLAMA_BASE_URL",
        "RUST_LOG",
        "COGNIGRAPHX",
        "COGNIGRAPH",
        "MY_COGNIGRAPH_PORT",
    ];
    assert_eq!(refused(&others), []);
}

#[test]
fn the_prefix_alone_is_refused() {
    let found = refused(&["COGNIGRAPH_"]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0, "COGNIGRAPH_");
}

/// A family of names is known by its members, not by its bare prefix.
#[test]
fn a_family_prefix_alone_is_refused() {
    let found = refused(&["COGNIGRAPH_UI_DEV_"]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0, "COGNIGRAPH_UI_DEV_");
}

#[test]
fn two_neighbouring_letters_swapped_are_one_edit() {
    assert_eq!(edit_distance(b"AB", b"BA"), 1);
    assert_eq!(edit_distance(b"ENABLED", b"EANBLED"), 1);
    assert_eq!(edit_distance(b"PORT", b"PROT"), 1);
    // The others are counted as usual.
    assert_eq!(edit_distance(b"", b"PORT"), 4);
    assert_eq!(edit_distance(b"PORT", b"PORTS"), 1);
    assert_eq!(edit_distance(b"PORT", b"HOST"), 2);
    assert_eq!(edit_distance(b"ABC", b"CBA"), 2);
}

#[test]
fn a_secret_pasted_as_a_name_is_not_echoed_in_the_suggestion_only_the_name() {
    // The name is the only thing reported; values never reach `unknown`.
    let found = refused(&["COGNIGRAPH_JWT_SECRT"]);
    assert_eq!(found[0].0, "COGNIGRAPH_JWT_SECRT");
    assert!(found[0].1.contains("did you mean COGNIGRAPH_JWT_SECRET?"));
}

#[test]
fn the_registry_has_no_duplicates_and_only_prefixed_names() {
    let mut all: Vec<&str> = SERVER.to_vec();
    all.extend(SERVER_ENTERPRISE);
    all.extend(CLI);
    all.extend(CONTAINER);
    all.extend(TOOLING);
    let mut sorted = all.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), all.len(), "a name is listed twice");
    for name in all.iter().chain(KNOWN_PREFIXES) {
        assert!(name.starts_with("COGNIGRAPH_"), "{name}");
        assert_eq!(name.to_ascii_uppercase(), *name, "{name}");
    }
}

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn walk(path: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(path) else {
        if path.is_file() {
            found.push(path.to_owned());
        }
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name == "target" || name == "node_modules" || name == "dist" || name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            walk(&path, found);
        } else {
            found.push(path);
        }
    }
}

/// Every whole `COGNIGRAPH_*` name in the text, without prefixes that end
/// in an underscore (`COGNIGRAPH_QUERY_CACHE_*` in prose).
fn names_in(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("COGNIGRAPH_") {
        let before = rest[..at].chars().next_back();
        let tail = &rest[at..];
        let end = tail
            .find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
            .unwrap_or(tail.len());
        let name = &tail[..end];
        let joined = before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        if !joined && !name.ends_with('_') {
            found.push(name.to_owned());
        }
        rest = &tail[end.max(1)..];
    }
    found
}

/// The registry is only as good as its coverage: every name the product's
/// programs and deployment files use must be in it, so adding a setting
/// without registering it fails here instead of at an operator's start.
#[test]
fn every_name_the_programs_and_deployment_files_use_is_registered() {
    let root = workspace();
    let mut files = Vec::new();
    for part in [
        "crates",
        "clients",
        "deploy",
        "Dockerfile",
        "docker-compose.yml",
        "Taskfile.yml",
    ] {
        walk(&root.join(part), &mut files);
    }
    let mut missing = Vec::new();
    for file in files {
        let path = file.to_string_lossy();
        // Tests spell unknown names on purpose.
        if path.ends_with("_tests.rs") || path.contains("/tests/") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        for name in names_in(&text) {
            if unknown(std::slice::from_ref(&name)).is_empty() {
                continue;
            }
            missing.push(format!("{name} in {path}"));
        }
    }
    missing.sort();
    missing.dedup();
    assert_eq!(missing, Vec::<String>::new());
}

/// And the other way round: a name nothing uses any more is not kept known.
#[test]
fn every_registered_name_is_used_somewhere() {
    let root = workspace();
    let mut files = Vec::new();
    for part in [
        "crates",
        "clients",
        "deploy",
        "scripts",
        "ui/src",
        "ui/bunfig.toml",
        "ui/package.json",
        "docs/verification",
        "Dockerfile",
        "docker-compose.yml",
        "Taskfile.yml",
    ] {
        walk(&root.join(part), &mut files);
    }
    let mut used = std::collections::BTreeSet::new();
    for file in files {
        if file.ends_with("config_names.rs") || file.ends_with("config_names_tests.rs") {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&file) {
            used.extend(names_in(&text));
        }
    }
    let mut all: Vec<&str> = SERVER.to_vec();
    all.extend(SERVER_ENTERPRISE);
    all.extend(CLI);
    all.extend(CONTAINER);
    all.extend(TOOLING);
    let unused: Vec<&str> = all
        .into_iter()
        .filter(|name| !used.contains(*name))
        .collect();
    assert_eq!(unused, Vec::<&str>::new());
}

/// Read without the `COGNIGRAPH_` prefix by the server (provider keys and
/// endpoints, `RUST_LOG`) or the container start-up (the Railway volume).
const UNPREFIXED: &[&str] = &[
    "OPENAI_API_KEY",
    "OPENAI_BASE_URL",
    "GEMINI_API_KEY",
    "GEMINI_BASE_URL",
    "OLLAMA_BASE_URL",
    "RUST_LOG",
    "RAILWAY_VOLUME_MOUNT_PATH",
];

#[test]
fn the_configuration_reference_names_every_variable_the_server_the_cli_and_the_image_read() {
    let reference =
        std::fs::read_to_string(workspace().join("docs/operations/configuration.md")).unwrap();
    let mut wanted: Vec<&str> = SERVER.to_vec();
    wanted.extend(SERVER_ENTERPRISE);
    wanted.extend(CLI);
    wanted.extend(CONTAINER);
    wanted.extend(UNPREFIXED);
    let missing: Vec<&str> = wanted
        .into_iter()
        .filter(|name| !reference.contains(&format!("`{name}`")))
        .collect();
    assert_eq!(
        missing,
        Vec::<&str>::new(),
        "not in docs/operations/configuration.md"
    );
}
