//! An option without its value must not take the next option as the value:
//! `job archive --reason --dry-run`, which a shell makes of an unquoted empty
//! variable, would archive with the reason "--dry-run" instead of previewing.
//! Check actual options while parsing so a positional key can have the same spelling.

/// Options that are followed by a value, in any command.
const VALUED: &[&str] = &[
    "--archived",
    "--batch-size",
    "--before-ms",
    "--bind",
    "--cas-root",
    "--channel",
    "--cursor",
    "--expected-plan-digest",
    "--expected-promotion-head",
    "--from-arangodump",
    "--idempotency-key",
    "--incarnation",
    "--kind",
    "--limit",
    "--max-bytes",
    "--max-expanded-bytes",
    "--max-files",
    "--max-record-bytes",
    "--mode",
    "--name",
    "--note",
    "--offset",
    "--out",
    "--output",
    "--param",
    "--params",
    "--part-bytes",
    "--reason",
    "--receipt",
    "--report",
    "--request-bytes",
    "--request-items",
    "--space",
    "--start-line",
    "--status",
    "--target-space",
    "--tenant",
    "--text-field",
    "--timeout",
    "--token",
    "--token-file",
    "--ttl-secs",
    "--url",
];

/// Options that stand alone.
const SWITCHES: &[&str] = &[
    "--adopt",
    "--literal-args",
    "--dry-run",
    "--help",
    "--non-unique",
    "--sparse",
    "--write",
    "-h",
];

fn is_option(word: &str) -> bool {
    VALUED.contains(&word) || SWITCHES.contains(&word)
}

/// The output delimiter identifies even a key with a global flag's spelling.
pub fn is_row_key(prefix: &[&str], next: Option<&str>) -> bool {
    matches!(
        (prefix, next),
        (["store", "export-row", _, _], Some("--out"))
            | (["store", "remove-row", _, _], Some("--output"))
    )
}

/// These commands have switches that change the action after two required
/// arguments. A single `--` quotes the next positional word only.
pub fn action_argument(prefix: &[&str]) -> Option<&'static str> {
    match prefix {
        ["index", "ensure" | "list" | "drop"] => Some("collection"),
        ["index", "drop", _] => Some("index name"),
        ["index", "ensure", _] => Some("field"),
        ["promotion", "reconcile"] => Some("space type"),
        ["promotion", "reconcile", _] => Some("channel"),
        _ => None,
    }
}

pub fn check(prefix: &[&str], word: &str, next: Option<&str>) -> Result<(), String> {
    let connection = matches!(word, "--url" | "--timeout" | "--token" | "--token-file");
    if !connection {
        if let Some(label) = action_argument(prefix)
            && is_option(word)
        {
            return Err(format!(
                "expected {label} before `{word}`. Put --literal-args first, then use `--literal={word}` for a literal {label}"
            ));
        }
        // Fixed operands of the two offline commands precede their output flag.
        if matches!(prefix, ["store", "export-row" | "remove-row", ..]) && prefix.len() < 5 {
            return Ok(());
        }
    }
    if VALUED.contains(&word)
        && let Some(next) = next
        && is_option(next)
    {
        return Err(format!(
            "{word} requires a value, but the option `{next}` follows it"
        ));
    }
    Ok(())
}
