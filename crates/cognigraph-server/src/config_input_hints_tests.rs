//! `COGNIGRAPH_EMBEDDING_INPUT_HINTS`: whether the embedding provider marks
//! queries and documents the way its model expects. Off unless set, because
//! vectors stored without hints do not match queries embedded with them.

use cognigraph_core::settings::Settings;

use super::Config;

fn read(value: &str) -> Result<bool, Vec<String>> {
    Config::from_settings(Settings::from_pairs(&[(
        "COGNIGRAPH_EMBEDDING_INPUT_HINTS",
        value,
    )]))
    .map(|config| config.embedding_input_hints)
    .map_err(|error| error.0.into_iter().map(|e| e.name).collect())
}

#[test]
fn hints_are_off_unless_set() {
    let config = Config::from_settings(Settings::from_pairs(&[])).unwrap();
    assert!(!config.embedding_input_hints);
}

#[test]
fn true_and_false_are_read() {
    assert_eq!(read("true"), Ok(true));
    assert_eq!(read("false"), Ok(false));
}

#[test]
fn another_value_is_refused() {
    assert_eq!(
        read("query"),
        Err(vec!["COGNIGRAPH_EMBEDDING_INPUT_HINTS".to_owned()])
    );
}

#[test]
fn the_name_is_a_known_server_setting() {
    assert!(super::names::SERVER.contains(&"COGNIGRAPH_EMBEDDING_INPUT_HINTS"));
}
