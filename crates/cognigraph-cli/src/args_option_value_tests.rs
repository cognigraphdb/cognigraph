//! An option whose value is missing must not take the next option as its
//! value: `job archive --reason --dry-run`, which a shell makes of an unquoted
//! empty variable, would archive instead of previewing.

use super::usage_tests::{samples, source_flags};
use super::{Command, parse};

fn parse_args(args: &[&str]) -> Result<Command, String> {
    parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        .map(|invocation| invocation.command)
}

fn archive(args: &[&str]) -> (bool, Option<String>) {
    let words: Vec<&str> = ["job", "archive"].iter().chain(args).copied().collect();
    match parse_args(&words) {
        Ok(Command::JobArchive {
            dry_run, reason, ..
        }) => (dry_run, reason),
        other => panic!("{words:?}: {other:?}"),
    }
}

#[test]
fn a_missing_archive_reason_does_not_take_the_preview_switch() {
    for words in [
        &["job", "archive", "--reason", "--dry-run"][..],
        &["job", "archive", "--cursor", "--dry-run"],
        &["job", "archive", "--limit", "5", "--reason", "--dry-run"],
        &["job", "archive", "--reason", "--help"],
        &["job", "archive", "--reason", "-h"],
        &["job", "archive", "--token", "--dry-run"],
        &["job", "archive", "--dry-run", "--reason"],
    ] {
        let error = parse_args(words).expect_err(&format!("{words:?}"));
        assert!(error.contains("requires a value"), "{words:?}: {error}");
    }
    let error = parse_args(&["job", "archive", "--reason", "--dry-run"]).unwrap_err();
    assert!(
        error.contains("--reason") && error.contains("`--dry-run`"),
        "{error}"
    );
}

#[test]
fn a_real_reason_keeps_the_preview_in_either_order() {
    for reason in [
        "retention policy",
        "",
        "-",
        "--",
        "-- cleanup",
        "dry-run",
        "--dry-run was reviewed first",
        "--unknown",
    ] {
        let expected = (true, Some(reason.to_string()));
        assert_eq!(archive(&["--reason", reason, "--dry-run"]), expected);
        assert_eq!(archive(&["--dry-run", "--reason", reason]), expected);
        assert!(!archive(&["--reason", reason]).0, "{reason:?}");
    }
}

/// The same for every command: wherever a sample gives an option a value, no
/// option of the parser is accepted in the value's place.
#[test]
fn no_option_is_taken_as_the_value_of_another() {
    let options = source_flags();
    assert!(options.contains("--dry-run") && options.len() > 40);
    let mut taken = Vec::new();
    let mut checked = 0;
    for (path, words) in samples() {
        for at in path..words.len().saturating_sub(1) {
            if !words[at].starts_with("--") || words[at + 1].starts_with("--") {
                continue;
            }
            for option in &options {
                let mut broken = words.clone();
                broken[at + 1] = option.clone();
                checked += 1;
                if parse(&broken).is_ok() {
                    taken.push(broken.join(" "));
                }
            }
        }
    }
    assert!(checked > 3000, "{checked}");
    assert!(
        taken.is_empty(),
        "{} of {checked}, such as {:#?}",
        taken.len(),
        taken
            .iter()
            .filter(|line| line.contains("--dry-run") || line.contains("--non-unique"))
            .take(40)
            .collect::<Vec<_>>()
    );
}
