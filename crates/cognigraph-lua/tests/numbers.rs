//! Numbers keep their value and their integer-or-float type when a document
//! is read into Lua and written back: an integer a double cannot hold exactly
//! comes in as an exact opaque value, and a whole-valued float stays a float.

use std::sync::Arc;

use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

/// 2^53 + 1, the first integer a double cannot hold.
const NEAR: u64 = 9_007_199_254_740_993;

fn stored() -> Value {
    json!({
        "_key": "e",
        "title": "alpha",
        "near": NEAR,
        "below": -9_007_199_254_740_993_i64,
        "max": i64::MAX,
        "beyond": u64::MAX,
        "one": 1.0,
        "count": 7,
        "half": 0.5,
        "large_float": 1.0e15,
        "series": [0.0, 0.5, 1.0, -2.0, 3],
        "embedding": [0.0, 0.5, 1.0, -2.0, 3],
        "nested": { "weight": 3.0, "rank": 2, "deep": [[1.0, 2]] },
    })
}

async fn backend() -> Arc<NativeBackend> {
    let backend = Arc::new(NativeBackend::new());
    backend.create_document("events", stored()).await.unwrap();
    backend
}

/// Runs `script` with write access and returns its result.
async fn run(backend: Arc<NativeBackend>, script: &'static str) -> Result<Value, String> {
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let engine = cognigraph_lua::LuaEngine::with_backend_mode(backend, handle, true).unwrap();
        engine.execute(script).map_err(|error| error.to_string())
    })
    .await
    .unwrap()
}

async fn document(backend: &NativeBackend) -> Value {
    let mut doc = backend.get_document("events", "e").await.unwrap().unwrap();
    let fields = doc.as_object_mut().unwrap();
    for field in ["_id", "_rev", "created_at", "updated_at", "seen"] {
        fields.remove(field);
    }
    doc
}

/// The stored document as reads return it: without its stored vector, with
/// the read-only marker that says one is there.
fn read_back() -> Value {
    let mut doc = stored();
    doc.as_object_mut().unwrap().remove("embedding");
    doc["_vector"] = json!({"dimension": 5});
    doc
}

/// The stored document compared field by field, so a failure names the field.
fn assert_unchanged(actual: &Value) {
    assert_fields(actual, &read_back());
}

/// A copy inserted from a read: the same fields, but no stored vector, since
/// the read it was made from could not carry one.
fn assert_copied(actual: &Value) {
    let mut expected = read_back();
    expected.as_object_mut().unwrap().remove("_vector");
    assert_fields(actual, &expected);
}

fn assert_fields(actual: &Value, expected: &Value) {
    for (field, value) in expected.as_object().unwrap() {
        assert_eq!(
            serde_json::to_string(&actual[field]).unwrap(),
            serde_json::to_string(value).unwrap(),
            "field `{field}`"
        );
    }
    assert_eq!(
        actual.as_object().unwrap().len(),
        expected.as_object().unwrap().len()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn replace_keeps_every_number() {
    let backend = backend().await;
    run(
        backend.clone(),
        r#"local d = graph.get_document("events", "e")
           d.seen = true
           graph.replace_document("events", "e", d)"#,
    )
    .await
    .unwrap();
    let after = backend.get_document("events", "e").await.unwrap().unwrap();
    assert_eq!(after["seen"], json!(true));
    assert_unchanged(&document(&backend).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn update_keeps_every_number() {
    let backend = backend().await;
    run(
        backend.clone(),
        r#"local d = graph.get_document("events", "e")
           d.seen = true
           graph.update_document("events", "e", d)"#,
    )
    .await
    .unwrap();
    assert_unchanged(&document(&backend).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn batch_keeps_every_number() {
    let backend = backend().await;
    run(
        backend.clone(),
        r#"local d = graph.get_document("events", "e")
           d.seen = true
           graph.batch({
             { op = "replace", collection = "events", key = "e", doc = d },
             { op = "update", collection = "events", key = "e", merge = d },
             { op = "insert", collection = "copies", doc = d },
           })"#,
    )
    .await
    .unwrap();
    assert_unchanged(&document(&backend).await);
    let mut copy = backend.get_document("copies", "e").await.unwrap().unwrap();
    for field in ["_id", "_rev", "created_at", "updated_at", "seen"] {
        copy.as_object_mut().unwrap().remove(field);
    }
    assert_copied(&copy);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_result_keeps_every_number() {
    let backend = backend().await;
    for script in [
        r#"return graph.get_document("events", "e")"#,
        r#"return graph.find_documents("events")[1]"#,
        r#"return graph.query("FOR d IN events RETURN d", {})[1]"#,
    ] {
        let mut result = run(backend.clone(), script).await.unwrap();
        for field in ["_id", "_rev", "created_at", "updated_at"] {
            result.as_object_mut().unwrap().remove(field);
        }
        assert_unchanged(&result);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exact_integer_is_opaque_to_arithmetic_and_exact_in_text() {
    let backend = backend().await;
    let text = run(
        backend.clone(),
        r#"local d = graph.get_document("events", "e")
           local again = graph.get_document("events", "e")
           return { tostring(d.near), tostring(d.beyond), "n=" .. d.below,
                    d.near == again.near, d.near == d.max, type(d.near) }"#,
    )
    .await
    .unwrap();
    assert_eq!(
        text,
        json!([
            "9007199254740993",
            "18446744073709551615",
            "n=-9007199254740993",
            true,
            false,
            "userdata"
        ])
    );
    for script in [
        r#"local d = graph.get_document("events", "e") return d.near + 1"#,
        r#"local d = graph.get_document("events", "e") return -d.near"#,
        r#"local d = graph.get_document("events", "e") return d.near < d.max"#,
    ] {
        let error = run(backend.clone(), script).await.unwrap_err();
        assert!(
            error.contains("9007199254740993") && error.contains("2^53"),
            "{error}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exact_integer_binds_exactly() {
    let backend = backend().await;
    let bound = run(
        backend,
        r#"local d = graph.get_document("events", "e")
           return graph.query("RETURN [@near, @beyond, @series]",
                              { near = d.near, beyond = d.beyond, series = d.series })"#,
    )
    .await
    .unwrap();
    assert_eq!(
        serde_json::to_string(&bound).unwrap(),
        "[[9007199254740993,18446744073709551615,[0.0,0.5,1.0,-2.0,3]]]"
    );
}

/// A key that held a whole-valued float keeps writing floats, whatever whole
/// number the script puts there; other keys and copies write Lua numbers as
/// before (a whole number is an integer).
#[tokio::test(flavor = "multi_thread")]
async fn a_whole_float_key_stays_a_float_and_other_keys_are_unchanged() {
    let backend = backend().await;
    let result = run(
        backend,
        r#"local d = graph.get_document("events", "e")
           d.one = 4
           d.half = 2
           d.count = 8
           d.fresh = 5
           d.series[1] = 7
           d.series[2] = 6
           d.copy = d.one
           return { one = d.one, half = d.half, count = d.count, fresh = d.fresh,
                    copy = d.copy, series = d.series, doc = d }"#,
    )
    .await
    .unwrap();
    assert_eq!(
        serde_json::to_string(&result["series"]).unwrap(),
        "[7.0,6,1.0,-2.0,3]"
    );
    assert_eq!(serde_json::to_string(&result["doc"]["one"]).unwrap(), "4.0");
    assert_eq!(serde_json::to_string(&result["doc"]["half"]).unwrap(), "2");
    assert_eq!(serde_json::to_string(&result["doc"]["count"]).unwrap(), "8");
    assert_eq!(serde_json::to_string(&result["doc"]["fresh"]).unwrap(), "5");
    assert_eq!(serde_json::to_string(&result["doc"]["copy"]).unwrap(), "4");
    // The new result table has no record: its whole numbers are integers.
    assert_eq!(serde_json::to_string(&result["one"]).unwrap(), "4");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_document_keeps_lua_numbers_as_before() {
    let backend = backend().await;
    let result = run(backend, r#"return { 1, 2.5, 3.0, 2^53, -0.0 }"#)
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_string(&result).unwrap(),
        "[1,2.5,3,9007199254740992,-0.0]"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exact_integer_has_a_closed_metatable() {
    let backend = backend().await;
    let result = run(
        backend.clone(),
        r#"local d = graph.get_document("events", "e")
           local changed = pcall(setmetatable, d.near, {})
           return { getmetatable(d.near) == false, changed }"#,
    )
    .await
    .unwrap();
    assert_eq!(result, json!([true, false]), "{result}");
}

fn strip(mut doc: Value) -> Value {
    for field in ["_id", "_rev", "created_at", "updated_at", "seen"] {
        doc.as_object_mut().unwrap().remove(field);
    }
    doc
}

/// Each edge, path and write result a binding hands back keeps the numbers,
/// and so do documents and edge data written from Lua tables.
#[tokio::test(flavor = "multi_thread")]
async fn every_binding_keeps_numbers_both_ways() {
    let backend = backend().await;
    let result = run(
        backend.clone(),
        r#"local d = graph.get_document("events", "e")
           d._id = nil d._rev = nil d.created_at = nil d.updated_at = nil
           d._key = "f"
           graph.create_document("events", d)
           local source = graph.get_document("events", "e")
           local data = source.nested
           data.near = source.near
           local edge = graph.upsert_edge("events/e", "events/f", "links", data, { edge_collection = "links" })
           return {
             edge = edge,
             neighbors = graph.neighbors("events/e", { edge_collection = "links" }),
             paths = graph.traverse("events/e", { edge_collection = "links", max_depth = 1 }),
             replaced = graph.replace_document("events", "f", graph.get_document("events", "f")),
             updated = graph.update_document("events", "f", { seen = true }),
           }"#,
    )
    .await
    .unwrap();
    let copy = backend.get_document("events", "f").await.unwrap().unwrap();
    let mut copy = strip(copy);
    copy["_key"] = json!("e");
    assert_copied(&copy);
    for (label, edge) in [
        ("upsert_edge", &result["edge"]),
        ("neighbors", &result["neighbors"][0]),
        ("traverse edge", &result["paths"][0]["edges"][0]),
    ] {
        for (field, text) in [
            ("weight", "3.0"),
            ("rank", "2"),
            ("deep", "[[1.0,2]]"),
            ("near", "9007199254740993"),
        ] {
            assert_eq!(
                serde_json::to_string(&edge[field]).unwrap(),
                text,
                "{label} field `{field}`: {edge}"
            );
        }
    }
    for (label, doc) in [
        ("traverse vertex", &result["paths"][0]["vertices"][1]),
        ("replace result", &result["replaced"]),
        ("update result", &result["updated"]),
    ] {
        let mut doc = strip(doc.clone());
        assert_eq!(doc["_key"], json!("f"), "{label}");
        doc["_key"] = json!("e");
        assert_copied(&doc);
    }
}

/// Search hits and batch results hand documents back with their numbers.
#[tokio::test(flavor = "multi_thread")]
async fn search_hits_and_batch_results_keep_numbers() {
    let backend = backend().await;
    let result = run(
        backend,
        r#"local d = graph.get_document("events", "e")
           return {
             text = graph.text_search("events", "alpha", { fields = { "title" }, limit = 5 })[1].document,
             similar = graph.similarity("events", { 0.0, 0.5, 1.0, -2.0, 3 }, { threshold = 0 })[1].document,
             batch = graph.batch({ { op = "replace", collection = "events", key = "e", doc = d } })[1],
           }"#,
    )
    .await
    .unwrap();
    for label in ["text", "similar", "batch"] {
        assert_unchanged(&strip(result[label].clone()));
    }
}
