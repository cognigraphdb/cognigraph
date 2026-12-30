//! A change to a document gives the same whether it has the vector at hand or
//! leaves it where it is.

use serde_json::json;

use super::*;
use crate::storage_rows::with_vector;
use crate::stored_vector::StoredVector;

fn stored_documents() -> Vec<Value> {
    vec![
        json!({"_key": "k", "n": 1}),
        json!({"_key": "k", "n": 1, "embedding": [1, 2.5]}),
        json!({"_key": "k", "n": 1, "embedding": []}),
        json!({"_key": "k", "n": 1, "embedding": null}),
        json!({"_key": "k", "n": 1, "embedding": "text"}),
    ]
}

fn written_documents() -> Vec<Value> {
    vec![
        json!({"n": 2}),
        json!({}),
        json!({"n": 2, "_vector": {"dimension": 2}}),
        json!({"n": 2, "_vector": {"dimension": 7}}),
        json!({"n": 2, "_vector": null}),
        json!({"n": 2, "embedding": [3]}),
        json!({"n": 2, "embedding": [3], "_vector": {"dimension": 2}}),
        json!({"n": 2, "embedding": null}),
        json!({"n": 2, "embedding": null, "_vector": {"dimension": 2}}),
    ]
}

/// The draft of `doc` that leaves its vector in the store, and that vector.
fn kept(doc: &Value) -> (Draft, Option<StoredVector>) {
    let (doc, vector) = split(doc.clone());
    let draft = Draft {
        doc,
        vector: VectorWrite::Kept,
    };
    (draft, vector.map(StoredVector::pack))
}

/// What the store has after `draft` is written over a document with `vector`.
fn stored(draft: &Draft, vector: Option<&StoredVector>) -> Value {
    match draft.vector {
        VectorWrite::Given => draft.doc.clone(),
        VectorWrite::Kept => with_vector(draft.doc.clone(), vector),
    }
}

/// Checks both ways of `change` against the document it should give.
fn check(before: &Value, change: impl Fn(Draft) -> Draft, expected: &Value) {
    let (kept, vector) = kept(before);
    for draft in [Draft::given(before.clone()), kept] {
        let way = draft.vector;
        let changed = change(draft).stamped("c", "k");
        let mut after = stored(&changed, vector.as_ref());
        let read = changed.into_read();
        assert_eq!(read, split(after.clone()).0, "{way:?}: {before}");
        for field in ["_id", "created_at", "updated_at"] {
            assert!(after.as_object_mut().unwrap().remove(field).is_some());
        }
        assert_eq!(after, *expected, "{way:?}: {before}");
    }
}

#[test]
fn a_merge_changes_the_fields_it_names_and_ignores_a_marker() {
    for before in stored_documents() {
        for patch in written_documents() {
            let mut expected = before.clone();
            let mut fields = patch.clone();
            fields.as_object_mut().unwrap().remove(MARKER);
            merge_json(&mut expected, fields);
            check(&before, |draft| draft.merged(patch.clone()), &expected);
        }
    }
}

#[test]
fn a_replace_keeps_the_vector_when_it_sends_the_marker_back() {
    for before in stored_documents() {
        for doc in written_documents() {
            let mut expected = doc.clone();
            let fields = expected.as_object_mut().unwrap();
            fields.insert("_key".into(), json!("k"));
            let marker = fields.remove(MARKER);
            if marker.is_some()
                && !fields.contains_key(EMBEDDING)
                && let Some(vector) = before.get(EMBEDDING)
            {
                fields.insert(EMBEDDING.into(), vector.clone());
            }
            check(
                &before,
                |draft| Draft::over(Some(&draft), doc.clone()),
                &expected,
            );
        }
    }
}

#[test]
fn a_change_leaves_the_vector_in_the_store_unless_it_names_one() {
    let (draft, _) = kept(&json!({"embedding": [1, 2], "n": 1}));
    let write = |draft: Draft| draft.vector;
    let marker = json!({"dimension": 2});
    assert_eq!(
        write(draft.clone().merged(json!({"n": 2}))),
        VectorWrite::Kept
    );
    let over = |doc| write(Draft::over(Some(&draft), doc));
    assert_eq!(over(json!({MARKER: marker})), VectorWrite::Kept);
    assert_eq!(over(json!({"n": 2})), VectorWrite::Given);
    let named = draft.clone().merged(json!({"embedding": null}));
    assert_eq!(write(named), VectorWrite::Given);
}

#[test]
fn several_changes_in_a_row_give_what_each_one_gives() {
    let before = json!({"_key": "k", "n": 1, "embedding": [1, 2.5]});
    let changes = |draft: Draft| {
        let sent_back = json!({"m": 5, MARKER: {"dimension": 2}});
        let draft = draft.merged(json!({"n": 2})).stamped("c", "k");
        Draft::over(Some(&draft), sent_back).merged(json!({"o": 6}))
    };
    let expected = json!({"_key": "k", "m": 5, "o": 6, "embedding": [1, 2.5]});
    check(&before, changes, &expected);
    let new = |draft: Draft| changes(draft.merged(json!({"embedding": [9]})));
    let expected = json!({"_key": "k", "m": 5, "o": 6, "embedding": [9]});
    check(&before, new, &expected);
}

#[test]
fn a_document_in_the_place_of_none_is_written_whole() {
    let doc = json!({"n": 1, MARKER: {"dimension": 2}});
    assert_eq!(Draft::over(None, doc), Draft::given(json!({"n": 1})));
}
