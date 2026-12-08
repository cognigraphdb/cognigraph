use super::*;

#[test]
fn control_collections_are_imported_last() {
    for name in [
        "_users",
        "_cognigraph_jobs",
        "_cognigraph_promotion_decisions",
        "_",
    ] {
        assert!(imported_last(name), "{name}");
    }
}

#[test]
fn managed_generated_and_application_collections_may_be_split() {
    for name in [
        "facts",
        "chunks",
        "mentions",
        "entities",
        "side_views",
        "construction_refusals",
        "fact_semantics",
        "space_types",
        "notes",
        "users",
        "facts_archive",
        "my_chunks",
        "Facts",
        "",
        "side-views",
    ] {
        assert!(!imported_last(name), "{name}");
    }
}

fn joined(chunks: SnapshotChunks) -> (Vec<u8>, Vec<usize>) {
    let mut text = Vec::new();
    let mut sizes = Vec::new();
    for chunk in chunks {
        let chunk = chunk.unwrap();
        sizes.push(chunk.len());
        text.extend_from_slice(&chunk);
    }
    (text, sizes)
}

fn snapshot_of(documents: usize, text: usize) -> serde_json::Value {
    let notes: serde_json::Map<String, serde_json::Value> = (0..documents)
        .map(|i| {
            let key = format!("n{i:05}");
            (
                key.clone(),
                serde_json::json!({"_key": key, "t": "x".repeat(text), "n": 1.5}),
            )
        })
        .collect();
    serde_json::json!({"collections": {
        "notes": {"type": "document", "documents": notes,
                  "indexes": [{"fields": ["t"], "unique": false}]},
        "empty": {"type": "document", "documents": {}},
        "links": {"type": "edge", "documents": {"l1": {"_key": "l1", "_from": "notes/n00000", "_to": "notes/n00001"}}},
        "odd \"name\"\n": {"type": "document", "documents": {"k\u{0}?": {"v": [1, {"a": null}]}}}
    }})
}

#[test]
fn value_chunks_carry_exactly_the_snapshot() {
    for (documents, text) in [(0, 0), (1, 10), (3, 70_000), (2_000, 100)] {
        let snapshot = snapshot_of(documents, text);
        let (bytes, sizes) = joined(value_chunks(snapshot.clone()));
        let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed, snapshot, "{documents} x {text}");
        // Settings come before a collection's documents, for a streaming reader.
        let at = |needle: &str| {
            String::from_utf8_lossy(&bytes)
                .find(needle)
                .unwrap_or_else(|| panic!("{needle}"))
        };
        assert!(documents == 0 || at(r#""indexes""#) < at(r#""documents":{"n0"#));
        // No chunk is much larger than the target, unless one document is.
        for size in &sizes {
            assert!(*size <= CHUNK_BYTES + text + 200, "{size}");
        }
        if bytes.len() > 4 * CHUNK_BYTES {
            assert!(sizes.len() >= bytes.len() / CHUNK_BYTES / 2, "{sizes:?}");
        }
    }
}

#[test]
fn value_chunks_pass_through_anything_that_is_not_a_snapshot() {
    for value in [
        serde_json::json!(null),
        serde_json::json!({"collections": [1]}),
        serde_json::json!({"other": 1}),
        serde_json::json!({"collections": {"a": 3}}),
        serde_json::json!({"version": 2, "collections": {"a": {"type": "document"}}}),
    ] {
        let (bytes, _) = joined(value_chunks(value.clone()));
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            value
        );
    }
}

fn host_filter() -> DocumentFilter {
    DocumentFilter::new(["_users", "_tenants"], |collection, _key, document| {
        collection == "_users" && document["role"] != "host-admin"
    })
}

#[test]
fn a_document_filter_applies_only_to_its_collections() {
    let filter = host_filter();
    assert!(filter.applies_to("_users"));
    assert!(!filter.applies_to("notes"));
    assert!(filter.keeps("notes", "a", &json!({"role": "host-admin"})));
    assert!(filter.keeps("_users", "a", &json!({"role": "admin"})));
    assert!(!filter.keeps("_users", "h", &json!({"role": "host-admin"})));
    assert!(!filter.keeps("_tenants", "t", &json!({})));
}

#[test]
fn retain_drops_refused_documents_and_keeps_collection_entries() {
    let mut snapshot = json!({"collections": {
        "_users": {"type": "document", "indexes": [{"fields": ["username"]}], "documents": {
            "a": {"_key": "a", "role": "admin"},
            "h": {"_key": "h", "role": "host-admin"},
        }},
        "_tenants": {"type": "document", "documents": {"t": {"_key": "t"}}},
        "notes": {"type": "document", "documents": {"n": {"role": "host-admin"}}},
    }});
    host_filter().retain(&mut snapshot);
    assert_eq!(
        snapshot,
        json!({"collections": {
            "_users": {"type": "document", "indexes": [{"fields": ["username"]}], "documents": {
                "a": {"_key": "a", "role": "admin"},
            }},
            "_tenants": {"type": "document", "documents": {}},
            "notes": {"type": "document", "documents": {"n": {"role": "host-admin"}}},
        }})
    );
}
