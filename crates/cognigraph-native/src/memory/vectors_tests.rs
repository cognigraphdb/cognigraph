//! Packing is exact: what goes in comes back out as written, and only an
//! array of numbers each exactly representable as an `f64` is packed.

use serde_json::{Value, json};

use super::*;

fn round_trip(value: Value) -> StoredVector {
    let stored = StoredVector::pack(value.clone());
    assert_eq!(stored.to_value(), value, "{stored:?}");
    stored
}

#[test]
fn floats_and_integers_come_back_as_written() {
    let stored = round_trip(json!([1, 0.5, -2, 0.0, -0.0, 1e-300, 9007199254740992_u64]));
    let StoredVector::Packed { values, integers } = &stored else {
        panic!("not packed: {stored:?}");
    };
    assert_eq!(values.len(), 7);
    assert!(integers.is_some());
    assert_eq!(
        stored.numbers().unwrap().as_ref(),
        &[1.0, 0.5, -2.0, 0.0, -0.0, 1e-300, 9007199254740992.0]
    );
}

#[test]
fn floats_alone_carry_no_integer_marks() {
    let stored = round_trip(json!([0.25, -1.5]));
    assert!(matches!(
        stored,
        StoredVector::Packed { integers: None, .. }
    ));
}

#[test]
fn integer_marks_cover_more_than_one_word() {
    let mut items: Vec<Value> = (0..130).map(|i| json!(f64::from(i) + 0.5)).collect();
    items[64] = json!(64);
    items[129] = json!(-129);
    round_trip(Value::Array(items));
}

#[test]
fn values_that_cannot_be_packed_exactly_are_held_as_written() {
    for value in [
        json!([9007199254740993_u64, 1.0]),
        json!([-9007199254740993_i64]),
        json!([1.0, "x"]),
        json!([[1.0]]),
        json!({"not": "a vector"}),
        json!("text"),
        json!(null),
    ] {
        let stored = round_trip(value.clone());
        assert!(matches!(stored, StoredVector::Other(_)), "{value}");
    }
    // A held array of numbers still scores, as `as_f64` reads it.
    let big = StoredVector::pack(json!([9007199254740993_u64, 1.0]));
    assert_eq!(big.numbers().unwrap().as_ref(), &[9007199254740993.0, 1.0]);
    assert!(StoredVector::pack(json!([1.0, "x"])).numbers().is_none());
}

#[test]
fn an_empty_array_is_packed_and_comes_back_empty() {
    let stored = round_trip(json!([]));
    assert!(matches!(stored, StoredVector::Packed { .. }));
}

#[test]
fn the_tree_holds_no_vector_and_the_whole_document_puts_it_back() {
    let mut state = NativeState::default();
    let doc = json!({"_key": "a", "text": "t", "embedding": [1, 0.5]});
    let held = state.put_resident("c", "a", doc.clone(), true).clone();
    assert_eq!(
        held,
        json!({"_key": "a", "text": "t", "_vector": {"dimension": 2}})
    );
    assert_eq!(state.whole_document("c", "a").unwrap(), doc);

    // Not kept: the tree drops it and no vector is left behind; the marker
    // stays on reads and never reaches the whole document.
    state.put_resident("c", "a", doc.clone(), false);
    assert_eq!(
        state.collections["c"]["a"]["_vector"],
        json!({"dimension": 2})
    );
    assert!(state.vector("c", "a").is_none());
    assert_eq!(
        state.whole_document("c", "a").unwrap(),
        json!({"_key": "a", "text": "t"})
    );

    // A rewrite without one removes the old one.
    state.put_resident("c", "a", doc, true);
    state.put_resident("c", "a", json!({"_key": "a"}), true);
    assert!(state.vector("c", "a").is_none());

    state.put_resident("c", "b", json!({"embedding": [2.0]}), true);
    assert!(state.remove_resident("c", "b"));
    assert!(state.vector("c", "b").is_none());
    assert!(!state.remove_resident("c", "b"));
    state.put_resident("c", "b", json!({"embedding": [2.0]}), true);
    state.forget_vectors("c");
    assert!(state.vector("c", "b").is_none());
}
