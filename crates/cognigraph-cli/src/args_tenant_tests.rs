//! Tenant subcommands.

use super::{Command, parse};

fn parse_args(args: &[&str]) -> Result<Command, String> {
    parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        .map(|invocation| invocation.command)
}

#[test]
fn tenant_create_attaches_existing_store_files_only_with_adopt() {
    assert_eq!(
        parse_args(&["tenant", "create", "acme"]).unwrap(),
        Command::TenantCreate {
            name: "acme".into(),
            adopt: false,
        }
    );
    assert_eq!(
        parse_args(&["tenant", "create", "acme", "--adopt"]).unwrap(),
        Command::TenantCreate {
            name: "acme".into(),
            adopt: true,
        }
    );
}

#[test]
fn tenant_create_refuses_unknown_trailing_arguments() {
    assert!(parse_args(&["tenant", "create", "acme", "--adopted"]).is_err());
    assert!(parse_args(&["tenant", "create", "acme", "--adopt", "--adopt"]).is_err());
    assert!(parse_args(&["tenant", "create", "--adopt"]).is_err());
}
