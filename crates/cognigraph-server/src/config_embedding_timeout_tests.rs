//! `COGNIGRAPH_EMBEDDING_TIMEOUT_SECS`: how long one embedding request may
//! take, from 1 second to 1 hour.

use cognigraph_core::settings::Settings;

use super::Config;

fn read(value: &str) -> Result<u64, Vec<String>> {
    Config::from_settings(Settings::from_pairs(&[(
        "COGNIGRAPH_EMBEDDING_TIMEOUT_SECS",
        value,
    )]))
    .map(|config| config.embedding_timeout_secs)
    .map_err(|error| error.0.into_iter().map(|e| e.name).collect())
}

#[test]
fn unset_the_timeout_is_the_providers_default_of_two_minutes() {
    let config = Config::from_settings(Settings::from_pairs(&[])).unwrap();
    assert_eq!(config.embedding_timeout_secs, 120);
    assert_eq!(
        config.embedding_timeout_secs,
        cognigraph_embeddings::DEFAULT_REQUEST_TIMEOUT.as_secs()
    );
}

#[test]
fn a_timeout_from_one_second_to_one_hour_is_accepted() {
    for (value, secs) in [("1", 1), ("600", 600), ("3600", 3600)] {
        assert_eq!(read(value), Ok(secs), "{value}");
    }
}

#[test]
fn a_timeout_outside_the_range_or_not_in_plain_seconds_is_refused() {
    for value in ["0", "3601", "18446744073709551616", "5m", "-1", "1.5"] {
        assert_eq!(
            read(value),
            Err(vec!["COGNIGRAPH_EMBEDDING_TIMEOUT_SECS".to_owned()]),
            "{value}"
        );
    }
}

#[test]
fn the_name_is_a_known_server_setting() {
    assert!(super::names::SERVER.contains(&"COGNIGRAPH_EMBEDDING_TIMEOUT_SECS"));
}
