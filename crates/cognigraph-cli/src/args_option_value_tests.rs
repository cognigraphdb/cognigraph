//! An option whose value is missing must not take the next option as its
//! value: `job archive --reason --dry-run`, which a shell makes of an unquoted
//! empty variable, would archive instead of previewing.

use super::usage_tests::{samples, source_flags};
use super::{Command, parse};
use crate::store_repair::StoreCommand;

fn parse_args(args: &[&str]) -> Result<Command, String> {
    parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        .map(|invocation| invocation.command)
}

#[test]
fn offline_row_keys_are_data_even_when_spelled_like_options() {
    for key in [
        "--reason",
        "--name",
        "--url",
        "--timeout",
        "--out",
        "--output",
        "--",
        "-h",
    ] {
        let export =
            parse_args(&["store", "export-row", "db", "docs", key, "--out", "out"]).unwrap();
        let remove =
            parse_args(&["store", "remove-row", "db", "docs", key, "--output", "new"]).unwrap();
        assert!(
            matches!(export, Command::Store(StoreCommand::ExportRow {key: k, out, ..}) if k == key && out == "out")
        );
        assert!(
            matches!(remove, Command::Store(StoreCommand::RemoveRow {key: k, output, ..}) if k == key && output == "new")
        );
    }
    assert!(
        parse_args(&[
            "store",
            "export-row",
            "db",
            "docs",
            "--reason",
            "--out",
            "--dry-run"
        ])
        .is_err()
    );
    assert!(
        parse_args(&[
            "--timeout",
            "1",
            "store",
            "remove-row",
            "db",
            "docs",
            "--reason",
            "--output",
            "--name"
        ])
        .is_err()
    );
}

#[test]
fn a_missing_field_or_channel_cannot_turn_a_switch_into_data() {
    for args in [
        &["index", "ensure", "users", "--non-unique"][..],
        &["index", "ensure", "users", "--sparse"],
        &["index", "ensure", "users", "--name", "i"],
        &["index", "ensure", "--non-unique", "email"],
        &["promotion", "reconcile", "notes", "--dry-run"],
        &["promotion", "reconcile", "--dry-run", "default"],
        &["promotion", "reconcile", "notes", "--"],
        &[
            "--timeout",
            "2",
            "promotion",
            "reconcile",
            "notes",
            "--dry-run",
        ],
    ] {
        assert!(parse_args(args).is_err(), "{args:?}");
    }
}

#[test]
fn a_literal_positional_does_not_consume_the_switch_after_it() {
    for literal in ["--non-unique", "--dry-run", "--name", "--url", "--"] {
        let command =
            parse_args(&["index", "ensure", "users", "--", literal, "--non-unique"]).unwrap();
        assert!(
            matches!(command, Command::IndexEnsure {fields, unique: false, ..} if fields == [literal])
        );
        let command = parse_args(&[
            "promotion",
            "reconcile",
            "notes",
            "--",
            literal,
            "--dry-run",
        ])
        .unwrap();
        assert!(
            matches!(command, Command::PromotionReconcile {channel, dry_run: true, ..} if channel == literal)
        );
    }
    assert!(
        parse_args(&[
            "index", "ensure", "users", "--", "--name", "--name", "--sparse"
        ])
        .is_err()
    );
    assert!(
        parse_args(&[
            "index",
            "ensure",
            "users",
            "a",
            "--name",
            "--url",
            "http://localhost"
        ])
        .is_err()
    );
    assert!(parse_args(&["doc", "get", "users", "--dry-run"]).is_ok());
}

#[test]
fn existing_flag_invocations_cannot_change_actions() {
    for argv in [
        ["promotion", "reconcile", "notes", "--", "--dry-run"],
        ["index", "ensure", "users", "--", "--non-unique"],
        ["index", "ensure", "users", "--", "--sparse"],
    ] {
        assert!(parse_args(&argv).is_err(), "{argv:?}");
    }
    assert!(
        matches!(parse_args(&["--literal-args","promotion","reconcile","notes","--literal=--dry-run"]).unwrap(),Command::PromotionReconcile{dry_run:false,channel,..} if channel=="--dry-run")
    );
}

#[test]
fn literal_index_names_are_addressable_throughout() {
    assert!(
        matches!(parse_args(&["index","list","--","--url"]).unwrap(),Command::IndexList{collection} if collection=="--url")
    );
    assert!(
        matches!(parse_args(&["index","drop","--","--url","--","--token"]).unwrap(),Command::IndexDrop{collection,name} if collection=="--url" && name=="--token")
    );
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

#[test]
fn reserved_prefix_requires_an_explicit_choice_of_target() {
    for args in [
        &["index", "list", "--literal=users"][..],
        &["index", "drop", "users", "--literal=mail"],
        &["index", "ensure", "users", "--literal=mail"],
        &["promotion", "reconcile", "notes", "--literal=--dry-run"],
    ] {
        assert!(parse_args(args).is_err(), "{args:?}");
    }
    assert!(
        matches!(parse_args(&["index","drop","users","--","--literal=mail"]).unwrap(),Command::IndexDrop{name,..} if name=="--literal=mail")
    );
    assert!(
        matches!(parse_args(&["--literal-args","index","drop","users","--literal=mail"]).unwrap(),Command::IndexDrop{name,..} if name=="mail")
    );
}
