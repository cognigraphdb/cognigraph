//! From a constructed fact to the words it rests on, in one CGQL query: the
//! stored span is a byte range of the chunk's text, which `BYTE_SPAN` cuts.

use std::collections::HashMap;

use cognigraph_construct::{Chunk, SpaceType, ground_chunk, ingest_chunks};
use cognigraph_core::GraphBackend;
use cognigraph_native::{NativeBackend, StorageMode, VectorMode};
use serde_json::{Value, json};

/// The query of the guide to semantic neurons.
const EVIDENCE: &str = r#"
FOR f IN facts
  FILTER f.space_id == @space AND f.relation_type == @relation
  FOR c IN chunks
    FILTER c.space_id == f.space_id AND c.chunk_id == f.evidence_chunk_id
    SORT c.chunk_id
    RETURN {
      chunk: c.chunk_id,
      trigger: f.trigger,
      evidence: BYTE_SPAN(c.text, f.trigger_start, f.trigger_end),
      passage: BYTE_SPAN(c.text, f.trigger_start, f.trigger_end, 12)
    }
"#;

/// The chunk's text, the evidence in it, and that with twelve characters
/// before and after. Construction stores composed letters.
const CASES: &[(&str, &str, &str)] = &[
    (
        "Zoë Müller is chief medical officer of the group. Yes, Acme supplies Beta.",
        "supplies",
        ". Yes, Acme supplies Beta.",
    ),
    (
        "漢字の説明。😀 Then Acme SUPPLIES Beta: 終わり、また明日お会いしましょう。",
        "SUPPLIES",
        "😀 Then Acme SUPPLIES Beta: 終わり、ま",
    ),
    (
        "Cafe\u{301} 👩\u{200d}🔬: Acme Supplies Beta",
        "Supplies",
        "é 👩\u{200d}🔬: Acme Supplies Beta",
    ),
    ("Acme supplies Beta", "supplies", "Acme supplies Beta"),
];

fn space() -> SpaceType {
    serde_json::from_value(json!({
        "id": "Lieferanten", "entities": [{"name": "Acme"}, {"name": "Beta"}],
        "relation_rules": [{"source": "Acme", "relation": "SUPPLIES", "target": "Beta",
            "when_any": ["supplies"]}]
    }))
    .unwrap()
}

#[tokio::test]
async fn a_query_reads_the_evidence_of_a_fact() {
    let chunks: Vec<Chunk> = CASES
        .iter()
        .enumerate()
        // The stored key of a chunk spells neither identifier as written.
        .map(|(i, (text, _, _))| Chunk {
            id: format!("Übersicht {i}"),
            title: "Evidence".into(),
            text: (*text).into(),
        })
        .collect();
    let dir = std::env::temp_dir().join(format!("cg-evidence-text-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, vector, storage) in [
        ("embedded", VectorMode::Embedded, StorageMode::Resident),
        ("sidecar", VectorMode::Sidecar, StorageMode::Resident),
        ("paged", VectorMode::Sidecar, StorageMode::Paged),
    ] {
        let path = dir.join(format!("{name}.redb"));
        let backend = NativeBackend::open_with_modes(path, vector, storage, 1 << 20).unwrap();
        let facts = ingest_chunks(&backend, "Lieferanten 1", &space(), &chunks, &[])
            .await
            .unwrap();
        assert_eq!(facts, CASES.len(), "{name}");
        let binds = json!({"space": "Lieferanten 1", "relation": "SUPPLIES"});
        let binds: HashMap<String, Value> = serde_json::from_value(binds).unwrap();
        let rows = backend.query(EVIDENCE, binds).await.unwrap();
        assert_eq!(rows.len(), CASES.len(), "{name}");
        for (i, (_, evidence, passage)) in CASES.iter().enumerate() {
            assert_eq!(
                rows[i],
                json!({"chunk": format!("Übersicht {i}"), "trigger": "supplies",
                    "evidence": evidence, "passage": passage}),
                "{name}"
            );
        }

        // The construction code's own spans of the stored text say the same.
        for (i, row) in rows.iter().enumerate() {
            let query = "FOR c IN chunks FILTER c.chunk_id == @id RETURN c.text";
            let id = HashMap::from([("id".to_string(), json!(format!("Übersicht {i}")))]);
            let text = backend.query(query, id).await.unwrap();
            let text = text[0].as_str().unwrap();
            let grounded = ground_chunk("c", text, &space(), &[]);
            let (start, end) = grounded[0].trigger_span;
            assert_eq!(row["evidence"], text[start..end], "{name}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
