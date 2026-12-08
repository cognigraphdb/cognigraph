//! Which total request timeout the client uses: the flag wins over
//! `COGNIGRAPH_CLI_TIMEOUT_SECS`, 0 or nothing means no limit, and a value
//! that is not a whole number of seconds is an error.

use super::*;
use std::time::Duration;

#[test]
fn without_a_flag_or_variable_there_is_no_total_timeout() {
    assert_eq!(request_timeout(None, None), Ok(None));
}

#[test]
fn the_flag_sets_the_total_timeout() {
    assert_eq!(
        request_timeout(Some(45), None),
        Ok(Some(Duration::from_secs(45)))
    );
}

#[test]
fn the_variable_sets_the_total_timeout() {
    assert_eq!(
        request_timeout(None, Some("7")),
        Ok(Some(Duration::from_secs(7)))
    );
    assert_eq!(
        request_timeout(None, Some(" 7 ")),
        Ok(Some(Duration::from_secs(7)))
    );
}

#[test]
fn the_flag_wins_over_the_variable() {
    assert_eq!(
        request_timeout(Some(3), Some("7")),
        Ok(Some(Duration::from_secs(3)))
    );
    assert_eq!(request_timeout(Some(0), Some("7")), Ok(None));
    assert_eq!(
        request_timeout(Some(3), Some("soon")),
        Ok(Some(Duration::from_secs(3)))
    );
}

#[test]
fn zero_means_no_total_timeout() {
    assert_eq!(request_timeout(Some(0), None), Ok(None));
    assert_eq!(request_timeout(None, Some("0")), Ok(None));
}

#[test]
fn an_empty_variable_is_ignored() {
    assert_eq!(request_timeout(None, Some("")), Ok(None));
}

#[test]
fn an_unreadable_variable_is_an_error() {
    for value in ["soon", "-1", "1.5"] {
        let error = request_timeout(None, Some(value)).unwrap_err();
        assert!(
            error.contains("COGNIGRAPH_CLI_TIMEOUT_SECS"),
            "{value}: {error}"
        );
        assert!(error.contains(value), "{value}: {error}");
    }
}

#[test]
fn every_client_has_a_connect_timeout() {
    assert_eq!(CONNECT_TIMEOUT, Duration::from_secs(10));
    for total in [None, Some(Duration::from_secs(5))] {
        let settings = format!("{:?}", http_client_builder(total));
        assert!(settings.contains("connect_timeout: 10s"), "{settings}");
    }
}
