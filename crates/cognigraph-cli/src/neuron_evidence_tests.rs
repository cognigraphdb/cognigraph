use std::collections::HashMap;

use cognigraph_core::{CollectionType, GraphBackend};
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use super::*;

/// A Native store holding `count` chunks in space `s1` that mention
/// "Imatinib" with varying case, one unrelated chunk, and one chunk of
/// another space that also mentions it.
fn store(count: usize) -> (tokio::runtime::Runtime, NativeBackend) {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let backend = NativeBackend::new();
    runtime.block_on(async {
        backend
            .ensure_collection("chunks", CollectionType::Document)
            .await
            .unwrap();
        for n in 0..count {
            let spelling = if n % 2 == 0 { "IMATINIB" } else { "imatinib" };
            backend
                .create_document(
                    "chunks",
                    json!({ "_key": format!("c{n:03}"), "space_id": "s1", "text": format!("dose {n}: {spelling} 400 mg") }),
                )
                .await
                .unwrap();
        }
        for (key, space, text) in [
            ("other", "s1", "no drug named here"),
            ("foreign", "s2", "Imatinib in another space"),
        ] {
            backend
                .create_document(
                    "chunks",
                    json!({ "_key": key, "space_id": space, "text": text }),
                )
                .await
                .unwrap();
        }
    });
    (runtime, backend)
}

/// Runs each request body on the store, as `/search/query` would, and
/// records how many rows each response carried.
fn evidence(count: usize, triggers: &[&str]) -> (Value, Vec<usize>) {
    let (runtime, backend) = store(count);
    let mut rows = Vec::new();
    let triggers: Vec<String> = triggers.iter().map(|t| t.to_string()).collect();
    let value = trigger_evidence("s1", &triggers, |body| {
        let bind_vars: HashMap<String, Value> =
            serde_json::from_value(body["bind_vars"].clone()).unwrap();
        let results = runtime
            .block_on(backend.query(body["query"].as_str().unwrap(), bind_vars))
            .map_err(|error| error.to_string())?;
        rows.push(results[0]["examples"].as_array().map_or(0, Vec::len));
        Ok(json!({ "results": results }))
    })
    .unwrap();
    (value, rows)
}

#[test]
fn a_trigger_matching_no_chunk_is_reported() {
    let (value, _) = evidence(0, &["imatinib"]);
    assert_eq!(value["evidence_matches"], json!([]));
    assert_eq!(value["triggers_matching_no_chunk"], json!(["imatinib"]));
}

#[test]
fn one_matching_chunk_is_shown_whole() {
    let (value, _) = evidence(1, &["imatinib", "warfarin"]);
    assert_eq!(
        value["evidence_matches"],
        json!([{
            "trigger": "imatinib",
            "matching_chunks": 1,
            "examples": [{ "chunk": "c000", "text": "dose 0: IMATINIB 400 mg" }],
            "not_shown": 0,
        }])
    );
    assert_eq!(value["triggers_matching_no_chunk"], json!(["warfarin"]));
}

#[test]
fn many_matching_chunks_are_counted_but_only_a_few_returned() {
    for count in [4, 50, 400] {
        let (value, rows) = evidence(count, &["Imatinib", "IMATINIB 400"]);
        let matches = value["evidence_matches"].as_array().unwrap();
        assert_eq!(matches.len(), 2, "{count} chunks");
        for found in matches {
            assert_eq!(found["matching_chunks"], json!(count), "{count} chunks");
            let examples = found["examples"].as_array().unwrap();
            assert_eq!(examples.len() as u64, EXAMPLES_PER_TRIGGER);
            assert_eq!(
                found["not_shown"],
                json!(count as u64 - EXAMPLES_PER_TRIGGER)
            );
            assert!(examples.iter().all(|example| {
                example["text"]
                    .as_str()
                    .unwrap()
                    .to_lowercase()
                    .contains("imatinib")
            }));
        }
        // The response size depends on the triggers, not on the space.
        assert_eq!(rows, vec![3, 3], "{count} chunks");
    }
}

#[test]
fn a_trigger_differing_only_in_case_matches_the_same_chunks() {
    let (lower, _) = evidence(5, &["imatinib"]);
    let (upper, _) = evidence(5, &["IMATINIB"]);
    let (mixed, _) = evidence(5, &["ImAtInIb"]);
    for value in [&lower, &upper, &mixed] {
        assert_eq!(value["evidence_matches"][0]["matching_chunks"], json!(5));
        assert_eq!(value["triggers_matching_no_chunk"], json!([]));
    }
    assert_eq!(
        lower["evidence_matches"][0]["examples"],
        upper["evidence_matches"][0]["examples"]
    );
}

#[test]
fn a_query_failure_is_returned() {
    let triggers = vec!["imatinib".to_string()];
    let error = trigger_evidence("s1", &triggers, |_| Err("timed out".into())).unwrap_err();
    assert_eq!(error, "timed out");
}
