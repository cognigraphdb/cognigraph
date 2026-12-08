//! The allowed origins are read with the rest of the configuration, so a
//! wrong one stops the start with its name.

use cognigraph_core::settings::Settings;

use super::Config;
use crate::cors::CorsOrigins;

fn read(pairs: &[(&str, &str)]) -> Result<Config, Vec<String>> {
    Config::from_settings(Settings::from_pairs(pairs))
        .map_err(|error| error.0.into_iter().map(|e| e.name).collect())
}

#[test]
fn without_the_setting_only_the_same_origin_is_allowed() {
    let config = read(&[]).unwrap_or_else(|names| panic!("refused {names:?}"));
    assert_eq!(config.cors_allowed_origins, CorsOrigins::SameOrigin);
}

#[test]
fn the_listed_origins_are_read() {
    let config = read(&[(
        "COGNIGRAPH_CORS_ALLOWED_ORIGINS",
        "http://localhost:3000, https://app.example.com",
    )])
    .unwrap_or_else(|names| panic!("refused {names:?}"));
    assert_eq!(
        config.cors_allowed_origins,
        CorsOrigins::List(vec![
            "http://localhost:3000".into(),
            "https://app.example.com".into()
        ])
    );
}

#[test]
fn a_malformed_origin_stops_the_start_naming_the_setting() {
    let refused = read(&[("COGNIGRAPH_CORS_ALLOWED_ORIGINS", "app.example.com")])
        .err()
        .unwrap_or_default();
    assert_eq!(refused, ["COGNIGRAPH_CORS_ALLOWED_ORIGINS"]);
}

#[test]
fn the_name_is_a_known_server_setting() {
    assert!(super::names::SERVER.contains(&"COGNIGRAPH_CORS_ALLOWED_ORIGINS"));
}
