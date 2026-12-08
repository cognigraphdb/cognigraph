use super::*;
use cognigraph_query::ExecutionError;

#[tokio::test]
async fn a_bound_start_that_is_not_a_string_names_the_start_against_a_backend() {
    for (value, got) in [
        (json!(42), "a number"),
        (json!(true), "a boolean"),
        (Value::Null, "null"),
        (json!(["documents/a"]), "an array"),
        (json!({"id": "documents/a"}), "an object"),
    ] {
        let error = parse_and_execute_backend(
            "FOR v IN 1..1 OUTBOUND @start relationships RETURN v",
            &MockBackend,
            &binds([("start", value.clone())]),
        )
        .await
        .unwrap_err();
        assert_eq!(
            error,
            ExecutionError::TraversalStartNotId(got.to_string()),
            "{value}"
        );
    }
}
