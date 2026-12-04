//! CG-278: inside a subquery a clause keyword ends a chain as it does at the
//! top level, and nothing else about the depth limits changes.

use std::collections::HashMap;

use cognigraph_query::{
    InMemoryDataset, MAX_EXPRESSION_DEPTH, MAX_QUERY_BYTES, parse_and_execute, parse_query,
};
use serde_json::{Value, json};

fn on_stack<T: Send + 'static>(kib: usize, work: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .name("cgql-subquery".into())
        .stack_size(kib * 1024)
        .spawn(work)
        .unwrap()
        .join()
        .unwrap()
}

/// Accepted queries get 8 MiB: an unoptimized build uses several times the
/// stack per level that the limits are sized for.
fn run(query: String) -> Vec<Value> {
    assert!(query.len() <= MAX_QUERY_BYTES, "{} bytes", query.len());
    on_stack(8 * 1024, move || {
        let data = InMemoryDataset::new()
            .with_collection("docs", vec![json!({"_id": "docs/a", "n": 1, "filter": 2})]);
        parse_and_execute(&query, &data, &HashMap::new())
            .unwrap_or_else(|error| panic!("{error}: {}", &query[..query.len().min(120)]))
    })
}

/// A refusal must come back on far less than the server's 2 MiB.
fn refused(query: String) -> String {
    assert!(query.len() <= MAX_QUERY_BYTES, "{} bytes", query.len());
    on_stack(256, move || parse_query(&query).unwrap_err().to_string())
}

#[test]
fn many_small_clauses_in_a_subquery_are_not_one_deep_expression() {
    let filters = "FILTER d.n == 1 ".repeat(3_000);
    assert_eq!(
        run(format!(
            "LET a = (FOR d IN docs {filters}RETURN d.n) RETURN a"
        )),
        vec![json!([1])]
    );
    let lets: String = (0..2_000).map(|n| format!("LET v{n} = d.n + 1 ")).collect();
    assert_eq!(
        run(format!(
            "LET a = (FOR d IN docs {lets}RETURN v1999) RETURN a"
        )),
        vec![json!([2.0])]
    );
    // In expression position, where the parser lifts it into a LET.
    let filters = "FILTER d.n == 1 ".repeat(1_000);
    assert_eq!(
        run(format!("RETURN LENGTH((FOR d IN docs {filters}RETURN 1))")),
        vec![json!(1)]
    );
    // Two levels, each with more clauses than the depth limit.
    let inner = "FILTER d.n == 1 ".repeat(300);
    let outer = "FILTER LENGTH(b) == 1 ".repeat(300);
    assert_eq!(
        run(format!(
            "LET a = (LET b = (FOR d IN docs {inner}RETURN d.n) {outer}RETURN b) RETURN a"
        )),
        vec![json!([[1]])]
    );
    // Keyword-named fields and a keyword-named variable after real clause
    // keywords, three hundred times.
    let filters = "FILTER d.filter == 2 FILTER insert == 2 ".repeat(150);
    assert_eq!(
        run(format!(
            "LET a = (FOR d IN docs LET insert = d.filter {filters}RETURN insert) RETURN a"
        )),
        vec![json!([2])]
    );
}

#[test]
fn every_clause_of_a_subquery_may_carry_a_long_chain() {
    let chain = " + 1".repeat(200);
    let lets: String = (0..40).map(|n| format!("LET v{n} = d.n{chain} ")).collect();
    assert_eq!(
        run(format!(
            "LET r = (FOR d IN docs {lets}FILTER d.n{chain} > 0 SORT d.n{chain} DESC \
             LIMIT 1 RETURN v39{chain}) RETURN r"
        )),
        vec![json!([401.0])]
    );
    assert_eq!(
        run(format!(
            "LET r = (FOR d IN docs COLLECT k = d.n{chain} AGGREGATE s = SUM(d.n{chain}) \
             RETURN k{chain}) RETURN r"
        )),
        vec![json!([401.0])]
    );
    assert_eq!(
        run(format!(
            "LET r = (FOR d IN docs COLLECT WITH COUNT INTO total RETURN total{chain}) RETURN r"
        )),
        vec![json!([201.0])]
    );
    assert_eq!(
        run(format!(
            "LET r = (FOR d IN docs COLLECT k = d.n{chain} INTO g = d.n{chain} \
             RETURN LENGTH(g){chain}) RETURN r"
        )),
        vec![json!([201.0])]
    );
    // A traversal inside a subquery parses; its edge collection follows the
    // start expression with no keyword between them.
    let query = format!(
        "LET r = (FOR v, e IN 1..2 OUTBOUND CONCAT(\"docs/\", \"a\"){chain} edges \
         FILTER v.n{chain} > 0 RETURN e.n{chain}) RETURN r"
    );
    on_stack(8 * 1024, move || {
        parse_query(&query).unwrap_or_else(|error| panic!("{error}"))
    });
}

/// One clause of a subquery at the limit, and one operator past it. The
/// `=` of the LET and the bracket of the subquery count as before.
#[test]
fn one_clause_of_a_subquery_is_bounded_exactly_as_before() {
    let at_limit = MAX_EXPRESSION_DEPTH - 2;
    assert_eq!(
        run(format!(
            "LET a = (RETURN 1{}) RETURN a",
            " + 1".repeat(at_limit)
        )),
        vec![json!([at_limit as f64 + 1.0])]
    );
    let error = refused(format!(
        "LET a = (RETURN 1{}) RETURN a",
        " + 1".repeat(at_limit + 1)
    ));
    assert!(error.contains("depth exceeds"), "{error}");
    // Not the first clause either.
    let error = refused(format!(
        "LET a = (FOR d IN docs FILTER d.n == 1 FILTER d.n{} > 0 RETURN 1) RETURN a",
        " + 1".repeat(at_limit + 1)
    ));
    assert!(error.contains("depth exceeds"), "{error}");
}

const HOSTILE_TERMS: usize = 10_000;

#[test]
fn deep_chains_inside_a_subquery_are_still_refused() {
    for keyword in ["for", "FILTER", "let", "return", "insert", "with", "into"] {
        for (shape, body) in [
            ("plain", " + 1".repeat(HOSTILE_TERMS)),
            (
                "keyword operand",
                format!(" + {keyword} + 1").repeat(HOSTILE_TERMS),
            ),
            (
                "bind variable",
                format!(" + @{keyword}").repeat(HOSTILE_TERMS),
            ),
            ("field", format!(" + d.{keyword}").repeat(HOSTILE_TERMS)),
            ("call", format!(" + {keyword}(1)").repeat(HOSTILE_TERMS)),
            ("logical", format!(" AND {keyword}").repeat(HOSTILE_TERMS)),
            (
                "after a unary minus",
                format!(" * -{keyword}").repeat(HOSTILE_TERMS),
            ),
        ] {
            for query in [
                format!("LET a = (RETURN 1{body}) RETURN a"),
                format!("LET a = (FOR d IN docs FILTER 1{body} RETURN 1) RETURN a"),
                format!("LET a = (FOR d IN docs RETURN DISTINCT {keyword}{body}) RETURN a"),
                format!("RETURN LENGTH((FOR d IN docs SORT 1{body} DESC RETURN 1))"),
                format!("LET a = (LET b = (RETURN 1{body}) RETURN b) RETURN a"),
            ] {
                let error = refused(query);
                assert!(
                    error.contains("depth exceeds"),
                    "{keyword}, {shape}: {error}"
                );
            }
        }
        // The conditional nests the grammar itself.
        for query in [
            format!(
                "LET a = (RETURN {}1) RETURN a",
                format!("{keyword} ? {keyword} : ").repeat(HOSTILE_TERMS / 2)
            ),
            format!(
                "LET a = (FOR d IN docs FILTER {}1 RETURN 1) RETURN a",
                format!("true ? 1 : {keyword} ? 1 : ").repeat(HOSTILE_TERMS / 2)
            ),
        ] {
            let error = refused(query);
            assert!(error.contains("nesting exceeds"), "{keyword}: {error}");
        }
    }
}

/// A subquery is one operand of the expression around it: its clauses end
/// its own chains, never the chain it stands in.
#[test]
fn a_subquery_does_not_end_the_chain_around_it() {
    let error = refused(format!(
        "RETURN 1{}",
        " + LENGTH((FOR d IN docs FILTER d.n == 1 RETURN 1))".repeat(300)
    ));
    assert!(error.contains("depth exceeds"), "{error}");
    let error = refused(format!(
        "LET a = (RETURN 1{}) RETURN a",
        " + LENGTH((FOR d IN docs FILTER d.n == 1 RETURN 1))".repeat(300)
    ));
    assert!(error.contains("depth exceeds"), "{error}");
    // Within the limit the same shape runs.
    assert_eq!(
        run(format!(
            "RETURN 1{}",
            " + LENGTH((FOR d IN docs FILTER d.n == 1 RETURN 1))".repeat(100)
        )),
        vec![json!(101.0)]
    );
}

/// Outside a subquery a clause keyword between two operands is a syntax
/// error. It must be reported as one, however long the text goes on.
#[test]
fn a_keyword_between_operands_is_an_error_not_a_way_around_the_limit() {
    for keyword in ["FILTER", "RETURN", "LET", "INTO", "for"] {
        for query in [
            format!(
                "RETURN [1{}]",
                format!(" + 1 {keyword} 1").repeat(HOSTILE_TERMS)
            ),
            format!(
                "RETURN {{a: 1{}}}",
                format!(" + 1 {keyword} 1").repeat(HOSTILE_TERMS)
            ),
            format!(
                "RETURN LENGTH(1{})",
                format!(" + 1 {keyword} 1").repeat(HOSTILE_TERMS)
            ),
            format!(
                "RETURN (1{})",
                format!(" + 1 {keyword} 1").repeat(HOSTILE_TERMS)
            ),
            format!(
                "RETURN [{}1]",
                format!("1 {keyword} true ? 1 : ").repeat(HOSTILE_TERMS)
            ),
            format!(
                "RETURN ({}1)",
                format!("- NOT 1 {keyword} ").repeat(HOSTILE_TERMS)
            ),
        ] {
            let error = refused(query);
            assert!(error.starts_with("parse error"), "{keyword}: {error}");
        }
    }
}
