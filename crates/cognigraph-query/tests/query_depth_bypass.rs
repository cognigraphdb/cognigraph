//! The depth limits hold for the shapes the text scan used to miss:
//! field-access chains, identifiers spelled like clause keywords, and values
//! that grow deeper from one clause to the next.

use std::collections::HashMap;

use cognigraph_query::{
    InMemoryDataset, MAX_EXPRESSION_DEPTH, MAX_EXPRESSION_NESTING, MAX_VALUE_DEPTH,
    parse_and_execute, parse_query,
};
use serde_json::{Value, json};

/// The server's worker threads have 2 MiB. Refusals must come back on far
/// less; a regression overflows this stack instead of passing by luck.
fn on_stack<T: Send + 'static>(kib: usize, work: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .name("cgql-depth".into())
        .stack_size(kib * 1024)
        .spawn(work)
        .unwrap()
        .join()
        .unwrap()
}

fn parse_error(query: String) -> String {
    on_stack(256, move || parse_query(&query).unwrap_err().to_string())
}

fn dataset() -> InMemoryDataset {
    let mut deep = json!(1);
    for _ in 0..MAX_VALUE_DEPTH + 40 {
        deep = json!([deep]);
    }
    InMemoryDataset::new()
        .with_collection("docs", vec![json!({"_id": "docs/a", "n": 1, "insert": 2})])
        .with_collection("deep", vec![json!({"_id": "deep/a", "n": 1, "pit": deep})])
}

/// Unoptimized test builds use several times more stack per level than the
/// release build the limits are sized for, so accepted queries get 8 MiB.
fn run_with(query: String, binds: HashMap<String, Value>) -> Result<Vec<Value>, String> {
    on_stack(8 * 1024, move || {
        parse_and_execute(&query, &dataset(), &binds).map_err(|error| error.to_string())
    })
}

fn run(query: String) -> Vec<Value> {
    run_with(query, HashMap::new()).unwrap()
}

fn run_error(query: String) -> String {
    run_with(query, HashMap::new()).unwrap_err()
}

/// Far past every limit, and still inside the query-text limit.
const HOSTILE: usize = 100_000;
const HOSTILE_TERMS: usize = 10_000;

#[test]
fn field_access_chains_are_refused_before_a_deep_tree_exists() {
    for base in [
        r#""""#,
        "(1)",
        "[1]",
        "{a: 1}",
        "FIRST([1])",
        "@v",
        "(RETURN 1)",
    ] {
        let error = parse_error(format!("RETURN {base}{}", ".a".repeat(HOSTILE)));
        assert!(error.contains("depth exceeds"), "{base}: {error}");
    }
    // A chain shorter than the limit still counts with what encloses it.
    let chain = ".a".repeat(MAX_EXPRESSION_DEPTH - 50);
    let error = parse_error(format!("RETURN {{a: 1}}{chain}{}", " + 1".repeat(60)));
    assert!(error.contains("depth exceeds"), "{error}");
    // Full nesting needs more stack than a refusal does in an unoptimized
    // build, so this one runs like an accepted query.
    let query = format!(
        "RETURN {}{{a: 1}}{chain}{}",
        "[".repeat(MAX_EXPRESSION_NESTING - 1),
        "]".repeat(MAX_EXPRESSION_NESTING - 1)
    ) + &" + 1".repeat(30);
    let error = on_stack(8 * 1024, move || {
        parse_query(&query).unwrap_err().to_string()
    });
    assert!(error.contains("depth exceeds"), "{error}");
}

/// Every bracket starts a new run of prefix `NOT`s, so the scan of the text
/// never sees more than its limit while the tree holds hundreds.
#[test]
fn runs_of_not_at_every_bracket_are_counted_together() {
    let runs = |longest: usize| {
        let opened: String = (0..MAX_EXPRESSION_NESTING - 1)
            .map(|level| "NOT ".repeat((MAX_EXPRESSION_NESTING - 1 - level).min(longest)) + "(")
            .collect();
        format!(
            "RETURN {opened}true{}",
            ")".repeat(MAX_EXPRESSION_NESTING - 1)
        )
    };
    // The parser itself needs the room: the count is taken on what it read.
    let error = on_stack(8 * 1024, move || {
        parse_query(&runs(MAX_EXPRESSION_NESTING)).unwrap_err()
    });
    assert!(error.message.contains("expression depth"), "{error}");
    assert_eq!(run(runs(4)).len(), 1);
}

#[test]
fn field_access_chains_at_the_limit_run() {
    let nested = format!(
        "{}7{}",
        "{a: ".repeat(MAX_EXPRESSION_NESTING),
        "}".repeat(MAX_EXPRESSION_NESTING)
    );
    // Every access resolves: the object is as deep as nesting allows.
    assert_eq!(
        run(format!(
            "RETURN {nested}{}",
            ".a".repeat(MAX_EXPRESSION_NESTING)
        )),
        vec![json!(7)]
    );
    // The longest accepted chain; missing fields read as null.
    assert_eq!(
        run(format!(
            "RETURN {{a: 1}}{}",
            ".a".repeat(MAX_EXPRESSION_DEPTH - 1)
        )),
        vec![Value::Null]
    );
    let error = parse_error(format!(
        "RETURN {{a: 1}}{}",
        ".a".repeat(MAX_EXPRESSION_DEPTH + 1)
    ));
    assert!(error.contains("depth exceeds"), "{error}");
    // Width is not depth: many short chains side by side.
    let items = vec![r#"{a: {b: 1}}.a.b"#; 3_000].join(", ");
    assert_eq!(run(format!("RETURN LENGTH([{items}])")), vec![json!(3000)]);
    // An ordinary path is one identifier, however many dots it has.
    let terms = vec!["d.n.x.y.z == 1"; 100].join(" OR ");
    assert_eq!(
        run(format!("FOR d IN docs FILTER NOT ({terms}) RETURN d.n")),
        vec![json!(1)]
    );
}

/// A clause keyword is also a valid identifier. Used as an operand it must
/// not restart the count the way a real clause boundary does.
#[test]
fn keyword_named_operands_do_not_restart_the_depth_count() {
    for keyword in [
        "for",
        "FOR",
        "FoR",
        "let",
        "filter",
        "collect",
        "aggregate",
        "sort",
        "limit",
        "return",
        "insert",
        "update",
        "replace",
        "remove",
        "upsert",
        "into",
        "with",
        "collate",
    ] {
        for (shape, query) in [
            (
                "operand",
                format!(
                    "RETURN 1{}",
                    format!(" + {keyword} + 1").repeat(HOSTILE_TERMS)
                ),
            ),
            (
                "first operand",
                format!(
                    "RETURN {keyword}{}",
                    format!(" + {keyword}").repeat(HOSTILE_TERMS)
                ),
            ),
            (
                "bind variable",
                format!("RETURN 1{}", format!(" + @{keyword}").repeat(HOSTILE_TERMS)),
            ),
            (
                "call",
                format!(
                    "RETURN 1{}",
                    format!(" + {keyword}(1)").repeat(HOSTILE_TERMS)
                ),
            ),
            (
                "logical",
                format!(
                    "RETURN true{}",
                    format!(" AND {keyword}").repeat(HOSTILE_TERMS)
                ),
            ),
            (
                "after a unary minus",
                format!("RETURN 1{}", format!(" * -{keyword}").repeat(HOSTILE_TERMS)),
            ),
        ] {
            let error = parse_error(query);
            assert!(
                error.contains("depth exceeds"),
                "{keyword}, {shape}: {error}"
            );
        }
        // The ternary operator nests the grammar itself.
        for query in [
            format!(
                "RETURN {}1",
                format!("{keyword} ? {keyword} : ").repeat(HOSTILE_TERMS / 2)
            ),
            format!(
                "RETURN {}1",
                format!("true ? 1 : {keyword} ? 1 : ").repeat(HOSTILE_TERMS / 2)
            ),
            format!(
                "RETURN {}1{}",
                format!("true ? {keyword} ? ").repeat(HOSTILE_TERMS / 2),
                " : 1 : 1".repeat(HOSTILE_TERMS / 2)
            ),
        ] {
            let error = parse_error(query);
            assert!(error.contains("nesting exceeds"), "{keyword}: {error}");
        }
    }
}

/// The valid form of the same query: mutation keywords are not reserved
/// names, so this passed validation and overflowed during evaluation.
#[test]
fn a_variable_named_like_a_mutation_keyword_counts_as_an_operand() {
    let error = parse_error(format!(
        "LET insert = 1 RETURN insert{}",
        " + insert".repeat(HOSTILE_TERMS)
    ));
    assert!(error.contains("depth exceeds"), "{error}");
    assert_eq!(
        run(format!(
            "LET insert = 1 RETURN insert{}",
            " + insert".repeat(MAX_EXPRESSION_DEPTH)
        )),
        vec![json!(MAX_EXPRESSION_DEPTH + 1)]
    );
    let error = parse_error(format!(
        "LET insert = 1 RETURN insert{}",
        " + insert".repeat(MAX_EXPRESSION_DEPTH + 1)
    ));
    assert!(error.contains("depth exceeds"), "{error}");
    // The same word as a field, a collection and a variable in one query.
    assert_eq!(
        run("FOR update IN docs LET insert = update.insert RETURN insert + update.insert".into()),
        vec![json!(4)]
    );
}

/// Real clause boundaries still end a chain, so long queries made of many
/// moderate expressions keep working.
#[test]
fn clause_keywords_in_clause_position_still_end_a_chain() {
    let chain = " + 1".repeat(200);
    let lets: String = (0..40).map(|n| format!("LET v{n} = d.n{chain} ")).collect();
    assert_eq!(
        run(format!(
            "FOR d IN docs {lets}FILTER d.n{chain} > 0 SORT d.n{chain} DESC LIMIT 1 \
             RETURN v39{chain}"
        )),
        vec![json!(401)]
    );
    assert_eq!(
        run(format!(
            "FOR d IN docs COLLECT k = d.n{chain} AGGREGATE s = SUM(d.n{chain}) \
             RETURN k{chain}"
        )),
        vec![json!(401)]
    );
    assert_eq!(
        run(format!(
            "FOR d IN docs COLLECT WITH COUNT INTO total RETURN total{chain}"
        )),
        vec![json!(201)]
    );
    // Mutations parse; both documents and the RETURN carry a full chain.
    for query in [
        format!("INSERT {{n: 1{chain}}} INTO docs RETURN NEW.n{chain}"),
        format!("FOR d IN docs UPDATE d WITH {{n: d.n{chain}}} IN docs RETURN NEW.n{chain}"),
        format!(
            "UPSERT {{n: 1{chain}}} INSERT {{n: 1{chain}}} UPDATE {{n: 2{chain}}} IN docs \
             RETURN NEW.n{chain}"
        ),
        format!("FOR d IN docs REPLACE d WITH {{n: 1{chain}}} IN docs RETURN OLD.n{chain}"),
        format!("FOR d IN docs FILTER d.n{chain} > 0 REMOVE d IN docs RETURN OLD.n{chain}"),
        format!(
            "FOR v, e IN 1..2 OUTBOUND \"docs/a\" edges FILTER v.n{chain} > 0 RETURN e.n{chain}"
        ),
    ] {
        on_stack(8 * 1024, move || {
            parse_query(&query).unwrap_or_else(|error| panic!("{error}: {query}"))
        });
    }
}

fn wrapped(inner: &str, levels: usize) -> String {
    format!("{}{inner}{}", "[".repeat(levels), "]".repeat(levels))
}

/// Each clause may nest thirty-two levels around the previous variable, so
/// without a bound on values the depth grows with the number of clauses.
#[test]
fn values_cannot_grow_deeper_clause_by_clause() {
    let step = MAX_EXPRESSION_NESTING - 2;
    let mut lets = format!("LET a0 = {} ", wrapped("1", step));
    for n in 1..2_000 {
        lets.push_str(&format!(
            "LET a{n} = {} ",
            wrapped(&format!("a{}", n - 1), step)
        ));
    }
    let hostile = [
        ("array literals", format!("{lets}RETURN LENGTH(a1999)")),
        (
            "one level per clause",
            (1..3_000).fold("LET a0 = [1] ".to_string(), |query, n| {
                query + &format!("LET a{n} = [a{}] ", n - 1)
            }) + "RETURN LENGTH(a2999)",
        ),
        (
            "object literals",
            (1..3_000).fold("LET a0 = {a: 1} ".to_string(), |query, n| {
                query + &format!("LET a{n} = {{a: a{}}} ", n - 1)
            }) + "RETURN a2999.a.a",
        ),
        (
            "subquery results",
            (1..3_000).fold("LET a0 = [1] ".to_string(), |query, n| {
                query + &format!("LET a{n} = (RETURN a{}) ", n - 1)
            }) + "RETURN LENGTH(a2999)",
        ),
        (
            "loop variables",
            (1..40).fold("FOR a0 IN [[1]] ".to_string(), |query, n| {
                query + &format!("FOR a{n} IN {} ", wrapped(&format!("a{}", n - 1), step))
            }) + "RETURN LENGTH(a39)",
        ),
        (
            "function results",
            (1..3_000).fold("LET a0 = [1] ".to_string(), |query, n| {
                query + &format!("LET a{n} = FLATTEN([[a{}]], 1) ", n - 1)
            }) + "RETURN LENGTH(a2999)",
        ),
        (
            "group captures",
            (1..3_000).fold(
                "LET g0 = (FOR x IN [1] COLLECT k = 1 INTO g = x RETURN g) ".to_string(),
                |query, n| {
                    query
                        + &format!(
                            "LET g{n} = (FOR x IN g{} COLLECT k = 1 INTO g = x RETURN g) ",
                            n - 1
                        )
                },
            ) + "RETURN LENGTH(g2999)",
        ),
    ];
    for (shape, query) in hostile {
        assert!(query.len() < cognigraph_query::MAX_QUERY_BYTES, "{shape}");
        let error = run_error(query);
        assert!(
            error.contains(&format!(
                "value nesting exceeds the limit of {MAX_VALUE_DEPTH}"
            )),
            "{shape}: {error}"
        );
    }
}

#[test]
fn a_value_at_the_depth_limit_is_usable_and_one_past_it_is_not() {
    let levels = MAX_EXPRESSION_NESTING;
    let clauses = MAX_VALUE_DEPTH / levels;
    assert_eq!(clauses * levels, MAX_VALUE_DEPTH);
    let mut lets = format!("LET a0 = {} ", wrapped("1", levels));
    for n in 1..clauses {
        lets.push_str(&format!(
            "LET a{n} = {} ",
            wrapped(&format!("a{}", n - 1), levels)
        ));
    }
    let last = clauses - 1;
    // Exactly at the limit: read, copied, measured and returned.
    let rows = run(format!("{lets}RETURN a{last}"));
    let mut value = &rows[0];
    for _ in 0..MAX_VALUE_DEPTH {
        value = &value[0];
    }
    assert_eq!(value, &json!(1));
    // One level more may be built and returned, but not read again.
    let rows = run(format!("{lets}RETURN [a{last}]"));
    assert!(rows[0][0].is_array());
    let error = run_error(format!("{lets}LET over = [a{last}] RETURN over"));
    assert!(error.contains("value nesting exceeds"), "{error}");
    // Reading a shallow part of a value that is too deep is fine.
    let rows = run(format!(
        "{lets}LET over = {{deep: [a{last}], flat: 5}} RETURN over.flat"
    ));
    assert_eq!(rows, vec![json!(5)]);
}

#[test]
fn a_value_is_no_deeper_once_it_is_expanded() {
    let mut deep = json!(1);
    for _ in 0..MAX_VALUE_DEPTH + 1 {
        deep = json!([deep]);
    }
    let binds = HashMap::from([("v".to_string(), deep.clone())]);
    // Each element is within the limit, the list around them is new.
    let rows = run_with("RETURN @v[*]".into(), binds.clone()).unwrap();
    assert_eq!(rows, std::slice::from_ref(&deep));
    let error = run_with("LET x = @v[*] RETURN x".into(), binds).unwrap_err();
    assert!(error.contains("value nesting exceeds"), "{error}");
    let binds = HashMap::from([("v".to_string(), json!([deep]))]);
    let error = run_with("RETURN @v[*]".into(), binds.clone()).unwrap_err();
    assert!(error.contains("value nesting exceeds"), "{error}");
    let query = format!("RETURN @v{}", "[*]".repeat(MAX_EXPRESSION_DEPTH - 2));
    assert_eq!(run_with(query, binds).unwrap().len(), 1);
}

#[test]
fn deep_inputs_from_outside_the_query_are_refused_when_read() {
    let mut deep = json!(1);
    for _ in 0..MAX_VALUE_DEPTH + 1 {
        deep = json!([deep]);
    }
    let binds = HashMap::from([("v".to_string(), deep)]);
    let error = run_with("RETURN @v".into(), binds.clone()).unwrap_err();
    assert!(error.contains("value nesting exceeds"), "{error}");
    let error = run_with("FOR x IN @v RETURN 1".into(), binds).unwrap_err();
    assert!(error.contains("value nesting exceeds"), "{error}");
    // A stored document deeper than the limit: its shallow fields still read.
    assert_eq!(run("FOR d IN deep RETURN d.n".into()), vec![json!(1)]);
    let error = run_error("FOR d IN deep RETURN d".into());
    assert!(error.contains("value nesting exceeds"), "{error}");
    let error = run_error("FOR d IN deep RETURN d.pit".into());
    assert!(error.contains("value nesting exceeds"), "{error}");
}

/// The claim behind the limits, for the shapes of this file: an optimized
/// build runs the worst accepted ones in half the server's worker stack.
#[cfg(not(debug_assertions))]
#[test]
fn worst_accepted_shapes_fit_in_half_the_server_stack_when_optimized() {
    let levels = MAX_EXPRESSION_NESTING;
    let mut lets = format!("LET a0 = {} ", wrapped("1", levels));
    for n in 1..MAX_VALUE_DEPTH / levels {
        lets.push_str(&format!(
            "LET a{n} = {} ",
            wrapped(&format!("a{}", n - 1), levels)
        ));
    }
    let last = MAX_VALUE_DEPTH / levels - 1;
    for query in [
        format!("RETURN {{a: 1}}{}", ".a".repeat(MAX_EXPRESSION_DEPTH - 1)),
        format!(
            "LET insert = 1 RETURN insert{}",
            " + insert".repeat(MAX_EXPRESSION_DEPTH)
        ),
        format!("{lets}RETURN {}", wrapped(&format!("a{last}"), levels)),
        format!(
            "{lets}RETURN a{last}{}",
            "[*]".repeat(MAX_EXPRESSION_DEPTH - 2)
        ),
    ] {
        on_stack(1024, move || {
            parse_and_execute(&query, &dataset(), &HashMap::new()).unwrap();
        });
    }
}
