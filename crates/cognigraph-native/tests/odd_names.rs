//! Collections and fields whose names only a quoted name can spell, through
//! the store: written, filtered by an index and without one, projected, joined,
//! updated and removed.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend, IndexDef, IndexType};
use cognigraph_native::NativeBackend;
use cognigraph_query::{QueryMode, parse_and_execute_backend_with_mode};
use serde_json::{Value, json};

async fn run(backend: &NativeBackend, query: &str) -> Vec<Value> {
    parse_and_execute_backend_with_mode(query, backend, &HashMap::new(), QueryMode::ReadWrite)
        .await
        .unwrap_or_else(|e| panic!("{query}: {e}"))
}

async fn index(backend: &NativeBackend, collection: &str, field: &str) {
    let index = IndexDef {
        index_type: IndexType::Persistent,
        fields: vec![field.to_string()],
        unique: false,
        sparse: false,
        name: None,
    };
    backend.ensure_index(collection, &index).await.unwrap();
}

const NAMES: [&str; 6] = ["my-items", "2026 orders", "for", "a.b", "Zoë", "tick`s"];

#[tokio::test]
async fn every_storable_name_is_written_read_and_removed() {
    let backend = NativeBackend::new();
    for name in NAMES {
        backend
            .ensure_collection(name, CollectionType::Document)
            .await
            .unwrap();
        let q = format!("`{}`", name.replace('`', "``"));
        run(
            &backend,
            &format!("INSERT {{ _key: \"1\", {q}: 1, n: {{ {q}: [5, 6] }} }} INTO {q}"),
        )
        .await;
        for filter in [
            format!("d.{q} == 1"),
            format!("d.n.{q}[1] == 6"),
            format!("d.n[\"{name}\"][-1] == 6"),
            format!("d.{q} IN [1, 2]"),
            format!("NOT d.{q} > 1"),
        ] {
            let query = format!("FOR d IN {q} FILTER {filter} RETURN [d.{q}, d[\"{name}\"], d.n]");
            assert_eq!(
                run(&backend, &query).await,
                [json!([1, 1, { name: [5, 6] }])],
                "{query}"
            );
        }
        for (write, expected) in [
            (format!("UPDATE \"1\" WITH {{ {q}: 2 }} IN {q}"), json!(2)),
            (
                format!("REPLACE \"1\" WITH {{ \"{name}\": 3 }} IN {q}"),
                json!(3),
            ),
            (
                format!("UPSERT {{ {q}: 3 }} INSERT {{ {q}: 0 }} UPDATE {{ {q}: 4 }} IN {q}"),
                json!(4),
            ),
        ] {
            run(&backend, &write).await;
            let read = format!("FOR d IN {q} RETURN d.{q}");
            assert_eq!(run(&backend, &read).await, [expected], "{write}");
        }
        run(&backend, &format!("REMOVE \"1\" IN {q}")).await;
        assert!(
            run(&backend, &format!("FOR d IN {q} RETURN d"))
                .await
                .is_empty()
        );
    }
}

/// `a.b` between backticks is one field. An index on the path `a.b` holds the
/// field `b` inside `a`, which is another one, and must not answer for it.
#[tokio::test]
async fn a_field_with_a_dot_is_not_a_path() {
    let backend = NativeBackend::new();
    backend
        .ensure_collection("c", CollectionType::Document)
        .await
        .unwrap();
    run(
        &backend,
        "FOR r IN [{ _key: \"flat\", `a.b`: 1 }, { _key: \"deep\", a: { b: 1 } }] INSERT r INTO c",
    )
    .await;
    let cases = [
        ("d.`a.b` == 1", "flat"),
        ("d[\"a.b\"] == 1", "flat"),
        ("d.a.b == 1", "deep"),
        ("d[\"a\"][\"b\"] == 1", "deep"),
        ("d.`a`.`b` == 1", "deep"),
    ];
    for indexed in [false, true] {
        if indexed {
            index(&backend, "c", "a.b").await;
        }
        for (filter, key) in cases {
            let query = format!("FOR d IN c FILTER {filter} RETURN [d._key, d.`a.b`, d.a]");
            let expected = match key {
                "flat" => json!(["flat", 1, null]),
                _ => json!(["deep", null, { "b": 1 }]),
            };
            assert_eq!(run(&backend, &query).await, [expected], "{indexed} {query}");
        }
    }
    let query =
        "FOR x IN c FOR y IN c FILTER y.`a.b` == x.a.b AND x._key == \"deep\" RETURN y._key";
    assert_eq!(run(&backend, query).await, [json!("flat")]);
}

#[tokio::test]
async fn an_index_on_a_quoted_field_answers_its_filter() {
    let backend = NativeBackend::new();
    backend
        .ensure_collection("my-items", CollectionType::Document)
        .await
        .unwrap();
    index(&backend, "my-items", "first-name").await;
    for filter in ["d.`first-name` == \"Ann\"", "\"Ann\" == d[\"first-name\"]"] {
        let query = format!("EXPLAIN FOR d IN `my-items` FILTER {filter} RETURN d");
        let plan = run(&backend, &query).await;
        assert_eq!(
            plan[0]["sources"][0]["lookup"]["field"], "first-name",
            "{plan:?}"
        );
    }
}

/// `OLD` and `NEW` are read only when the `RETURN` names them, and an index
/// can be the only place that does.
#[tokio::test]
async fn an_index_reads_the_document_before_and_after_a_write() {
    let backend = NativeBackend::new();
    run(&backend, "INSERT { _key: \"1\", n: 1 } INTO c").await;
    let write = "UPDATE \"1\" WITH { n: 2 } IN c RETURN ";
    for (returned, expected) in [
        ("[\"a\", \"b\", \"c\"][NEW.n]", "c"),
        ("[\"a\", \"b\", \"c\"][OLD.n]", "c"),
    ] {
        let query = format!("{write}{returned}");
        assert_eq!(run(&backend, &query).await, [json!(expected)], "{query}");
    }
}
