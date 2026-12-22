//! A null operand makes arithmetic null, as a wrong argument makes a
//! function null and a null comparison false, so one document without a field
//! does not fail the query. An operand that is neither null nor a number is
//! still a type error, whatever stands on the other side.

use std::collections::HashMap;

use cognigraph_query::{ExecutionError, InMemoryDataset, parse_and_execute};
use serde_json::{Value, json};

fn data() -> InMemoryDataset {
    InMemoryDataset::new().with_collection(
        "items",
        vec![
            json!({"_key": "a", "price": 10, "qty": 2}),
            json!({"_key": "b", "qty": 3}),
            json!({"_key": "c", "price": null, "qty": 4}),
            json!({"_key": "d", "price": 2.5, "qty": 4}),
        ],
    )
}

fn run(query: &str) -> Result<Vec<Value>, ExecutionError> {
    parse_and_execute(query, &data(), &HashMap::new())
}

fn one(expr: &str) -> Result<Value, ExecutionError> {
    run(&format!("RETURN {expr}")).map(|mut rows| rows.remove(0))
}

#[test]
fn a_null_operand_gives_null() {
    for expr in [
        "null + 1",
        "1 + null",
        "null - 1",
        "1 - null",
        "null * 2",
        "2 * null",
        "null / 2",
        "2 / null",
        "null / 0",
        "null + null",
        "-null",
        "- - null",
        "-(null + 1)",
        "1 + 2 * null",
        "(1 + null) * 0",
        "null * 1.5",
        "18446744073709551615 + null",
    ] {
        assert_eq!(one(expr), Ok(Value::Null), "{expr}");
    }
}

#[test]
fn any_other_operand_is_still_a_type_error() {
    for wrong in ["\"a\"", "\"1\"", "true", "[1]", "{}"] {
        for expr in [
            format!("{wrong} + 1"),
            format!("1 * {wrong}"),
            format!("{wrong} - null"),
            format!("null / {wrong}"),
            format!("-{wrong}"),
        ] {
            assert_eq!(one(&expr), Err(ExecutionError::ExpectedNumber), "{expr}");
        }
    }
}

#[test]
fn a_document_without_the_field_does_not_fail_the_query() {
    assert_eq!(
        run("FOR d IN items SORT d._key RETURN d.price * d.qty"),
        Ok(vec![json!(20), json!(null), json!(null), json!(10.0)])
    );
    assert_eq!(
        run("FOR d IN items FILTER d.price * d.qty > 15 RETURN d._key"),
        Ok(vec![json!("a")])
    );
    assert_eq!(
        run("FOR d IN items SORT -d.price, d._key RETURN d._key"),
        Ok(vec![json!("b"), json!("c"), json!("a"), json!("d")])
    );
    assert_eq!(
        run("FOR d IN items COLLECT AGGREGATE total = SUM(d.price * d.qty) RETURN total"),
        Ok(vec![json!(30.0)])
    );
    // A default is written, not assumed.
    assert_eq!(
        run("FOR d IN items SORT d._key RETURN COALESCE(d.price, 0) * d.qty"),
        Ok(vec![json!(20), json!(0), json!(0), json!(10.0)])
    );
}
