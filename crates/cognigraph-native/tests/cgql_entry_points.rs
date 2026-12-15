//! Which CGQL entry points read, write or only plan, as the CGQL reference
//! states: the in-memory reference executor never writes, a backend writes
//! only in `ReadWrite` mode, and plain `EXPLAIN` of a write runs nothing.

use std::collections::HashMap;

use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use cognigraph_query::{
    ExecutionError, InMemoryDataset, PlanError, QueryMode, parse_and_execute,
    parse_and_execute_backend, parse_and_execute_backend_with_mode,
};
use serde_json::{Value, json};

const READ: &str = "FOR d IN c RETURN d._key";
const WRITE: &str = r#"INSERT {_key: "a"} INTO c RETURN NEW._key"#;
const EXPLAIN: &str = r#"EXPLAIN INSERT {_key: "a"} INTO c"#;
const ANALYZE: &str = r#"EXPLAIN ANALYZE INSERT {_key: "a"} INTO c"#;

fn is_plan(rows: &[Value]) -> bool {
    rows.len() == 1 && rows[0]["analyze"] != json!(true) && rows[0].is_object()
}

#[test]
fn the_in_memory_executor_reads_and_plans_but_never_writes() {
    let dataset = InMemoryDataset::new().with_collection("c", vec![json!({"_key": "z"})]);
    let run = |query| parse_and_execute(query, &dataset, &HashMap::new());
    assert_eq!(run(READ), Ok(vec![json!("z")]));
    assert_eq!(run(WRITE), Err(ExecutionError::MutationUnsupported));
    assert!(is_plan(&run(EXPLAIN).unwrap()));
    assert!(matches!(
        run(ANALYZE),
        Err(ExecutionError::Plan(PlanError::Validation(_)))
    ));
    assert_eq!(run(READ), Ok(vec![json!("z")]));
}

#[tokio::test]
async fn a_backend_writes_only_in_read_write_mode() {
    let backend = NativeBackend::new();
    backend
        .create_document("c", json!({"_key": "z"}))
        .await
        .unwrap();
    let vars = HashMap::new();
    let run = |query, mode| parse_and_execute_backend_with_mode(query, &backend, &vars, mode);

    assert_eq!(
        parse_and_execute_backend(WRITE, &backend, &vars).await,
        Err(ExecutionError::MutationNotAllowed)
    );
    for mode in [QueryMode::ReadOnly, QueryMode::ReadWrite] {
        assert!(is_plan(&run(EXPLAIN, mode).await.unwrap()));
        assert!(matches!(
            run(ANALYZE, mode).await,
            Err(ExecutionError::Plan(PlanError::Validation(_)))
        ));
        assert_eq!(run(READ, mode).await, Ok(vec![json!("z")]));
    }
    assert_eq!(run(WRITE, QueryMode::ReadWrite).await, Ok(vec![json!("a")]));
    assert_eq!(
        run(READ, QueryMode::ReadOnly).await,
        Ok(vec![json!("a"), json!("z")])
    );
}
