//! EXPLAIN and EXPLAIN ANALYZE name the index an equality reads instead
//! of scanning (unique or not), and say nothing when the backend scans.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend, IndexDef, IndexType};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

async fn seeded() -> NativeBackend {
    let backend = NativeBackend::new();
    backend
        .ensure_collection("people", CollectionType::Document)
        .await
        .unwrap();
    for (fields, unique) in [(&["email"][..], true), (&["team"][..], false)] {
        backend
            .ensure_index(
                "people",
                &IndexDef {
                    index_type: IndexType::Persistent,
                    fields: fields.iter().map(|f| f.to_string()).collect(),
                    unique,
                    sparse: false,
                    name: None,
                },
            )
            .await
            .unwrap();
    }
    for i in 0..3 {
        backend
            .create_document(
                "people",
                json!({"_key": format!("p{i}"), "email": format!("p{i}@x"), "team": i}),
            )
            .await
            .unwrap();
    }
    backend
}

async fn sources(backend: &NativeBackend, query: &str, binds: Value) -> Vec<Value> {
    let binds: HashMap<String, Value> = serde_json::from_value(binds).unwrap();
    let report = backend.query(query, binds).await.unwrap();
    report[0]["sources"].as_array().unwrap().clone()
}

#[tokio::test]
async fn explain_names_the_index_an_equality_reads() {
    let backend = seeded().await;
    let lookup = |sources: &[Value]| sources[0].get("lookup").cloned();

    let found = sources(
        &backend,
        r#"EXPLAIN FOR p IN people FILTER p.email == "p1@x" RETURN p"#,
        json!({}),
    )
    .await;
    assert_eq!(
        lookup(&found),
        Some(json!({"index": "email_unique", "field": "email"}))
    );

    let by_key = sources(
        &backend,
        r#"EXPLAIN FOR p IN people FILTER p._key == "p2" RETURN p"#,
        json!({}),
    )
    .await;
    assert_eq!(
        lookup(&by_key),
        Some(json!({"index": "primary", "field": "_key"}))
    );

    // A bind variable is described before its value is known.
    let bound = sources(
        &backend,
        "EXPLAIN FOR p IN people FILTER p.email == @mail RETURN p",
        json!({}),
    )
    .await;
    assert_eq!(
        lookup(&bound),
        Some(json!({"index": "email_unique", "field": "email"}))
    );

    // A single-field non-unique index answers an equality too.
    let by_team = sources(
        &backend,
        "EXPLAIN FOR p IN people FILTER p.team == 1 RETURN p",
        json!({}),
    )
    .await;
    assert_eq!(
        lookup(&by_team),
        Some(json!({"index": "team_idx", "field": "team"}))
    );

    // So does either kind of index for a range.
    for (range, index, field) in [
        ("p.team > 1", "team_idx", "team"),
        (r#"p.email > "p""#, "email_unique", "email"),
    ] {
        let query = format!("EXPLAIN FOR p IN people FILTER {range} RETURN p");
        assert_eq!(
            lookup(&sources(&backend, &query, json!({})).await),
            Some(json!({"index": index, "field": field})),
            "{query}"
        );
    }

    for scan in [
        "EXPLAIN FOR p IN people FILTER p.team != 1 RETURN p",
        "EXPLAIN FOR p IN people FILTER p.team > null RETURN p",
        "EXPLAIN FOR p IN people FILTER p.email == null RETURN p",
        "EXPLAIN FOR p IN people RETURN p",
        r#"EXPLAIN FOR p IN nobody FILTER p._key == "x" RETURN p"#,
    ] {
        assert_eq!(
            lookup(&sources(&backend, scan, json!({})).await),
            None,
            "{scan}"
        );
    }
}

#[tokio::test]
async fn analyze_reports_the_lookup_for_the_bound_value() {
    let backend = seeded().await;
    let query = "EXPLAIN ANALYZE FOR p IN people FILTER p.email == @mail RETURN p";
    let indexed = sources(&backend, query, json!({"mail": "p1@x"})).await;
    assert_eq!(
        indexed[0]["lookup"],
        json!({"index": "email_unique", "field": "email"})
    );
    assert_eq!(indexed[0]["rows"], json!(1));
    // Bound to null the same query scans, and ANALYZE says so.
    let scanned = sources(&backend, query, json!({"mail": null})).await;
    assert_eq!(scanned[0].get("lookup"), None);
}

#[tokio::test]
async fn a_lookup_in_a_subquery_is_reported_on_its_own_source() {
    let backend = seeded().await;
    let found = sources(
        &backend,
        r#"EXPLAIN FOR t IN [1, 2] LET who = (FOR p IN people FILTER p.email == "p1@x" RETURN p._key) RETURN who"#,
        json!({}),
    )
    .await;
    let people: Vec<&Value> = found
        .iter()
        .filter(|s| s["collection"] == json!("people"))
        .collect();
    assert_eq!(people.len(), 1, "{found:?}");
    assert_eq!(
        people[0]["lookup"],
        json!({"index": "email_unique", "field": "email"})
    );
    assert!(
        found
            .iter()
            .filter(|s| s["collection"] != json!("people"))
            .all(|s| s.get("lookup").is_none())
    );
}

/// `IN` reads the listed values from the index an equality reads, and
/// EXPLAIN says so.
#[tokio::test]
async fn explain_names_the_index_a_list_reads() {
    let backend = seeded().await;
    let lookup = |sources: &[Value]| sources[0].get("lookup").cloned();
    for query in [
        r#"EXPLAIN FOR p IN people FILTER p._key IN ["p1", "p2"] RETURN p"#,
        "EXPLAIN FOR p IN people FILTER p._key IN @keys RETURN p",
    ] {
        assert_eq!(
            lookup(&sources(&backend, query, json!({})).await),
            Some(json!({"index": "primary", "field": "_key"})),
            "{query}"
        );
    }
    // EXPLAIN ANALYZE decides for the bound value.
    let bound_list = sources(
        &backend,
        "EXPLAIN ANALYZE FOR p IN people FILTER p._key IN @keys RETURN p",
        json!({"keys": ["p1"]}),
    )
    .await;
    assert_eq!(
        lookup(&bound_list),
        Some(json!({"index": "primary", "field": "_key"}))
    );
    // A bound value that is not a list matches nothing and is not a lookup.
    let bound_text = sources(
        &backend,
        "EXPLAIN ANALYZE FOR p IN people FILTER p._key IN @keys RETURN p",
        json!({"keys": "p1"}),
    )
    .await;
    assert_eq!(lookup(&bound_text), None);
    for (query, index, field) in [
        (
            r#"EXPLAIN FOR p IN people FILTER p.email IN ["p1@x"] RETURN p"#,
            "email_unique",
            "email",
        ),
        (
            "EXPLAIN FOR p IN people FILTER p.team IN @teams RETURN p",
            "team_idx",
            "team",
        ),
    ] {
        assert_eq!(
            lookup(&sources(&backend, query, json!({})).await),
            Some(json!({ "index": index, "field": field })),
            "{query}"
        );
    }
    for scan in [
        r#"EXPLAIN FOR p IN people FILTER p.email IN "p1@x" RETURN p"#,
        r#"EXPLAIN FOR p IN people FILTER p.name IN ["x"] RETURN p"#,
        r#"EXPLAIN FOR p IN nobody FILTER p._key IN ["x"] RETURN p"#,
    ] {
        assert_eq!(
            lookup(&sources(&backend, scan, json!({})).await),
            None,
            "{scan}"
        );
    }
    let rows = backend
        .query(
            r#"FOR p IN people FILTER p._key IN ["p2", "p0", "p9"] RETURN p._key"#,
            HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(rows, vec![json!("p0"), json!("p2")]);
}
