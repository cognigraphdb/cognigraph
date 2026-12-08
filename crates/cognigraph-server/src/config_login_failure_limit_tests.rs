//! `COGNIGRAPH_LOGIN_FAILURE_LIMIT`: failed sign-ins of one account from
//! one address before the next attempt is refused; 0 switches it off.

use cognigraph_core::settings::Settings;

use super::Config;

fn read(value: &str) -> Result<usize, Vec<String>> {
    Config::from_settings(Settings::from_pairs(&[(
        "COGNIGRAPH_LOGIN_FAILURE_LIMIT",
        value,
    )]))
    .map(|config| config.login_failure_limit)
    .map_err(|error| error.0.into_iter().map(|e| e.name).collect())
}

#[test]
fn unset_the_limit_is_five() {
    let config = Config::from_settings(Settings::from_pairs(&[])).unwrap();
    assert_eq!(config.login_failure_limit, 5);
    assert_eq!(
        config.login_failure_limit,
        crate::login_throttle::PER_ACCOUNT_AND_SOURCE
    );
}

#[test]
fn zero_and_any_whole_number_are_accepted() {
    for (value, limit) in [("0", 0), ("1", 1), ("50", 50)] {
        assert_eq!(read(value), Ok(limit), "{value}");
    }
}

#[test]
fn anything_else_is_refused() {
    for value in ["-1", "five", "2.5"] {
        assert_eq!(
            read(value),
            Err(vec!["COGNIGRAPH_LOGIN_FAILURE_LIMIT".to_owned()]),
            "{value}"
        );
    }
}

#[test]
fn the_name_is_a_known_server_setting() {
    assert!(super::names::SERVER.contains(&"COGNIGRAPH_LOGIN_FAILURE_LIMIT"));
}
