//! A syntax error is written for whoever wrote the query: the text that does
//! not fit, what could stand there in the words of the language, and the word
//! that was probably meant. The names of the grammar's rules are nobody's
//! business.

use cognigraph_query::{ParseError, parse_and_plan, parse_query};

fn refused(query: &str) -> ParseError {
    parse_query(query).expect_err(query)
}

#[test]
fn the_text_that_does_not_fit_is_named_where_it_stands() {
    for (query, found, line, column) in [
        ("FOR d IN items FLITER d.x == 1 RETURN d", "`FLITER`", 1, 16),
        ("FOR d IN items\n  RETURN d d", "`d`", 2, 12),
        ("RETURN 1 +", "end of the query", 1, 11),
        ("RETURN (1 + 2", "end of the query", 1, 14),
        ("", "end of the query", 1, 1),
        ("RETURN [1, 2)", "`)`", 1, 13),
        ("RETURN 5 % 2", "`%`", 1, 10),
        ("RETURN 1 \"two\"", "`\"two\"`", 1, 10),
        ("RETURN 1 `two`", "`` `two` ``", 1, 10),
        ("RETURN 1 25.5", "`25.5`", 1, 10),
        ("RETURN 1 // note\n é", "`é`", 2, 2),
    ] {
        let error = refused(query);
        assert!(
            error.message.starts_with(&format!("unexpected {found}")),
            "{query}: {error}"
        );
        assert_eq!(error.line_col, Some((line, column)), "{query}: {error}");
    }
}

#[test]
fn what_may_stand_there_is_listed_in_the_words_of_the_language() {
    for (query, expected) in [
        ("RETURN 1 2", "expected an operator or the end of the query"),
        ("RETURN (1 2)", "expected an operator or `)`"),
        ("RETURN [1 2]", "expected an operator, `,` or `]`"),
        ("RETURN { a: 1 2 }", "expected an operator, `,` or `}`"),
        ("RETURN LENGTH(1 2)", "expected an operator, `,` or `)`"),
        ("RETURN true ? 1", "expected an operator or `:`"),
        ("RETURN 1 +", "expected an expression"),
        ("FOR d items RETURN d", "expected `,` or IN"),
        ("LET x 1 RETURN x", "expected `=`"),
        (
            "FOR d IN items LIMIT x RETURN d",
            "expected a whole number or a bind variable",
        ),
        ("FOR 1 IN items RETURN 1", "expected a name"),
        (
            "FOR v IN 1..2 SIDEWAYS \"a/1\" e RETURN v",
            "expected OUTBOUND, INBOUND or ANY",
        ),
        (
            "FOR v IN 1..2 OUTBOUND \"a/1\" RETURN v",
            "expected a name, an operator, OUTBOUND, INBOUND, ANY or TO; `RETURN` is a reserved word \
             and names a collection only between backticks",
        ),
        (
            "FOR v IN 1..2 OUTBOUND \"a/1\" e, RETURN v",
            "expected a name, OUTBOUND, INBOUND or ANY",
        ),
        (
            "FOR v IN 1..2 OUTBOUND \"a/1\" e, INBOUND RETURN v",
            "expected a name",
        ),
        (
            "FOR v IN 1..2 OUTBOUND \"a/1\" e f RETURN v",
            "expected `,`, FOR, OPTIONS, LET, FILTER",
        ),
        (
            "FOR d IN items d",
            "expected an operator, FOR, LET, FILTER, COLLECT, SORT, LIMIT, RETURN, INSERT, \
             UPDATE, REPLACE, REMOVE or UPSERT",
        ),
        ("RETURN { : 1 }", "expected a field name"),
        ("RETURN { a 1 }", "expected `,`, `:` or `}`"),
        ("RETURN { \"a\" 1 }", "expected `:`"),
        ("RETURN d.", "expected a name"),
        ("RETURN d[0", "expected an operator or `]`"),
        ("RETURN @", "expected a name"),
        ("INSERT { a: 1 } IN items", "expected an operator or INTO"),
        (
            "UPDATE \"k\" { a: 1 } IN items",
            "expected an operator or WITH",
        ),
        (
            "FOR d IN items COLLECT WITH COUNT n RETURN 1",
            "expected INTO",
        ),
        (
            "FOR d IN items COLLECT AGGREGATE a = SUM d.x RETURN a",
            "expected `(`",
        ),
        (
            "FOR d IN items SORT d.x COLLATE de RETURN d",
            "expected a string",
        ),
        ("FOR d IN items FILTER RETURN d", "expected an expression"),
        ("RETURN \"abc", "the string has no closing quote"),
        ("RETURN \"a\\x\"", "an escape that JSON does not know"),
        ("FOR d IN `abc RETURN d", "the name has no closing backtick"),
        ("FOR d IN `` RETURN d", "a name cannot be empty"),
        ("FOR `d` IN items RETURN 1", "a variable cannot be quoted"),
    ] {
        let error = refused(query);
        assert!(error.message.contains(expected), "{query}: {error}");
    }
}

#[test]
fn the_word_that_was_meant_is_suggested() {
    for (query, meant) in [
        ("FOR d IN items FLITER d.x == 1 RETURN d", "`FILTER`"),
        ("FOR d IN items RETRUN d", "`RETURN`"),
        ("fro d in items return d", "`FOR`"),
        ("LETT x = 1 RETURN x", "`LET`"),
        ("FOR d IN items SROT d.x RETURN d", "`SORT`"),
        ("FOR d IN items SORT d.x DSC RETURN d", "`DESC`"),
        ("FOR d IN items LIMTI 3 RETURN d", "`LIMIT`"),
        ("FOR d INN items RETURN d", "`IN`"),
        ("FOR v IN 1..2 OUTBUOND \"a/1\" e RETURN v", "`OUTBOUND`"),
        (
            "FOR d IN items COLLECT k = d.x WIHT COUNT INTO n RETURN n",
            "`WITH`",
        ),
        // What other languages write.
        ("FOR d IN items FILTER d.x = 1 RETURN d", "`==`"),
        (
            "FOR d IN items FILTER d.x == 1 && d.y == 2 RETURN d",
            "`AND`",
        ),
        (
            "FOR d IN items FILTER d.x == 1 || d.y == 2 RETURN d",
            "`OR`",
        ),
        ("FOR d IN items FILTER !d.x RETURN d", "`NOT`"),
        ("FOR d IN items FILTER d.x == 'a' RETURN d", "`\"a\"`"),
    ] {
        let error = refused(query);
        assert!(
            error.message.ends_with(&format!("did you mean {meant}?")),
            "{query}: {error}"
        );
    }
    // Nothing is suggested for a word that is like none of them, nor one that
    // cannot stand there, nor for a keyword that is only in the wrong place.
    for query in [
        "RETURN 1 FOR d IN items RETURN d",
        "FOR d IN items RETURN d for",
        "FOR d IN items LET x = 1 LET RETURN d",
        "FOR d IN items WHERE d.x == 1 RETURN d",
        "SELECT x",
        "RETURN 1 FOUR",
        "RETURN 1 x",
    ] {
        let error = refused(query);
        assert!(!error.message.contains("did you mean"), "{query}: {error}");
    }
}

#[test]
fn a_misspelt_function_suggests_the_nearest_one() {
    for (query, meant) in [
        ("RETURN LENGHT([1])", Some("`LENGTH`")),
        ("RETURN lenght([1])", Some("`LENGTH`")),
        ("RETURN COALESC(1, 2)", Some("`COALESCE`")),
        ("RETURN START_WITH(\"a\", \"b\")", Some("`STARTS_WITH`")),
        (
            "FOR d IN c COLLECT k = d.x AGGREGATE s = SUMM(d.y) RETURN s",
            Some("`SUM`"),
        ),
        ("RETURN FROBNICATE(1)", None),
        ("RETURN X(1)", None),
    ] {
        let error = parse_and_plan(query).expect_err(query).to_string();
        match meant {
            Some(meant) => assert!(
                error.ends_with(&format!("did you mean {meant}?")),
                "{query}: {error}"
            ),
            None => assert!(!error.contains("did you mean"), "{query}: {error}"),
        }
    }
}

/// Every prefix and every one-word change of a query using each clause, so a
/// failure is met at every kind of position the grammar has.
#[test]
fn no_message_holds_the_name_of_a_grammar_rule() {
    let queries = [
        "EXPLAIN ANALYZE FOR a IN items LET b = (FOR c IN d.e[0] RETURN DISTINCT c) \
         FILTER NOT a.x IN [1, @y] AND b.`z` != -2.5 OR true ? null : { k: \"v\", w } \
         COLLECT g = a.x, h = 1 AGGREGATE s = SUM(a.n) INTO all = a.y WITH COUNT INTO n \
         FILTER n > 1 LET o = n SORT g DESC, h ASC COLLATE \"de\" LIMIT 1, @m RETURN { g, n }",
        "FOR v, e, p IN 1..2 OUTBOUND \"a/1\" links RETURN DOCUMENT(v._id).name",
        "FOR a IN items UPSERT { a: 1 } INSERT { a: 1 } UPDATE { b: 2 } IN items RETURN NEW",
        "INSERT { a: 1 } INTO items RETURN NEW",
        "UPDATE \"k\" WITH { a: 1 } IN items",
        "REMOVE \"k\" IN items RETURN OLD",
    ];
    let grammar = include_str!("../src/grammar.pest");
    let rules: Vec<&str> = grammar
        .lines()
        .filter_map(|line| line.split_once(" = ").map(|(name, _)| name.trim()))
        .filter(|name| {
            name.contains('_') && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        })
        .collect();
    assert!(rules.len() > 60, "{rules:?}");
    let mut seen = 0;
    let mut check = |query: &str| {
        let Err(error) = parse_query(query) else {
            return;
        };
        seen += 1;
        let again = refused(query);
        assert_eq!(error, again, "{query}");
        for word in error
            .message
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        {
            assert!(!rules.contains(&word), "{query}: {error}");
        }
        assert!(!error.message.contains("EOI"), "{query}: {error}");
        assert!(error.message.len() < 400, "{query}: {error}");
        assert!(
            error.message.starts_with("unexpected ") && error.message.contains(": "),
            "{query}: {error}"
        );
    };
    for query in queries {
        assert!(parse_query(query).is_ok(), "{query}");
        let words: Vec<&str> = query.split(' ').collect();
        for at in 0..words.len() {
            check(&words[..at].join(" "));
            for other in ["?", ")", "zzz", "\"s\"", "7", "FOR", "]", "é"] {
                let mut changed = words.clone();
                changed[at] = other;
                check(&changed.join(" "));
                changed.insert(at, words[at]);
                check(&changed.join(" "));
            }
        }
    }
    assert!(seen > 500, "{seen}");
}

/// The found text is quoted, never copied at length.
#[test]
fn a_long_token_is_cut() {
    let long = "x".repeat(5000);
    for query in [
        format!("RETURN 1 {long}"),
        format!("RETURN 1 \"{long}\""),
        format!("RETURN 1 \"é{}\"", "é".repeat(4000)),
        format!("RETURN 1 '{long}'"),
    ] {
        let error = refused(&query);
        assert!(error.message.len() < 300, "{}", error.message.len());
    }
}

/// What AQL also writes there; a subquery does it here.
#[test]
fn an_expansion_takes_nothing_but_a_star() {
    for (query, found, column) in [
        ("FOR d IN c RETURN d.items[**]", "`*`", 28),
        ("FOR d IN c RETURN d.items[* *].a", "`*`", 29),
        ("FOR d IN c RETURN d.items[***].a", "`*`", 28),
        (
            "FOR d IN c RETURN d.items[* FILTER CURRENT.n > 1]",
            "`FILTER`",
            29,
        ),
        ("FOR d IN c RETURN d.items[* limit 2]", "`limit`", 29),
        (
            "FOR d IN c RETURN d.items[* RETURN CURRENT.a]",
            "`RETURN`",
            29,
        ),
    ] {
        let error = refused(query);
        assert_eq!(error.line_col, Some((1, column)), "{query}: {error}");
        let expected = format!(
            "unexpected {found}: expected `]`; nothing else can stand in `[*]`. Write a \
             subquery, such as `(FOR x IN list FILTER x.a > 1 RETURN x.a)`, or `FLATTEN` \
             for `[**]`"
        );
        assert_eq!(error.message, expected, "{query}");
    }
    for (query, message) in [
        ("RETURN [1][* 1]", "unexpected `1`: expected `]`"),
        ("RETURN [1][*", "unexpected end of the query: expected `]`"),
        (
            "RETURN [1][",
            "unexpected end of the query: expected an expression",
        ),
        (
            "RETURN [*]",
            "unexpected `*`: expected an expression or `]`",
        ),
    ] {
        assert_eq!(refused(query).message, message, "{query}");
    }
}
