//! A snapshot file is sent as import requests that each fit the budget
//! (or, for one document larger than the budget, the limit), whose additive
//! import rebuilds exactly what importing the whole snapshot builds; control,
//! governed and generated collections travel together in the last request;
//! anything that cannot be sent is refused before the first request.

use std::io::Write;

use cognigraph_core::GraphBackend;
use cognigraph_native::NativeBackend;
use serde_json::{Value, json};

use super::{Summary, send_in_parts};

fn file_of(snapshot: &Value) -> tempfile::NamedTempFile {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(&serde_json::to_vec(snapshot).unwrap())
        .unwrap();
    file
}

fn split(snapshot: &Value, budget: usize, limit: usize) -> Result<(Vec<Value>, Summary), String> {
    let file = file_of(snapshot);
    let mut bodies = Vec::new();
    let summary = send_in_parts(file.path(), budget, limit, |body| {
        assert!(
            body.len() <= limit,
            "a body of {} bytes over the limit",
            body.len()
        );
        bodies.push((body.len(), serde_json::from_slice::<Value>(&body).unwrap()));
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
                "application data, then the records sent together"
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
fn control_governed_and_generated_records_travel_together_last() {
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
    assert_eq!(names(last), ["_users", "facts", "side_views"]);
    for body in rest {
        for name in names(body) {
            assert!(
                ["notes", "links", "empty"].contains(&name.as_str()),
                "{name}"
            );
        }
    }
}

#[test]
fn records_that_must_travel_together_but_exceed_the_limit_are_refused_first() {
    let mut snapshot = sample();
    snapshot["collections"]["facts"]["documents"]["big"] =
        json!({"_key": "big", "claim": "w".repeat(3_000)});
    let file = file_of(&snapshot);
    let mut sent = 0;
    let error = send_in_parts(file.path(), 1_024, 2_048, |_| {
        sent += 1;
        Ok(())
    })
    .unwrap_err();
    assert_eq!(sent, 0);
    assert!(error.contains("must be imported in one request"), "{error}");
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
    let error = send_in_parts(file.path(), 1_024, 2_048, |_| {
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
        let result = send_in_parts(file.path(), 1_024, 1 << 20, |_| {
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
        let error = send_in_parts(file.path(), 1_024, 1 << 20, |_| panic!("sent")).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn a_failed_request_stops_the_import_and_says_how_far_it_got() {
    let file = file_of(&sample());
    let mut sent = 0;
    let error = send_in_parts(file.path(), 1_024, 1 << 20, |_| {
        sent += 1;
        if sent == 3 {
            Err("HTTP 500: boom".into())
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
}
