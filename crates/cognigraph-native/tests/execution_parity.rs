//! Cross-engine execution and read replay regressions.
use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use cognigraph_query::{InMemoryDataset, parse_and_execute, parse_and_execute_backend};
use serde_json::{Value, json};
use std::collections::HashMap;

#[tokio::test]
async fn aggregate_cancellation_preserves_integer_remainders() {
    let db = NativeBackend::new();
    let data = InMemoryDataset::new();
    let vars = HashMap::new();
    for arr in [
        "[9007199254740992,-9007199254740992.0,1]",
        "[9007199254740992,-9007199254740992,1]",
        "[9007199254740992.0,-9007199254740992.0,1.0]",
        "[-9007199254740992,9007199254740992.0,-1]",
    ] {
        let sign = if arr.starts_with("[-") { -1.0 } else { 1.0 };
        for q in [
            format!("RETURN [SUM({arr}),AVG({arr})]"),
            format!("FOR n IN {arr} COLLECT k = 1 AGGREGATE s = SUM(n), a = AVG(n) RETURN [s,a]"),
        ] {
            let expected = [json!([sign, sign / 3.0])];
            assert_eq!(
                parse_and_execute(&q, &data, &vars).unwrap(),
                expected,
                "{q}"
            );
            assert_eq!(
                parse_and_execute_backend(&q, &db, &vars).await.unwrap(),
                expected,
                "{q}"
            );
        }
    }
}

#[tokio::test]
async fn correlated_and_literal_starts_distinguish_missing_and_empty_edges() {
    let db = NativeBackend::new();
    let mut data = InMemoryDataset::new();
    let vars = HashMap::new();
    for exists in [false, true] {
        if exists {
            db.ensure_collection("edges", CollectionType::Edge)
                .await
                .unwrap();
            data.insert_collection("edges", vec![]);
        }
        for prefix in ["", "EXPLAIN ANALYZE "] {
            for query in [
                r#"FOR s IN ["v/a"] FOR v IN 1..1 OUTBOUND s edges RETURN v"#,
                r#"FOR v IN 1..1 OUTBOUND "v/a" edges RETURN v"#,
            ] {
                let q = format!("{prefix}{query}");
                for result in [
                    parse_and_execute(&q, &data, &vars),
                    parse_and_execute_backend(&q, &db, &vars).await,
                ] {
                    if exists {
                        let rows = result.unwrap();
                        if prefix.is_empty() {
                            assert!(rows.is_empty());
                        }
                    } else {
                        let error = result.unwrap_err().to_string();
                        assert!(error.contains("edges"), "{error}");
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn document_now_converges_on_replay() {
    let db = NativeBackend::new();
    db.ensure_collection("c", CollectionType::Document)
        .await
        .unwrap();
    let mut rows = vec![];
    for doc in [
        json!({"_key":"a","next":"c/b"}),
        json!({"_key":"b","answer":42}),
    ] {
        let id = db.create_document("c", doc).await.unwrap();
        rows.push(db.get_document("c", &id.key).await.unwrap().unwrap());
    }
    let data = InMemoryDataset::new().with_collection("c", rows);
    let vars = HashMap::new();
    for (query, expected) in [
        (r#"RETURN DOCUMENT(CONCAT("c/", NOW()))"#, Value::Null),
        (r#"RETURN DOCUMENT("c/missing")"#, Value::Null),
        (r#"RETURN DOCUMENT(DOCUMENT("c/a").next).answer"#, json!(42)),
    ] {
        for prefix in ["", "EXPLAIN ANALYZE "] {
            let q = format!("{prefix}{query}");
            for result in [
                parse_and_execute(&q, &data, &vars),
                parse_and_execute_backend(&q, &db, &vars).await,
            ] {
                let rows = result.unwrap();
                if prefix.is_empty() {
                    assert_eq!(rows, std::slice::from_ref(&expected));
                }
            }
        }
    }
}

#[tokio::test]
async fn aggregate_signed_boundary() {
    let db = NativeBackend::new();
    let data = InMemoryDataset::new();
    let vars = HashMap::new();
    // 512 * (2^64 - 1) + 513 = 2^73 + 1, just above the halfway
    // point for doubles immediately above -2^127.
    let low = i128::MIN as f64;
    let delta = (1_i128 << 73) as f64;
    for (number, sum) in [
        (low, low.next_up()),
        (low.next_up(), low.next_up().next_up()),
        (low.next_down(), low.next_down() + delta),
        (-low, -low + delta),
        (-low.next_up(), -low.next_up() + delta),
        (-low.next_down(), -low.next_down() + delta),
    ] {
        let arr = format!("[{}513,{number:.1}]", "18446744073709551615,".repeat(512));
        let expected = [json!([sum, sum / 514.0])];
        for q in [
            format!("RETURN [SUM({arr}),AVG({arr})]"),
            format!("FOR n IN {arr} COLLECT k = 1 AGGREGATE s = SUM(n), a = AVG(n) RETURN [s,a]"),
        ] {
            assert_eq!(
                parse_and_execute(&q, &data, &vars).unwrap(),
                expected,
                "{number}"
            );
            assert_eq!(
                parse_and_execute_backend(&q, &db, &vars).await.unwrap(),
                expected,
                "{number}"
            );
        }
    }
}
