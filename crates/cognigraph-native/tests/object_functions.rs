//! `MERGE`, `UNSET` and `KEEP` over stored documents: a field is removed by
//! writing the document back without it, and what the store hands over is what
//! the function needs.

use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend, IndexDef, IndexType};
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use cognigraph_query::{
    ExecutionBudget, ExecutionError, QueryMode, parse_and_execute_backend_with_mode,
    parse_and_execute_backend_with_options,
};
use serde_json::{Value, json};

struct TempDir(std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const STAMP: &str = "2020-01-02T03:04:05Z";

/// The same rows in memory and in each of the persistent modes.
async fn each_mode(dir: &TempDir) -> Vec<(&'static str, NativeBackend)> {
    let open = |name: &str, vectors, storage| {
        NativeBackend::open_with_modes(dir.0.join(name), vectors, storage, 1 << 20).unwrap()
    };
    let backends = vec![
        ("memory", NativeBackend::new()),
        (
            "embedded",
            open("e.redb", VectorMode::Embedded, StorageMode::Resident),
        ),
        (
            "sidecar",
            open("s.redb", VectorMode::Sidecar, StorageMode::Resident),
        ),
        (
            "paged",
            open("p.redb", VectorMode::Sidecar, StorageMode::Paged),
        ),
    ];
    for (_, backend) in &backends {
        seed(backend).await;
    }
    backends
}

fn temp_dir() -> TempDir {
    let dir = TempDir(std::env::temp_dir().join(format!("cg-objects-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&dir.0).unwrap();
    dir
}

async fn seed(backend: &NativeBackend) {
    for (name, kind) in [
        ("people", CollectionType::Document),
        ("knows", CollectionType::Edge),
    ] {
        backend.ensure_collection(name, kind).await.unwrap();
    }
    for doc in [
        json!({"_key": "ada", "created_at": STAMP, "name": "Ada", "old": 1,
               "meta": {"x": 1, "old": {"deep": 2}}, "embedding": [1.0, 0.5]}),
        json!({"_key": "bob", "created_at": STAMP, "name": "Bob", "old": null, "extra": [1]}),
        json!({"_key": "eve", "created_at": STAMP, "nick": "E"}),
    ] {
        backend.create_document("people", doc).await.unwrap();
    }
    let edge = json!({"_key": "k", "_from": "people/ada", "_to": "people/bob", "old": 1,
                      "relation_type": "met", "confidence": 0.25, "since": 1999});
    backend.create_edge("knows", edge).await.unwrap();
}

async fn write(backend: &NativeBackend, query: &str) -> Result<Vec<Value>, ExecutionError> {
    parse_and_execute_backend_with_mode(query, backend, &HashMap::new(), QueryMode::ReadWrite).await
}

async fn run(backend: &NativeBackend, query: &str) -> Vec<Value> {
    write(backend, query)
        .await
        .unwrap_or_else(|e| panic!("{query}: {e}"))
}

async fn stored(backend: &NativeBackend, collection: &str) -> Value {
    backend.export_json().await.unwrap()["collections"][collection]["documents"].clone()
}

/// `rows` without the time of the last write, which has to be a new one.
fn without_updated_at(mut documents: Value) -> Value {
    for doc in documents.as_object_mut().unwrap().values_mut() {
        doc.as_object_mut().unwrap().remove("updated_at");
    }
    documents
}

#[tokio::test]
async fn replace_with_unset_removes_the_field_and_nothing_else() {
    let dir = temp_dir();
    for (mode, backend) in each_mode(&dir).await {
        let before = stored(&backend, "people").await;
        let returned = run(
            &backend,
            "FOR p IN people REPLACE p._key WITH UNSET(p, \"old\") IN people \
             RETURN [HAS(OLD, \"old\"), HAS(NEW, \"old\"), NEW._id, NEW.created_at]",
        )
        .await;
        assert_eq!(
            returned,
            [
                json!([true, false, "people/ada", STAMP]),
                json!([true, false, "people/bob", STAMP]),
                json!([false, false, "people/eve", STAMP]),
            ],
            "{mode}"
        );
        let after = stored(&backend, "people").await;
        for key in ["ada", "bob", "eve"] {
            assert_ne!(
                after[key]["updated_at"], before[key]["updated_at"],
                "{mode} {key}"
            );
        }
        let mut wanted = without_updated_at(before);
        for doc in wanted.as_object_mut().unwrap().values_mut() {
            doc.as_object_mut().unwrap().remove("old");
        }
        // The embedding, which no read returns, is still there.
        assert_eq!(wanted["ada"]["embedding"], json!([1.0, 0.5]));
        assert_eq!(without_updated_at(after), wanted, "{mode}");
    }
}

#[tokio::test]
async fn an_edge_keeps_its_ends() {
    let dir = temp_dir();
    for (mode, backend) in each_mode(&dir).await {
        run(
            &backend,
            "FOR e IN knows REPLACE e._key WITH UNSET(e, \"old\", [\"since\"]) IN knows",
        )
        .await;
        let edge = without_updated_at(stored(&backend, "knows").await)["k"].clone();
        for (field, value) in [
            ("_key", json!("k")),
            ("_id", json!("knows/k")),
            ("_from", json!("people/ada")),
            ("_to", json!("people/bob")),
            ("relation_type", json!("met")),
            ("confidence", json!(0.25)),
        ] {
            assert_eq!(edge[field], value, "{mode} {field}");
        }
        assert!(
            edge.get("old").is_none() && edge.get("since").is_none(),
            "{mode}: {edge}"
        );
        assert_eq!(
            run(
                &backend,
                "FOR v, e IN 1..1 OUTBOUND \"people/ada\" knows RETURN [v.name, e.confidence]"
            )
            .await,
            [json!(["Bob", 0.25])],
            "{mode}"
        );
        // Without its ends it is not an edge, and stays as it is.
        let kept = stored(&backend, "knows").await;
        let error = write(
            &backend,
            "FOR e IN knows REPLACE e._key WITH UNSET(e, \"_to\") IN knows",
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("edge missing _to"),
            "{mode}: {error}"
        );
        assert_eq!(stored(&backend, "knows").await, kept, "{mode}");
    }
}

/// A read has a marker in place of the embedding, so that is what to unset.
#[tokio::test]
async fn an_embedding_goes_with_its_marker() {
    let dir = temp_dir();
    for (mode, backend) in each_mode(&dir).await {
        for (name, stays) in [("embedding", true), ("_vector", false)] {
            let query = format!(
                "REPLACE \"ada\" WITH UNSET(p, \"{name}\") IN people RETURN HAS(NEW, \"_vector\")"
            );
            let query = format!("FOR p IN people FILTER p._key == \"ada\" {query}");
            assert_eq!(run(&backend, &query).await, [json!(stays)], "{mode} {name}");
            let ada = stored(&backend, "people").await["ada"].clone();
            assert_eq!(
                ada.get("embedding").is_some(),
                stays,
                "{mode} {name}: {ada}"
            );
            assert_eq!(ada["name"], json!("Ada"), "{mode} {name}");
        }
    }
}

/// A name that is missing gives null, which is no document: the statement
/// fails and does not report a field removed that is still there.
#[tokio::test]
async fn a_name_that_is_missing_writes_nothing() {
    let dir = temp_dir();
    for (mode, backend) in each_mode(&dir).await {
        let before = stored(&backend, "people").await;
        for with in [
            "UNSET(p, p.missing)",
            "UNSET(p, [\"old\", p.missing])",
            "KEEP(p, 1)",
            "MERGE(p, p.missing)",
        ] {
            let query = format!("FOR p IN people REPLACE p._key WITH {with} IN people");
            let error = write(&backend, &query).await.unwrap_err();
            assert!(
                error.to_string().contains("document must be a JSON object"),
                "{mode} {with}: {error}"
            );
        }
        assert_eq!(stored(&backend, "people").await, before, "{mode}");
    }
}

/// `UPDATE` merges the fields of the document. One level further down the
/// query says so itself.
#[tokio::test]
async fn an_update_changes_a_field_inside_a_field() {
    let dir = temp_dir();
    for (mode, backend) in each_mode(&dir).await {
        let ada = "FOR p IN people FILTER p.meta != null UPDATE p._key WITH";
        for (with, meta) in [
            (
                "{meta: MERGE(p.meta, {y: 2})}",
                json!({"x": 1, "old": {"deep": 2}, "y": 2}),
            ),
            // The update itself replaces what is inside a field.
            (
                "{meta: {x: 1, old: 3, y: 2}}",
                json!({"x": 1, "old": 3, "y": 2}),
            ),
            ("{meta: {old: 3, y: 2}}", json!({"old": 3, "y": 2})),
            (
                "{meta: MERGE({x: 1}, p.meta)}",
                json!({"x": 1, "old": 3, "y": 2}),
            ),
            ("{meta: UNSET(p.meta, \"old\")}", json!({"x": 1, "y": 2})),
            ("{meta: KEEP(p.meta, \"y\")}", json!({"y": 2})),
        ] {
            let query = format!("{ada} {with} IN people RETURN [NEW.meta, NEW.old]");
            assert_eq!(
                run(&backend, &query).await,
                [json!([meta, 1])],
                "{mode} {with}"
            );
        }
        assert_eq!(
            stored(&backend, "people").await["ada"]["embedding"],
            json!([1.0, 0.5]),
            "{mode}"
        );
    }
}

/// What the store is asked for: whole documents, unless `KEEP` says which
/// fields, itself and not in a variable.
#[tokio::test]
async fn keep_reads_only_the_fields_it_names() {
    let dir = temp_dir();
    let backends = each_mode(&dir).await;
    for (returned, fields) in [
        ("MERGE(p, {z: 1})", json!(null)),
        ("MERGE({z: 1}, p)", json!(null)),
        ("MERGE([p, {z: 1}])", json!(null)),
        ("UNSET(p, \"old\", \"updated_at\")", json!(null)),
        ("KEEP(p, \"name\", \"old\")", json!(["name", "old"])),
        (
            "keep(p, [\"old\", \"meta\"], \"nick\")",
            json!(["meta", "nick", "old"]),
        ),
        ("KEEP(p, [])", json!([])),
        ("KEEP(p, \"_id\", \"_vector\")", json!(["_id", "_vector"])),
        ("KEEP(p, \"embedding\")", json!(["embedding"])),
        (
            "MERGE(KEEP(p, \"name\"), {old: p.old})",
            json!(["name", "old"]),
        ),
        ("KEEP(MERGE(p, {z: 1}), \"z\", \"old\")", json!(null)),
        // Not known before the query runs, or not a name.
        ("KEEP(p, p.nick)", json!(null)),
        ("KEEP(p, \"name\", [\"old\", p.nick])", json!(null)),
        ("KEEP(p, \"name\", CONCAT(\"o\", \"ld\"))", json!(null)),
        ("KEEP(p, 1)", json!(null)),
        // The object is one field, or the document is also read whole.
        ("KEEP(p.meta, \"x\")", json!(["meta"])),
        ("[KEEP(p, \"name\"), p]", json!(null)),
        ("[KEEP(p, \"name\"), HAS(p, \"old\")]", json!(null)),
        ("KEEP({p: p}, \"p\")", json!(null)),
    ] {
        let query = format!("FOR p IN people SORT p._key RETURN {returned}");
        // The same with every document read whole.
        let whole = format!(
            "LET all = (FOR p IN people SORT p._key RETURN p) FOR p IN all RETURN {returned}"
        );
        for (mode, backend) in &backends {
            let report = run(backend, &format!("EXPLAIN {query}")).await;
            let mut wanted = fields.clone();
            if let Some(fields) = wanted.as_array_mut() {
                // What SORT reads.
                fields.push(json!("_key"));
                fields.sort_by_key(Value::to_string);
            }
            assert_eq!(
                report[0]["sources"][0]["pushdown"]["projection"], wanted,
                "{mode} {returned}"
            );
            let rows = run(backend, &query).await;
            assert_eq!(rows.len(), 3, "{mode} {returned}");
            assert_eq!(rows, run(backend, &whole).await, "{mode} {returned}");
        }
    }
}

/// Each document is read for what is kept of it, not of the other one.
#[tokio::test]
async fn keep_reads_the_fields_of_its_own_document() {
    let backend = NativeBackend::new();
    seed(&backend).await;
    let query = "FOR p IN people FOR q IN people FILTER p.old == 1 AND q.nick == \"E\" \
                 RETURN [KEEP(p, \"name\"), KEEP(q, \"extra\", \"_key\")]";
    let report = run(&backend, &format!("EXPLAIN {query}")).await;
    let read = |source: usize| &report[0]["sources"][source]["pushdown"]["projection"];
    assert_eq!(read(0), &json!(["name", "old"]));
    assert_eq!(read(1), &json!(["_key", "extra", "nick"]));
    assert_eq!(
        run(&backend, query).await,
        [json!([{"name": "Ada"}, {"_key": "eve"}])]
    );
}

/// Fields that are not the document's own are there to keep, and a document
/// kept in part in one place is whole where another place needs it.
#[tokio::test]
async fn keep_works_on_every_source() {
    let dir = temp_dir();
    for (mode, backend) in each_mode(&dir).await {
        let hits = run(
            &backend,
            "FOR p IN TEXT_SEARCH(people, \"ada\", [\"name\"]) RETURN KEEP(p, \"name\", \"_score\")",
        )
        .await;
        assert_eq!(hits.len(), 1, "{mode}");
        assert_eq!(hits[0]["name"], json!("Ada"), "{mode}");
        assert!(
            hits[0]["_score"].as_f64().unwrap() > 0.0,
            "{mode}: {}",
            hits[0]
        );
        assert_eq!(hits[0].as_object().unwrap().len(), 2, "{mode}: {}", hits[0]);
        for (query, rows) in [
            (
                "FOR v, e, path IN 1..1 OUTBOUND \"people/ada\" knows \
                 RETURN [KEEP(v, \"name\"), KEEP(e, \"since\"), KEEP(path, \"zz\")]",
                json!([[{"name": "Bob"}, {"since": 1999}, {}]]),
            ),
            (
                "FOR p IN people FILTER p.old == 1 \
                 LET same = (FOR q IN people FILTER q._key == p._key RETURN KEEP(p, \"old\")) \
                 RETURN [same, KEEP(p, \"name\")]",
                json!([[[{"old": 1}], {"name": "Ada"}]]),
            ),
            (
                "FOR p IN people COLLECT part = KEEP(p, \"old\") WITH COUNT INTO n SORT n, part RETURN [part, n]",
                json!([[{}, 1], [{"old": null}, 1], [{"old": 1}, 1]]),
            ),
            (
                "FOR p IN people LET name = p.name SORT p._key LIMIT 1 \
                 RETURN MERGE(KEEP(p, \"_key\"), {has: HAS(p, \"nick\"), name: name})",
                json!([{"_key": "ada", "has": false, "name": "Ada"}]),
            ),
        ] {
            assert_eq!(json!(run(&backend, query).await), rows, "{mode} {query}");
        }
    }
}

/// A unique index follows a field that is removed.
#[tokio::test]
async fn a_removed_field_frees_its_unique_value() {
    let dir = temp_dir();
    for (mode, backend) in each_mode(&dir).await {
        let index = IndexDef {
            index_type: IndexType::Persistent,
            fields: vec!["name".to_string()],
            unique: true,
            sparse: true,
            name: Some("by_name".to_string()),
        };
        backend.ensure_index("people", &index).await.unwrap();
        let take = "UPDATE \"eve\" WITH {name: \"Ada\"} IN people RETURN NEW.name";
        assert!(write(&backend, take).await.is_err(), "{mode}");
        run(
            &backend,
            "FOR p IN people FILTER p.name == \"Ada\" REPLACE p._key WITH UNSET(p, \"name\") IN people",
        )
        .await;
        assert_eq!(run(&backend, take).await, [json!("Ada")], "{mode}");
        assert_eq!(
            run(
                &backend,
                "FOR p IN people FILTER p.name == \"Ada\" RETURN p._key"
            )
            .await,
            [json!("eve")],
            "{mode}"
        );
    }
}

/// What they make is counted like what they read. Each expression reads a
/// long text `reads` times and holds it `makes` times in its result.
#[tokio::test]
async fn the_result_counts_against_the_memory_budget() {
    let backend = NativeBackend::new();
    let size = 100_000;
    let text = "x".repeat(size);
    for (expression, reads, makes) in [
        ("MERGE(@o, {z: 1}).n", 1, 1),
        ("MERGE(@o, @p).n", 2, 2),
        ("MERGE(@o, @o).n", 2, 1),
        ("UNSET(@o, \"zz\").n", 1, 1),
        ("UNSET(@o, \"text\").n", 1, 0),
        ("KEEP(@o, \"text\").n", 1, 1),
        ("KEEP(@o, \"n\").n", 1, 0),
    ] {
        let mut binds = HashMap::from([("o".to_string(), json!({"text": text, "n": 1}))]);
        if expression.contains("@p") {
            binds.insert("p".to_string(), json!({"more": text}));
        }
        let query = format!("RETURN {expression}");
        let run = |max: usize| {
            parse_and_execute_backend_with_options(
                &query,
                &backend,
                &binds,
                QueryMode::ReadOnly,
                ExecutionBudget {
                    max_memory_bytes: Some(max as u64),
                    ..ExecutionBudget::unlimited()
                },
            )
        };
        let needed = size * (reads + makes);
        assert_eq!(
            run(needed - 1).await,
            Err(ExecutionError::MemoryBudgetExceeded(needed as u64 - 1)),
            "{expression}"
        );
        run(needed + 10_000)
            .await
            .unwrap_or_else(|e| panic!("{expression}: {e}"));
    }
}
