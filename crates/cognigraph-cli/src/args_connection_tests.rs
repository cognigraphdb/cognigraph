//! The global connection flags: `--timeout` sets the total time one request
//! may take, in whole seconds, with 0 meaning no limit.

use super::*;

fn parse_args(args: &[&str]) -> Result<Invocation, String> {
    parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
}

#[test]
fn the_timeout_flag_is_read_in_seconds() {
    let invocation = parse_args(&["--timeout", "120", "health"]).unwrap();
    assert_eq!(invocation.timeout_secs, Some(120));
    assert_eq!(invocation.command, Command::Health);
}

#[test]
fn the_timeout_flag_may_follow_the_command() {
    let invocation = parse_args(&["health", "--timeout", "0"]).unwrap();
    assert_eq!(invocation.timeout_secs, Some(0));
    assert_eq!(invocation.command, Command::Health);
}

#[test]
fn no_timeout_flag_leaves_the_timeout_unset() {
    assert_eq!(parse_args(&["health"]).unwrap().timeout_secs, None);
}

#[test]
fn a_timeout_that_is_not_a_whole_number_of_seconds_is_refused() {
    for value in ["soon", "-1", "1.5", ""] {
        let error = parse_args(&["--timeout", value, "health"]).unwrap_err();
        assert!(error.contains("--timeout"), "{value}: {error}");
    }
}

#[test]
fn the_timeout_flag_needs_a_value() {
    let error = parse_args(&["health", "--timeout"]).unwrap_err();
    assert_eq!(error, "--timeout requires a value");
}
