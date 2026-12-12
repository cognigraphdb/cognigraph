//! An exact integer keeps every digit when a script moves it to a key that
//! held a whole-valued float. That key is written back as a float only for
//! an ordinary Lua number; the exact value writes the integer it carries.

use std::sync::Arc;

use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

/// 2^53 + 1, the first integer a double cannot hold.
const NEAR: u64 = 9_007_199_254_740_993;

async fn backend() -> Arc<NativeBackend> {
    let backend = Arc::new(NativeBackend::new());
    backend
        .create_document(
            "c",
            json!({
                "_key": "a",
                "f": 1.0,
                "big": NEAR,
                "below": -9_007_199_254_740_993_i64,
                "max": i64::MAX,
                "series": [0.5, 1.0, 2.0],
                "nested": { "weight": 3.0 },
            }),
        )
        .await
        .unwrap();
    backend
}

async fn run(backend: Arc<NativeBackend>, script: String) -> Result<Value, String> {
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let engine = cognigraph_lua::LuaEngine::with_backend_mode(backend, handle, true).unwrap();
        engine.execute(&script).map_err(|error| error.to_string())
    })
    .await
    .unwrap()
}

/// Read `c/a`, move exact integers onto former float keys (an object key, an
/// array slot and a nested key), set an ordinary whole number on another
/// float key, then pass the table to `write`.
fn script(write: &str) -> String {
    format!(
        r#"local d = graph.get_document("c", "a")
           d.f = d.big
           d.series[2] = d.below
           d.nested.weight = d.max
           d.series[3] = 4
           {write}"#
    )
}

fn text(value: &Value) -> String {
    serde_json::to_string(value).unwrap()
}

/// The moved values as the write stored or returned them.
fn assert_exact(doc: &Value, what: &str) {
    assert_eq!(text(&doc["f"]), NEAR.to_string(), "{what}: f");
    assert_eq!(
        text(&doc["series"]),
        "[0.5,-9007199254740993,4.0]",
        "{what}: series"
    );
    assert_eq!(
        text(&doc["nested"]["weight"]),
        i64::MAX.to_string(),
        "{what}: nested.weight"
    );
    assert_eq!(text(&doc["big"]), NEAR.to_string(), "{what}: big");
}

async fn stored(backend: &NativeBackend, collection: &str, key: &str) -> Value {
    backend
        .get_document(collection, key)
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn replace_update_and_insert_write_the_exact_integer() {
    for (write, collection, key) in [
        (r#"graph.replace_document("c", "a", d)"#, "c", "a"),
        (r#"graph.update_document("c", "a", d)"#, "c", "a"),
        (
            r#"d._key = "copy"
               graph.create_document("c", d)"#,
            "c",
            "copy",
        ),
    ] {
        let backend = backend().await;
        run(backend.clone(), script(write)).await.unwrap();
        assert_exact(&stored(&backend, collection, key).await, write);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn batches_write_the_exact_integer() {
    let backend = backend().await;
    run(
        backend.clone(),
        script(
            r#"graph.batch({
                 { op = "replace", collection = "c", key = "a", doc = d },
                 { op = "insert", collection = "copies", doc = d },
               })"#,
        ),
    )
    .await
    .unwrap();
    assert_exact(&stored(&backend, "c", "a").await, "batch replace");
    assert_exact(&stored(&backend, "copies", "a").await, "batch insert");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_result_and_a_bind_carry_the_exact_integer() {
    let backend = backend().await;
    let returned = run(backend.clone(), script("return d")).await.unwrap();
    assert_exact(&returned, "script result");
    let bound = run(
        backend.clone(),
        script(r#"return graph.query("RETURN @doc", { doc = d })[1]"#),
    )
    .await
    .unwrap();
    assert_exact(&bound, "bind");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ordinary_whole_number_at_a_float_key_is_still_a_float() {
    let backend = backend().await;
    run(
        backend.clone(),
        r#"local d = graph.get_document("c", "a")
           d.f = 7
           graph.replace_document("c", "a", d)"#
            .to_string(),
    )
    .await
    .unwrap();
    assert_eq!(text(&stored(&backend, "c", "a").await["f"]), "7.0");
}
