//! The usage text lists every command and flag the parser accepts in the
//! compiled edition. Every `Command` variant needs a sample below that uses
//! all of its flags; the variants, the flags and which variants only an
//! Enterprise build runs are read from the parser and dispatcher sources, so
//! a new command or flag fails here until the sample and the usage text
//! name it.

use super::*;
use std::collections::BTreeSet;

const HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// (number of leading command words, arguments using every flag).
pub(super) fn samples() -> Vec<(usize, Vec<String>)> {
    let rows: &[(usize, &str)] = &[
        (0, "help"),
        (1, "health"),
        (1, "health --url http://x --token-file t --timeout 5"),
        (1, "health --token t"),
        (2, "references audit s.json"),
        (2, "references repair s.json p.json --out o.json"),
        (2, "store check s.redb"),
        (2, "store export-row s.redb c k --out f.json"),
        (2, "store remove-row s.redb c k --output n.redb"),
        (2, "store upgrade s.redb"),
        (1, "export --out f.json"),
        (1, "import f.json --part-bytes 67108864"),
        (
            1,
            "import --from-arangodump d --output s.redb --dry-run --report r.json \
             --max-record-bytes 10 --max-expanded-bytes 10 --max-files 10",
        ),
        (1, "query --write --bind k=1 RETURN"),
        (1, "lua --param k=1 f.lua"),
        (1, "lua --params {} -"),
        (2, "doc get c k"),
        (2, "doc list c --limit 5 --offset 0"),
        (2, "doc put c {}"),
        (2, "doc delete c k"),
        (2, "index list c"),
        (0, "--literal-args --url http://x index list c"),
        (2, "index ensure c f --name n --sparse --non-unique"),
        (2, "index drop c n"),
        (2, "user create u viewer --tenant t"),
        (2, "user list"),
        (2, "user password k"),
        (2, "user revoke-sessions k"),
        (2, "user delete k"),
        (2, "token issue u --ttl-secs 5"),
        (2, "token list u"),
        (2, "token revoke u t"),
        (2, "token rotate u t --ttl-secs 5"),
        (
            1,
            "embed c f.jsonl --text-field t --batch-size 5 --request-bytes 4096 \
             --request-items 5 --start-line 1",
        ),
        (2, "cache stats"),
        (2, "cache clear"),
        (1, "login u --tenant t"),
        (2, "neuron list --space s --status proposed"),
        (2, "neuron propose {}"),
        (2, "neuron review s"),
        (2, "neuron audit s"),
        (2, "neuron pending s --limit 5"),
        (2, "neuron show k"),
        (2, "neuron accept k --note x"),
        (2, "neuron graduation s"),
        (1, "advise s"),
        (1, "draft s f.jsonl"),
        (2, "draft accept s"),
        (2, "tenant list"),
        (2, "tenant create n --adopt"),
        (2, "tenant bootstrap-admin n u"),
        (2, "tenant suspend n"),
        (2, "tenant delete n"),
        (2, "job submit k {} --idempotency-key i"),
        (
            2,
            "job list --kind k --status s --limit 5 --cursor c --archived include",
        ),
        (2, "job queue-status"),
        (2, "job recover --dry-run"),
        (2, "job reconcile --dry-run --limit 5 --cursor c"),
        (
            2,
            "job archive --before-ms 5 --limit 5 --cursor c --dry-run --reason r",
        ),
        (2, "job status i"),
        (2, "job cancel i --reason r"),
        (
            2,
            "job retry i --idempotency-key k --mode resume --reason r",
        ),
        (3, "promotion evidence create {} --idempotency-key k"),
        (3, "promotion evidence list --limit 5 --cursor c"),
        (3, "promotion evidence show i"),
        (2, "promotion promote e {} --idempotency-key k"),
        (2, "promotion reject e {} --idempotency-key k"),
        (2, "promotion decisions --limit 5 --cursor c"),
        (3, "promotion decision show i"),
        (2, "promotion current s c"),
        (2, "promotion rollback s c {} --idempotency-key k"),
        (2, "promotion status"),
        (2, "promotion recover"),
        (2, "promotion reconcile s c --dry-run"),
        (2, "governance status"),
        (3, "governance key list --limit 5 --cursor c"),
        (3, "governance key register {} --idempotency-key k"),
        (3, "governance key show i"),
        (3, "governance key revoke i {} --idempotency-key k"),
        (3, "governance revocation list --limit 5 --cursor c"),
        (3, "governance revocation show i"),
        (3, "governance policy list --limit 5 --cursor c"),
        (3, "governance policy create {} --idempotency-key k"),
        (3, "governance policy show i"),
        (3, "governance policy approve i {} --idempotency-key k"),
        (3, "governance approval show i"),
        (3, "governance binding resolve i"),
        (3, "governance artifact attest {} --idempotency-key k"),
        (3, "governance artifact list --limit 5 --cursor c"),
        (3, "governance artifact show i"),
        (4, "governance artifact binding resolve {}"),
        (3, "semantic-repair revision submit {} --idempotency-key k"),
        (3, "semantic-repair revision list --limit 5 --cursor c"),
        (3, "semantic-repair revision show i"),
        (3, "semantic-repair review submit i {} --idempotency-key k"),
        (3, "semantic-repair review list --limit 5 --cursor c"),
        (3, "semantic-repair review show i"),
        (2, "semantic-repair current s c"),
        (
            3,
            "semantic-repair generation build --target-space s --channel c \
             --expected-promotion-head HEX --idempotency-key k",
        ),
        (3, "semantic-repair generation list --limit 5 --cursor c"),
        (3, "semantic-repair generation show i"),
        (
            3,
            "semantic-repair generation deploy i {} --idempotency-key k",
        ),
        (3, "semantic-repair deployment current s"),
        (3, "artifact custody plan e --out f"),
        (
            3,
            "artifact custody create e --cas-root d --out b --max-bytes 5",
        ),
        (
            3,
            "artifact custody verify b --expected-plan-digest x --tenant t \
             --incarnation i --max-bytes 5",
        ),
        (
            3,
            "artifact custody restore b --cas-root d --expected-plan-digest x \
             --tenant t --incarnation i --receipt r --max-bytes 5",
        ),
    ];
    rows.iter()
        .map(|(path, line)| {
            let words = line
                .split_whitespace()
                .map(|word| if word == "HEX" { HEX } else { word }.to_string())
                .collect();
            (*path, words)
        })
        .collect()
}

fn variant(command: &Command) -> String {
    let debug = format!("{command:?}");
    debug
        .split([' ', '(', '{'])
        .next()
        .unwrap_or_default()
        .to_string()
}

/// The variant names of `pub enum Command`, read from this module's source.
fn source_variants() -> BTreeSet<String> {
    let source = include_str!("args.rs");
    let body = source
        .split_once("pub enum Command {")
        .and_then(|(_, rest)| rest.split_once("\n}\n"))
        .map(|(body, _)| body)
        .expect("the Command enum");
    body.lines()
        .filter(|line| line.starts_with("    ") && !line.starts_with("     "))
        .map(str::trim)
        .filter(|line| line.starts_with(|c: char| c.is_ascii_uppercase()))
        .map(|line| {
            line.split([' ', '(', '{', ','])
                .next()
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

/// Variants whose dispatch arm in `main.rs` is compiled only for Enterprise.
fn enterprise_only() -> BTreeSet<String> {
    let source = include_str!("main.rs");
    let mut only = BTreeSet::new();
    let mut gated = false;
    for line in source.lines().map(str::trim) {
        if line == "#[cfg(feature = \"enterprise\")]" {
            gated = true;
            continue;
        }
        if gated && let Some(rest) = line.strip_prefix("Command::") {
            only.insert(
                rest.split([' ', '(', '{', ','])
                    .next()
                    .unwrap_or_default()
                    .to_string(),
            );
        }
        gated = false;
    }
    only
}

/// Every `"--flag"` literal in the parser sources, outside their tests.
pub(super) fn source_flags() -> BTreeSet<String> {
    let args = include_str!("args.rs");
    let args = match args.split_once("#[cfg(test)]\nmod tests {") {
        Some((before, after)) => {
            let rest = after
                .split_once("\n}\n")
                .map(|(_, rest)| rest)
                .unwrap_or("");
            format!("{before}{rest}")
        }
        None => args.to_string(),
    };
    let sources = [
        args,
        include_str!("embed.rs").to_string(),
        include_str!("script.rs").to_string(),
        include_str!("arangodump/options.rs").to_string(),
    ];
    let mut flags = BTreeSet::new();
    for source in &sources {
        for piece in source.split('"').skip(1).step_by(2) {
            if piece.len() > 2
                && piece.starts_with("--")
                && piece[2..]
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b == b'-')
            {
                flags.insert(piece.to_string());
            }
        }
    }
    flags
}

fn listed_flag(usage: &str, flag: &str) -> bool {
    usage.match_indices(flag).any(|(at, _)| {
        !usage[at + flag.len()..].starts_with(|c: char| c.is_ascii_lowercase() || c == '-')
    })
}

fn listed_command(usage: &str, words: &[String]) -> bool {
    usage.lines().any(|line| {
        let tokens: Vec<&str> = line.split_whitespace().take(words.len() + 3).collect();
        tokens.first() == Some(&words[0].as_str())
            && words.iter().all(|word| {
                tokens
                    .iter()
                    .any(|token| token.split('|').any(|alt| alt == word))
            })
    })
}

#[test]
fn every_command_variant_has_a_sample() {
    let mut seen = BTreeSet::new();
    for (_, words) in samples() {
        let invocation = parse(&words).unwrap_or_else(|e| panic!("{words:?}: {e}"));
        seen.insert(variant(&invocation.command));
    }
    let missing: Vec<_> = source_variants().difference(&seen).cloned().collect();
    assert!(missing.is_empty(), "variants without a sample: {missing:?}");
}

#[test]
fn every_parser_flag_has_a_sample() {
    let used: BTreeSet<String> = samples()
        .into_iter()
        .flat_map(|(_, words)| words)
        .filter(|word| word.starts_with("--"))
        .collect();
    let missing: Vec<_> = source_flags()
        .into_iter()
        .filter(|flag| flag != "--help")
        .filter(|flag| !used.contains(flag))
        .collect();
    assert!(missing.is_empty(), "flags without a sample: {missing:?}");
}

#[test]
fn the_usage_lists_every_command_and_flag_of_this_edition() {
    let enterprise_only = enterprise_only();
    assert!(
        enterprise_only.contains("NeuronList"),
        "{enterprise_only:?}"
    );
    let mut problems = Vec::new();
    for (path, words) in samples() {
        let command = parse(&words).unwrap().command;
        if !cfg!(feature = "enterprise") && enterprise_only.contains(&variant(&command)) {
            continue;
        }
        let command_words: Vec<String> = words.iter().take(path).cloned().collect();
        if path > 0 && !listed_command(USAGE, &command_words) {
            problems.push(format!("command `{}`", command_words.join(" ")));
        }
        for flag in words.iter().filter(|word| word.starts_with("--")) {
            if !listed_flag(USAGE, flag) {
                problems.push(format!("flag `{flag}` of `{}`", words.join(" ")));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "missing from the usage text: {problems:#?}"
    );
}

#[test]
fn usage_names_output_failures() {
    assert!(USAGE.contains("7 the command completed but ordinary output failed"));
    assert!(USAGE.contains("snapshot export uses 1"));
}
