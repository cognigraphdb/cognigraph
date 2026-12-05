//! `embed COLLECTION FILE [flags]`: request bounds in bytes and items, and
//! the line to start from, each optional, once, and within its range.

use super::{Command, parse};
use crate::embed::Options;

fn parse_args(args: &[&str]) -> Result<Command, String> {
    parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        .map(|invocation| invocation.command)
}

fn options() -> Options {
    Options {
        collection: "notes".into(),
        file: "c.jsonl".into(),
        text_field: None,
        batch_size: None,
        request_bytes: None,
        request_items: None,
        start_line: None,
    }
}

#[test]
fn every_flag_is_optional_and_parsed() {
    assert_eq!(
        parse_args(&["embed", "notes", "c.jsonl"]).unwrap(),
        Command::Embed(options())
    );
    assert_eq!(
        parse_args(&[
            "embed",
            "notes",
            "c.jsonl",
            "--start-line",
            "7",
            "--request-bytes",
            "2097152",
            "--request-items",
            "10000",
            "--text-field",
            "body",
            "--batch-size",
            "32",
        ])
        .unwrap(),
        Command::Embed(Options {
            text_field: Some("body".into()),
            batch_size: Some(32),
            request_bytes: Some(2_097_152),
            request_items: Some(10_000),
            start_line: Some(7),
            ..options()
        })
    );
    assert_eq!(
        parse_args(&["embed", "notes", "c.jsonl", "--request-bytes", "1024"]).unwrap(),
        Command::Embed(Options {
            request_bytes: Some(1024),
            ..options()
        })
    );
}

#[test]
fn a_flag_outside_its_range_twice_or_unknown_is_refused() {
    for tail in [
        vec!["--request-bytes", "1023"],
        vec!["--request-bytes", "2097153"],
        vec!["--request-bytes", "lots"],
        vec!["--request-items", "0"],
        vec!["--request-items", "10001"],
        vec!["--start-line", "0"],
        vec!["--start-line", "-1"],
        vec!["--batch-size", "x"],
        vec!["--request-items", "3", "--request-items", "4"],
        vec!["--text-field", "a", "--text-field", "b"],
        vec!["--request-bytes"],
        vec!["--chunk", "3"],
    ] {
        let mut args = vec!["embed", "notes", "c.jsonl"];
        args.extend(tail.iter());
        assert!(parse_args(&args).is_err(), "{args:?}");
    }
    let error = parse_args(&["embed", "n", "c.jsonl", "--request-bytes", "9"]).unwrap_err();
    assert!(
        error.contains("1024") && error.contains("2097152"),
        "{error}"
    );
}
