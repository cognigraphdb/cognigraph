//! A snapshot file is sent as import requests that each fit the budget
//! (or, for one document larger than the budget, the limit), whose additive
//! import rebuilds exactly what importing the whole snapshot builds; control
//! collections travel together in the last request, while governed and
//! generated records are split like application data before it; anything
//! that cannot be sent is refused before the first request.

use std::io::Write;

use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use super::{Summary, send_in_parts};

#[test]
fn concurrent_source_changes_do_not_change_later_parts() {
    let docs: serde_json::Map<String, Value> = (0..180)
        .map(|i| {
            let key = format!("k{i:04}");
            (key.clone(), json!({"_key":key,"data":"a".repeat(1024)}))
        })
        .collect();
    let snapshot = json!({"collections":{"notes":{"type":"document","documents":docs}}});
    let file = file_of(&snapshot);
    let mut count = 0;
    send_in_parts(Some(file.path()), 2048, 8192, |bytes, _| {
        if count == 0 {
            let replaced = serde_json::to_string(&snapshot)
                .unwrap()
                .replace(&"a".repeat(1024), &"b".repeat(1024));
            std::fs::write(file.path(), replaced).unwrap();
        }
        let part: Value = serde_json::from_slice(&bytes).unwrap();
        for row in part["collections"]["notes"]["documents"]
            .as_object()
            .unwrap()
            .values()
        {
            assert_eq!(row["data"].as_str().unwrap().as_bytes()[0], b'a');
            count += 1;
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(count, 180);
}

fn file_of(snapshot: &Value) -> tempfile::NamedTempFile {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(&serde_json::to_vec(snapshot).unwrap())
        .unwrap();
    file
}

fn split(snapshot: &Value, budget: usize, limit: usize) -> Result<(Vec<Value>, Summary), String> {
    let file = file_of(snapshot);
    let mut bodies = Vec::new();
    let summary = send_in_parts(Some(file.path()), budget, limit, |body, collections| {
        let parsed: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            collections,
            parsed["collections"].as_object().unwrap().len()
        );
        assert!(
            body.len() <= limit,
            "a body of {} bytes over the limit",
            body.len()
        );
        bodies.push((body.len(), parsed));
        Ok(())
    })?;
    for (size, body) in &bodies {
        let documents: usize = body["collections"]
            .as_object()
            .unwrap()
            .values()
            .map(|c| c["documents"].as_object().unwrap().len())
            .sum();
        assert!(
            *size <= budget || documents == 1,
            "{size} bytes with {documents} documents"
        );
    }
    Ok((bodies.into_iter().map(|(_, body)| body).collect(), summary))
}

fn sample() -> Value {
    let notes: serde_json::Map<String, Value> = (0..40)
        .map(|i| {
            let key = format!("n{i:02}");
            (
                key.clone(),
                json!({"_key": key, "_id": format!("notes/{key}"), "text": "z".repeat(90)}),
            )
        })
        .collect();
    let edges: serde_json::Map<String, Value> = (0..15)
        .map(|i| {
            let key = format!("e{i}");
            (
                key.clone(),
                json!({"_key": key, "_from": "notes/n00", "_to": format!("notes/n{i:02}")}),
            )
        })
        .collect();
    json!({"collections": {
        "notes": {"type": "document", "documents": notes,
                  "indexes": [{"index_type": "persistent", "fields": ["text"], "unique": false, "sparse": false}]},
        "links": {"type": "edge", "documents": edges},
        "empty": {"type": "document", "documents": {}},
        "_users": {"type": "document", "documents": {"admin": {"_key": "admin", "role": "admin"}}},
        "facts": {"type": "document", "documents": {"f1": {"_key": "f1", "claim": "c"}}},
        "side_views": {"type": "document", "documents": {}}
    }})
}

async fn imported(bodies: &[Value]) -> Value {
    let backend = NativeBackend::new();
    for body in bodies {
        backend.import_snapshot(body).await.unwrap();
    }
    backend.export_snapshot().await.unwrap()
}

#[tokio::test]
async fn the_parts_rebuild_what_the_whole_snapshot_builds() {
    let snapshot = sample();
    let whole = imported(std::slice::from_ref(&snapshot)).await;
    for budget in [1_024, 2_048, 5_000, 1 << 20] {
        let (bodies, summary) = split(&snapshot, budget, 1 << 20).unwrap();
        assert_eq!(imported(&bodies).await, whole, "budget {budget}");
        assert_eq!(summary.requests, bodies.len());
        assert_eq!(summary.collections, 6);
        if budget == 1 << 20 {
            assert_eq!(
                bodies.len(),
                2,
                "everything else, then the control collections"
            );
        } else {
            // At least two application requests, then the last one.
            assert!(
                bodies.len() >= 3,
                "budget {budget}: {} requests",
                bodies.len()
            );
        }
    }
}

#[tokio::test]
async fn empty_collections_use_the_budget_and_are_each_restored_once() {
    let mut snapshot = json!({"collections":{}});
    for i in 0..70 {
        snapshot["collections"][format!("long-empty-collection-{i:04}")] =
            json!({"type":"document","documents":{}});
    }
    for mixed in [false, true] {
        if mixed {
            snapshot["collections"]["long-empty-collection-0030"]["documents"]["one"] =
                json!({"pad":"x".repeat(770)});
        }
        let (bodies, summary) = split(&snapshot, 1024, 10_000).unwrap();
        assert!(bodies.len() > 1);
        assert_eq!(summary.collections, 70);
        let mut names = std::collections::BTreeSet::new();
        for body in &bodies {
            assert!(serde_json::to_vec(body).unwrap().len() <= 1024);
            for name in body["collections"].as_object().unwrap().keys() {
                assert!(names.insert(name));
            }
        }
        assert_eq!(names.len(), 70);
        assert_eq!(
            imported(&bodies).await,
            imported(std::slice::from_ref(&snapshot)).await
        );
    }
}

#[test]
fn an_oversized_empty_collection_is_refused_before_any_send() {
    let mut snapshot = sample();
    snapshot["collections"]["z".repeat(2200)] = json!({"documents":{}});
    for limit in [2048, 10_000] {
        let file = file_of(&snapshot);
        let error =
            send_in_parts(Some(file.path()), 1024, limit, |_, _| panic!("sent")).unwrap_err();
        assert!(error.contains("empty collection"), "{error}");
    }
}

#[test]
fn no_request_passes_the_budget_by_even_one_byte() {
    // Every budget across two document sizes, so each byte of the size
    // arithmetic (separators, section headers, closing brackets) is reached.
    let snapshot = sample();
    for budget in 1_024..1_400 {
        let (bodies, _) = split(&snapshot, budget, 1 << 20).unwrap();
        assert!(bodies.len() > 3, "budget {budget}");
    }
}

#[test]
fn control_records_travel_together_last_and_governed_records_before_them() {
    let (bodies, _) = split(&sample(), 1_024, 1 << 20).unwrap();
    let names = |body: &Value| -> Vec<String> {
        body["collections"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect()
    };
    let (last, rest) = bodies.split_last().unwrap();
    assert_eq!(names(last), ["_users"]);
    let earlier: Vec<String> = rest.iter().flat_map(names).collect();
    for name in ["notes", "links", "empty", "facts", "side_views"] {
        assert!(
            earlier.iter().any(|n| n == name),
            "{name} before the last request"
        );
    }
    assert!(!earlier.iter().any(|n| n.starts_with('_')), "{earlier:?}");
}

#[tokio::test]
async fn governed_records_larger_than_the_limit_are_sent_in_parts() {
    let mut snapshot = sample();
    let facts = snapshot["collections"]["facts"]["documents"]
        .as_object_mut()
        .unwrap();
    for i in 0..12 {
        let key = format!("g{i:02}");
        facts.insert(key.clone(), json!({"_key": key, "claim": "v".repeat(300)}));
    }
    let whole = imported(std::slice::from_ref(&snapshot)).await;
    let (bodies, _) = split(&snapshot, 1_024, 2_048).unwrap();
    let carrying_facts = bodies
        .iter()
        .filter(|body| body["collections"].get("facts").is_some())
        .count();
    assert!(carrying_facts >= 3, "{carrying_facts} requests carry facts");
    assert_eq!(imported(&bodies).await, whole);
}

#[test]
fn control_records_that_exceed_the_limit_together_are_refused_first() {
    let mut snapshot = sample();
    snapshot["collections"]["_users"]["documents"]["big"] =
        json!({"_key": "big", "role": "w".repeat(3_000)});
    let file = file_of(&snapshot);
    let mut sent = 0;
    let error = send_in_parts(Some(file.path()), 1_024, 2_048, |_, _| {
        sent += 1;
        Ok(())
    })
    .unwrap_err();
    assert_eq!(sent, 0);
    assert!(
        error.contains("control collections (_users) must be imported together"),
        "{error}"
    );
}

#[test]
fn a_document_over_the_budget_goes_alone_and_one_over_the_limit_is_refused_first() {
    let mut snapshot = sample();
    snapshot["collections"]["notes"]["documents"]["n05"]["text"] = json!("q".repeat(3_000));
    let (bodies, _) = split(&snapshot, 1_024, 8_192).unwrap();
    assert!(bodies.iter().any(|body| {
        body["collections"]["notes"]["documents"]
            .as_object()
            .is_some_and(|d| d.len() == 1 && d.contains_key("n05"))
    }));

    let file = file_of(&snapshot);
    let mut sent = 0;
    let error = send_in_parts(Some(file.path()), 1_024, 2_048, |_, _| {
        sent += 1;
        Ok(())
    })
    .unwrap_err();
    assert_eq!(sent, 0);
    assert!(error.contains("notes/n05"), "{error}");
}

#[test]
fn a_file_that_is_not_a_complete_snapshot_sends_nothing() {
    for text in [
        r#"{"other": {}}"#.to_string(),
        r#"{"collections": []}"#.to_string(),
        r#"[1, 2]"#.to_string(),
        r#"{"collections": {"a": {"documents": {}}, "a": {"documents": {}}}}"#.to_string(),
        r#"{"collections": {}, "collections": {"a": {"documents": {}}}}"#.to_string(),
        r#"{"collections": {"a": {"documents": {"k": {}}, "documents": {}}}}"#.to_string(),
        r#"{"collections": {"a": {"documents": [{"_key": "k"}]}}}"#.to_string(),
        r#"{"collections": {"a": 7}}"#.to_string(),
        serde_json::to_string(&sample()).unwrap()[..400].to_string(),
        r#"{"collections": {"notes": {"type": "document", "documents": {"a": {"_key": "a"}}}}} trailing"#
            .to_string(),
    ] {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(text.as_bytes()).unwrap();
        let mut sent = 0;
        let result = send_in_parts(Some(file.path()), 1_024, 1 << 20, |_, _| {
            sent += 1;
            Ok(())
        });
        assert!(result.is_err(), "{text}");
        assert_eq!(sent, 0, "{text}");
    }
}

#[test]
fn a_name_given_twice_is_refused_by_name() {
    for (text, expected) in [
        (
            r#"{"collections": {"a": {"documents": {}}, "a": {"documents": {}}}}"#,
            "collection `a` appears twice",
        ),
        (
            r#"{"collections": {}, "collections": {"a": {"documents": {}}}}"#,
            "`collections` appears twice",
        ),
        (
            r#"{"collections": {"a": {"documents": {"k": {}}, "documents": {}}}}"#,
            "`documents` appears twice in collection `a`",
        ),
    ] {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(text.as_bytes()).unwrap();
        let error =
            send_in_parts(Some(file.path()), 1_024, 1 << 20, |_, _| panic!("sent")).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn a_failed_request_stops_the_import_and_says_how_far_it_got() {
    let file = file_of(&sample());
    let mut sent = 0;
    let error = send_in_parts(Some(file.path()), 1_024, 1 << 20, |_, _| {
        sent += 1;
        if sent == 3 {
            Err("HTTP 500: boom".to_string().into())
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    assert_eq!(sent, 3);
    assert!(
        error.contains("request 3") && error.contains("HTTP 500: boom"),
        "{error}"
    );
    assert!(error.contains("acknowledged: 2"), "{error}");
    assert!(error.contains("outcome is unknown"), "{error}");
}

#[test]
fn a_first_request_that_fails_never_claims_the_store_is_unchanged() {
    let file = file_of(&sample());
    let error = send_in_parts(Some(file.path()), 1_024, 1 << 20, |_, _| {
        Err("connection lost".to_string().into())
    })
    .unwrap_err();
    assert!(error.contains("acknowledged: 0"), "{error}");
    assert!(error.contains("outcome is unknown"), "{error}");
    assert!(!error.contains("nothing was imported"), "{error}");
}

#[test]
fn duplicate_decoded_keys_refuse_the_entire_snapshot_before_sending() {
    for name in ["notes", "_cognigraph_jobs"] {
        for second in ["a", r"\u0061"] {
            let text=r#"{"collections":{"first":{"type":"document","documents":{"a":{}}},"NAME":{"type":"document","documents":{"a":{},"b":{},"SECOND":{"n":2}}}}}"#.replace("NAME",name).replace("SECOND",second);
            let mut file = tempfile::NamedTempFile::new().unwrap();
            file.write_all(text.as_bytes()).unwrap();
            for budget in [64, 4096] {
                let mut sent = 0;
                let result = send_in_parts(Some(file.path()), budget, 8192, |_, _| {
                    sent += 1;
                    Ok(())
                });
                assert_eq!(sent, 0);
                assert!(result.unwrap_err().contains("duplicate document key"));
            }
        }
    }
    let file = file_of(
        &json!({"collections":{"one":{"type":"document","documents":{"same":{}}},"two":{"type":"document","documents":{"same":{}}}}}),
    );
    send_in_parts(Some(file.path()), 1024, 8192, |_, _| Ok(())).unwrap();
}
