//! `import [FILE] [--part-bytes N]`: the part size is optional, may come
//! before or after the file, and must lie between 1 KiB and the server's
//! request limit.

use super::{Command, parse};

fn parse_args(args: &[&str]) -> Result<Command, String> {
    parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        .map(|invocation| invocation.command)
}

fn import(file: Option<&str>, part_bytes: Option<usize>) -> Command {
    Command::Import {
        file: file.map(str::to_string),
        part_bytes,
    }
}

#[test]
fn the_part_size_is_optional_and_goes_either_side_of_the_file() {
    for (args, expected) in [
        (vec!["import"], import(None, None)),
        (vec!["import", "s.json"], import(Some("s.json"), None)),
        (
            vec!["import", "--part-bytes", "4096"],
            import(None, Some(4096)),
        ),
        (
            vec!["import", "s.json", "--part-bytes", "1024"],
            import(Some("s.json"), Some(1024)),
        ),
        (
            vec!["import", "--part-bytes", "1073741824", "s.json"],
            import(Some("s.json"), Some(1 << 30)),
        ),
    ] {
        assert_eq!(parse_args(&args).unwrap(), expected, "{args:?}");
    }
}

#[test]
fn a_part_size_outside_its_range_or_a_malformed_line_is_refused() {
    for args in [
        vec!["import", "--part-bytes", "1023"],
        vec!["import", "--part-bytes", "1073741825"],
        vec!["import", "--part-bytes", "0"],
        vec!["import", "--part-bytes", "-5"],
        vec!["import", "--part-bytes", "lots"],
        vec!["import", "--part-bytes"],
        vec!["import", "a.json", "b.json"],
        vec!["import", "--part-bytes", "2048", "--part-bytes", "4096"],
        vec!["import", "a.json", "--parts", "2048"],
    ] {
        assert!(parse_args(&args).is_err(), "{args:?}");
    }
    let error = parse_args(&["import", "--part-bytes", "100"]).unwrap_err();
    assert!(
        error.contains("1024") && error.contains("1073741824"),
        "{error}"
    );
}
