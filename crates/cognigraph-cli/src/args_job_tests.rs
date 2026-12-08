//! Job operator subcommands.

use super::{Command, parse};

fn parse_args(args: &[&str]) -> Result<Command, String> {
    parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        .map(|invocation| invocation.command)
}

#[test]
fn job_recover_parses_with_and_without_dry_run() {
    assert_eq!(
        parse_args(&["job", "recover"]).unwrap(),
        Command::JobRecover { dry_run: false }
    );
    assert_eq!(
        parse_args(&["job", "recover", "--dry-run"]).unwrap(),
        Command::JobRecover { dry_run: true }
    );
}

#[test]
fn job_recover_refuses_unknown_arguments() {
    assert!(parse_args(&["job", "recover", "--dryrun"]).is_err());
    assert!(parse_args(&["job", "recover", "--dry-run", "--dry-run"]).is_err());
    assert!(parse_args(&["job", "recover", "abc"]).is_err());
}

#[test]
fn job_archive_follows_a_cursor_and_leaves_the_cutoff_optional() {
    assert_eq!(
        parse_args(&["job", "archive", "--cursor", "v2.archive.abc.def"]).unwrap(),
        Command::JobArchive {
            before_ms: None,
            limit: None,
            cursor: Some("v2.archive.abc.def".into()),
            dry_run: false,
            reason: None,
        }
    );
    assert_eq!(
        parse_args(&["job", "archive", "--dry-run"]).unwrap(),
        Command::JobArchive {
            before_ms: None,
            limit: None,
            cursor: None,
            dry_run: true,
            reason: None,
        }
    );
}

#[test]
fn job_archive_refuses_a_repeated_or_empty_cursor() {
    assert!(parse_args(&["job", "archive", "--cursor"]).is_err());
    assert!(parse_args(&["job", "archive", "--cursor", ""]).is_err());
    assert!(parse_args(&["job", "archive", "--cursor", "a", "--cursor", "b"]).is_err());
}
