//! `user password KEY` resets a password (read from COGNIGRAPH_PASSWORD or
//! stdin, never from the command line) and `user revoke-sessions KEY` ends a
//! user's sessions.

use super::{Command, USAGE, parse};

fn parse_args(args: &[&str]) -> Result<Command, String> {
    parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        .map(|invocation| invocation.command)
}

#[test]
fn a_password_reset_and_a_session_revoke_name_one_user() {
    assert_eq!(
        parse_args(&["user", "password", "vera"]).unwrap(),
        Command::UserPassword { key: "vera".into() }
    );
    assert_eq!(
        parse_args(&["user", "revoke-sessions", "123"]).unwrap(),
        Command::UserRevokeSessions { key: "123".into() }
    );
}

#[test]
fn a_password_on_the_command_line_or_a_missing_user_is_refused() {
    for args in [
        vec!["user", "password"],
        vec!["user", "password", "vera", "new-password"],
        vec!["user", "revoke-sessions"],
        vec!["user", "revoke-sessions", "a", "b"],
    ] {
        assert!(parse_args(&args).is_err(), "{args:?}");
    }
}

#[test]
fn both_commands_are_in_the_usage() {
    for usage in [USAGE, include_str!("usage-community.txt")] {
        assert!(usage.contains("user password KEY"), "{usage}");
        assert!(usage.contains("user revoke-sessions KEY"), "{usage}");
    }
}
