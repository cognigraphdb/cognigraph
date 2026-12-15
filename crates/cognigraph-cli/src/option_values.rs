//! An option without its value must not take the next option as the value:
//! `job archive --reason --dry-run`, which a shell makes of an unquoted empty
//! variable, would archive with the reason "--dry-run" instead of previewing.
//! One check over the whole command line covers every command.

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
    "--dry-run",
    "--help",
    "--non-unique",
    "--sparse",
    "--write",
    "-h",
];

/// Refuse an option whose value is missing because another option follows.
/// Any other text is a value, whatever it starts with.
pub fn check(args: &[String]) -> Result<(), String> {
    let mut words = args.iter().map(String::as_str);
    while let Some(word) = words.next() {
        if !VALUED.contains(&word) {
            continue;
        }
        if let Some(next) = words.next()
            && (VALUED.contains(&next) || SWITCHES.contains(&next))
        {
            return Err(format!(
                "{word} requires a value, but the option `{next}` follows it"
            ));
        }
    }
    Ok(())
}
