//! A mutation's RETURN runs after the write, but a subquery in it would be
//! lifted before the write and could not see NEW or OLD; it is refused with
//! its own diagnostic. Subqueries before the mutation keep working. Also:
//! a bind variable is one token.

use cognigraph_query::{parse_and_plan, parse_query};

fn refused(query: &str) -> String {
    parse_and_plan(query)
        .map(|_| ())
        .expect_err(query)
        .to_string()
}

#[test]
fn a_subquery_in_a_mutations_return_is_refused() {
    for query in [
        r#"INSERT {a:1} INTO docs RETURN LENGTH((FOR d IN docs RETURN 1))"#,
        r#"UPDATE "k" WITH {v:1} IN docs RETURN (FOR x IN refs FILTER x.to == NEW._id RETURN x)"#,
        r#"REPLACE "k" WITH {v:1} IN docs RETURN {new: NEW, refs: (FOR x IN refs RETURN x)}"#,
        r#"REMOVE "k" IN docs RETURN [OLD, (FOR x IN refs RETURN x)]"#,
        r#"UPSERT {_key:"k"} INSERT {_key:"k"} UPDATE {v:2} IN docs RETURN (FOR x IN refs RETURN x)"#,
        r#"FOR d IN docs UPDATE d WITH {v:1} IN docs RETURN LENGTH((FOR x IN refs RETURN x))"#,
    ] {
        let error = refused(query);
        assert!(
            error.contains("a subquery in a mutation's RETURN"),
            "{query}: {error}"
        );
        assert!(
            error.contains("NEW") && error.contains("OLD"),
            "{query}: {error}"
        );
    }
}

#[test]
fn subqueries_before_the_mutation_and_plain_returns_still_plan() {
    for query in [
        r#"FOR seed IN [1] LET n = LENGTH((FOR d IN docs RETURN 1)) INSERT {n: n} INTO docs RETURN NEW"#,
        r#"FOR d IN docs FILTER LENGTH((FOR x IN refs FILTER x.to == d._id RETURN x)) == 0 REMOVE d IN docs RETURN OLD"#,
        r#"INSERT {a:1} INTO docs RETURN {new: NEW, size: LENGTH([1, 2])}"#,
        r#"FOR d IN docs RETURN (FOR x IN refs FILTER x.to == d._id RETURN x)"#,
    ] {
        parse_and_plan(query).unwrap_or_else(|e| panic!("{query}: {e}"));
    }
}

#[test]
fn a_bind_variable_is_one_token() {
    for query in [
        "FOR d IN docs FILTER d.x == @ n RETURN d",
        "FOR d IN docs LIMIT @ n RETURN d",
        "FOR d IN docs RETURN @\tn",
    ] {
        assert!(parse_query(query).is_err(), "{query} parsed");
    }
    let ast = parse_query("FOR d IN docs FILTER d.x == @n LIMIT @m RETURN d").unwrap();
    assert_eq!(ast.bind_vars, vec!["m".to_string(), "n".to_string()]);
}
