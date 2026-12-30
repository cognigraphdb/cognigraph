//! A document's two rows give the document back, in every way that they are
//! read.

use cognigraph_core::split_vector;
use redb::{Database, ReadableDatabase, backends::InMemoryBackend};
use serde_json::json;

use super::*;

/// Documents with an `embedding` that a marker stands for.
pub(crate) fn marked() -> Vec<Value> {
    vec![
        json!({"_key": "a", "embedding": [0.5, -1.25, 3], "zone": 1}),
        json!({"embedding": [1]}),
        json!({"_key": "far", "embedding": [1e-300, f64::MAX, -0.0, u64::MAX, i64::MIN]}),
        // The marker of a read that was written back.
        json!({"_vector": {"dimension": 99}, "embedding": [1, 2]}),
        // Fields before, between and after the places of the two.
        json!({"A": 1, "_a": 2, "_z": 3, "a": 4, "embeddinf": 5, "embedding": [1], "f": 6}),
        json!({"embedding": [1], "f": 6}),
        json!({"_a": 1, "embedding": [1]}),
        // The same names further in, and in strings.
        json!({"a": {"embedding": [7], "_vector": {"dimension": 1}}, "embedding": [1, 2]}),
        json!({"a": "\"embedding\":[1],\"_vector\":{}", "embedding": [1, 2], "\"embedding": 1}),
        json!({"a": "żółć 🦀 \u{0} \n", "embedding": [1, 2], "ż": "ó"}),
    ]
}

/// Documents with none, or with one that no search can score.
pub(crate) fn unmarked() -> Vec<Value> {
    vec![
        json!({"_key": "none", "n": 1}),
        json!({"_key": "marker", "_vector": {"dimension": 4}}),
        json!({"_vector": 1}),
        json!({"embedding": []}),
        json!({"embedding": null, "z": 1}),
        json!({"embedding": "text"}),
        json!({"embedding": {"embedding": [1, 2]}}),
        json!({"embedding": [null, 1]}),
        json!({"embedding": [[1, 2], [3]]}),
        json!({"nested": {"embedding": [1, 2], "_vector": {"dimension": 2}}}),
        json!({}),
        json!([1, 2]),
        json!("\"_vector\":"),
    ]
}

fn database() -> Database {
    Database::builder()
        .create_with_backend(InMemoryBackend::new())
        .unwrap()
}

fn write(db: &Database, change: impl FnOnce(&mut DocumentTables<'_>)) {
    let txn = db.begin_write().unwrap();
    change(&mut DocumentTables::open(&txn).unwrap());
    txn.commit().unwrap();
}

/// The text of each document and the bytes of each vector, by their keys.
pub(crate) type Rows = (Vec<(String, String)>, Vec<(String, Vec<u8>)>);

pub(crate) fn rows(db: &Database) -> Rows {
    let txn = db.begin_read().unwrap();
    let documents = txn.open_table(DOCUMENTS).unwrap();
    let vectors = txn.open_table(VECTORS).unwrap();
    let text = documents.iter().unwrap().map(|row| {
        let (key, text) = row.unwrap();
        (key.value().to_string(), text.value().to_string())
    });
    let bytes = vectors.iter().unwrap().map(|row| {
        let (key, bytes) = row.unwrap();
        (key.value().to_string(), bytes.value().to_vec())
    });
    (text.collect(), bytes.collect())
}

/// The document without a marker that a caller wrote.
fn stored(mut doc: Value) -> Value {
    if let Value::Object(fields) = &mut doc {
        fields.remove(VECTOR_MARKER);
    }
    doc
}

#[test]
fn a_document_is_stored_as_it_is_read_and_its_vector_apart() {
    for doc in marked().into_iter().chain(unmarked()) {
        let db = database();
        write(&db, |tables| {
            tables.put("c\0k", &doc, VectorWrite::Given).unwrap()
        });
        let (documents, vectors) = rows(&db);
        let (read, vector) = split_vector(doc.clone());
        assert_eq!(documents[0].1, read.to_string(), "{doc}");
        assert_eq!(vectors.len(), usize::from(vector.is_some()), "{doc}");

        let bytes = vectors.first().map(|(_, bytes)| bytes.as_slice());
        let expected = stored(doc.clone());
        assert_eq!(whole("c\0k", &documents[0].1, bytes).unwrap(), expected);
        let mut text = b"before ".to_vec();
        write_whole(&mut text, "c\0k", &documents[0].1, bytes).unwrap();
        assert_eq!(
            String::from_utf8(text).unwrap(),
            format!("before {expected}")
        );
    }
}

#[test]
fn a_write_that_keeps_the_vector_leaves_its_row_alone() {
    let db = database();
    let doc = json!({"n": 1, "embedding": [1, 2.5]});
    write(&db, |tables| {
        tables.put("c\0k", &doc, VectorWrite::Given).unwrap()
    });
    let before = rows(&db).1;
    let read = json!({"n": 2, "_vector": {"dimension": 2}});
    write(&db, |tables| {
        tables.put("c\0k", &read, VectorWrite::Kept).unwrap()
    });
    assert_eq!(rows(&db), (vec![("c\0k".into(), read.to_string())], before));
}

#[test]
fn a_write_without_a_vector_removes_the_stored_one() {
    let db = database();
    let with = json!({"embedding": [1, 2.5]});
    write(&db, |tables| {
        tables.put("c\0k", &with, VectorWrite::Given).unwrap()
    });
    let without = json!({"n": 2});
    write(&db, |tables| {
        tables.put("c\0k", &without, VectorWrite::Given).unwrap()
    });
    assert_eq!(
        rows(&db),
        (vec![("c\0k".into(), without.to_string())], vec![])
    );
}

#[test]
fn both_rows_go_with_a_document_and_with_its_collection() {
    let db = database();
    let doc = json!({"embedding": [1]});
    let keys = ["a\0x", "ab\0x", "ab\0y", "ab\u{1}\0x", "abc\0x", "b\0x"];
    write(&db, |tables| {
        for key in keys {
            tables.put(key, &doc, VectorWrite::Given).unwrap();
        }
        tables.remove("a\0x").unwrap();
        tables.remove("a\0absent").unwrap();
        tables.remove_collection("ab").unwrap();
    });
    let (documents, vectors) = rows(&db);
    let left: Vec<_> = documents.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(left, ["ab\u{1}\0x", "abc\0x", "b\0x"]);
    assert_eq!(left, vectors.iter().map(|(key, _)| key).collect::<Vec<_>>());
}

/// A walk meets documents without a vector, and vectors that are passed over:
/// of other collections, of documents it leaves out and of none.
#[test]
fn a_walk_finds_the_vector_of_each_document_it_asks_for() {
    let db = database();
    let vector = |n: u8| [2, n];
    write(&db, |tables| {
        for (n, key) in ["a\0z", "b\0a", "b\0c", "b\0d", "b\0f", "c\0a"]
            .iter()
            .enumerate()
        {
            tables.put_vector(key, &vector(n as u8)).unwrap();
        }
    });
    let txn = db.begin_read().unwrap();
    let asked = ["b\0", "b\0a", "b\0b", "b\0d", "b\0e", "b\0g"];
    let expected = [None, Some(1), None, Some(3), None, None];
    for collection in [Some("b"), None] {
        let mut vectors = Vectors::open(&txn, collection).unwrap();
        for (key, expected) in asked.iter().zip(expected) {
            let found = vectors.of(key).unwrap();
            let found = found.as_ref().map(|bytes| bytes.value().to_vec());
            assert_eq!(found, expected.map(|n| vector(n).to_vec()), "{key:?}");
        }
        let after = vectors.of("c\0a").unwrap().is_some();
        assert_eq!(
            after,
            collection.is_none(),
            "the walk ends with its collection"
        );
    }
}

/// Such rows are not of one write: one of them is damaged, or not written.
#[test]
fn a_vector_that_is_not_the_one_its_document_tells_of_is_an_error() {
    let three = json!([1, 2.5, 3]);
    let rows = [
        (r#"{"_vector":{"dimension":2}}"#, three.clone()),
        (r#"{"_vector":{"dimension":4}}"#, three.clone()),
        (r#"{"_vector":{"dimension":"3"}}"#, three.clone()),
        (r#"{"_vector":3}"#, three.clone()),
        (r#"{"n":1}"#, three.clone()),
        (r#"{"_vector":{"dimension":3}}"#, json!([])),
        (r#"{"_vector":{"dimension":3}}"#, json!("text")),
        (r#"{"_vector":{"dimension":3}}"#, json!([1, 2, null])),
        (r#"{"_vector":{"dimension":3}}"#, json!([1, 2, 3, u64::MAX])),
    ];
    for (text, vector) in rows {
        let bytes = StoredVector::bytes_of(&vector);
        let read = whole("c\0k", text, Some(&bytes)).unwrap_err().to_string();
        let mut out = Vec::new();
        let export = write_whole(&mut out, "c\0k", text, Some(&bytes)).unwrap_err();
        assert_eq!(read, export.to_string());
        assert!(read.contains("stored document `c/k`"), "{text}: {read}");
        assert!(read.contains("numbers"), "{text}: {read}");
    }
}

#[test]
fn a_missing_or_damaged_vector_is_an_error_that_names_the_document() {
    let text = r#"{"_vector":{"dimension":1},"n":1}"#;
    let mut good = Vec::new();
    write_whole(
        &mut good,
        "c\0k",
        text,
        Some(&StoredVector::bytes_of(&json!([1]))),
    )
    .unwrap();
    for bytes in [None, Some(&[][..]), Some(&[9][..]), Some(&[1, 0][..])] {
        let read = whole("c\0k", text, bytes).unwrap_err();
        let export = write_whole(&mut Vec::new(), "c\0k", text, bytes).unwrap_err();
        for error in [read.to_string(), export.to_string()] {
            assert!(error.contains("stored document `c/k`"), "{error}");
            assert!(error.contains("vector"), "{error}");
        }
    }
}
