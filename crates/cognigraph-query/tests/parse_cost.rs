//! Refusing a malformed query takes time in proportion to its length. Where
//! the grammar can read the same text through two alternatives, a failure
//! deep inside is found twice at every level around it, and a query of under
//! two hundred bytes holds a core for hours: no query budget applies before
//! the query is parsed.

use std::sync::mpsc;
use std::time::Duration;

use cognigraph_query::{MAX_EXPRESSION_NESTING, parse_query};

/// Whether parsing ends in time. The work runs on its own thread, so a
/// regression fails here instead of hanging the suite.
fn parses_in_time(query: String) -> Option<bool> {
    let (done, result) = mpsc::channel();
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || done.send(parse_query(&query).is_ok()))
        .unwrap();
    result.recv_timeout(Duration::from_secs(5)).ok()
}

/// `open` repeated as often as the nesting limit allows. A `NOT` before a
/// bracket does not count towards it, so only the last few need room.
fn nest(open: &str) -> String {
    let levels = open.matches(['(', '[', '{', '?']).count();
    open.repeat((MAX_EXPRESSION_NESTING - 2) / levels)
}

const OPENINGS: &[&str] = &[
    "(",
    "[",
    "[1, ",
    "[1][",
    "x[",
    "x[*][",
    "x[*].a[*][",
    "`x`[",
    "x.`y`[",
    "{\"a\": ",
    "{`a`: ",
    "{a: ",
    "LENGTH(",
    "NOT (",
    "NOT NOT (",
    "NOT [",
    "NOT LENGTH(",
    "- (",
    "1 == NOT (",
    "1 + (",
    "1 IN (",
    "1 NOT IN (",
    "true ? (",
    "true ? 1 : (",
    "NOT (true AND NOT (",
    "(LET x = ",
    "(LET x = NOT ",
    "(FOR x IN ",
    "(FOR x IN VECTOR_SEARCH(c, ",
    "(FOR v IN 1..2 ANY ",
    "(FOR v IN 1..2 ANY @a TO ",
    "(FOR v IN 1..2 ANY to TO ",
    "(FOR x IN c FILTER ",
    "(FOR x IN c SORT ",
    "(FOR x IN c COLLECT a = ",
    "(FOR x IN c COLLECT AGGREGATE a = SUM(",
    "(FOR x IN c COLLECT a = 1 INTO g = ",
    "(RETURN ",
    "(RETURN DISTINCT ",
];

#[test]
fn a_malformed_nest_is_refused_at_once() {
    let mut slow = Vec::new();
    for open in OPENINGS {
        for (start, end) in [
            ("RETURN ", "!"),
            ("RETURN ", "1 =="),
            ("LET x = ", "!"),
            ("FOR x IN c FILTER ", "!"),
            ("INSERT ", "!"),
        ] {
            let query = format!("{start}{}{end}", nest(open));
            match parses_in_time(query) {
                Some(accepted) => assert!(!accepted, "{start}{open}…{end} parsed"),
                None => slow.push(format!("{start}{open}…{end}")),
            }
        }
    }
    assert!(slow.is_empty(), "still parsing after 5 s: {slow:#?}");
}

/// The same nests, closed, still parse.
#[test]
fn a_well_formed_nest_parses_at_once() {
    for (open, inner, close) in [
        ("NOT (", "true", ")"),
        ("(LET x = ", "1", " RETURN x)"),
        ("(FOR x IN ", "[1]", " RETURN x)"),
        ("(FOR v IN 1..2 ANY ", "@a", " TO @b to RETURN v)"),
        ("(FOR v IN 1..2 ANY @a TO ", "@b", " to RETURN v)"),
        ("(FOR v IN 1..2 ANY to TO ", "to", " to RETURN v)"),
        ("true ? 1 : (", "1", ")"),
        ("1 NOT IN (", "[1]", ")"),
    ] {
        let opened = nest(open);
        let depth = opened.len() / open.len();
        let query = format!("RETURN {opened}{inner}{}", close.repeat(depth));
        assert_eq!(parses_in_time(query.clone()), Some(true), "{query}");
    }
}
