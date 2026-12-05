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
