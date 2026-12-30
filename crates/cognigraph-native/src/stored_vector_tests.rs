//! Packing is exact, in memory and in the bytes of a store: what goes in
//! comes back out as written, and only an array of numbers each exactly
//! representable as an `f64` is packed.

use serde_json::{Value, json};

use super::*;

/// The value through memory, through bytes, and written as JSON text.
fn round_trip(value: Value) -> StoredVector {
    let stored = StoredVector::pack(value.clone());
    assert_eq!(stored.to_value(), value, "{stored:?}");
    let bytes = stored.to_bytes();
    let read = StoredVector::from_bytes(&bytes).unwrap();
    assert_eq!(read, stored);
    assert_eq!(read.to_value().to_string(), value.to_string());
    let mut text = Vec::new();
    read.write_json(&mut text).unwrap();
    assert_eq!(String::from_utf8(text).unwrap(), value.to_string());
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
    // The sign of a zero is part of the number.
    assert!(values[4].is_sign_negative() && values[3].is_sign_positive());
}

#[test]
fn floats_alone_carry_no_integer_marks() {
    let stored = round_trip(json!([0.25, -1.5]));
    assert!(matches!(
        stored,
        StoredVector::Packed { integers: None, .. }
    ));
    assert_eq!(stored.to_bytes().len(), 1 + 2 * 8);
}

/// Marks come in words of 64, so every length around a full word has to be
/// told from the bytes.
#[test]
fn any_length_comes_back_with_its_marks() {
    for length in (1..=130).chain([191, 192, 193, 768, 1536]) {
        let mut items: Vec<Value> = (0..length).map(|i| json!(f64::from(i) + 0.5)).collect();
        items[length as usize - 1] = json!(-length);
        items[length as usize / 2] = json!(length);
        round_trip(Value::Array(items));
    }
}

#[test]
fn values_that_cannot_be_packed_exactly_are_held_as_written() {
    for value in [
        json!([9007199254740993_u64, 1.0]),
        json!([-9007199254740993_i64]),
        json!([u64::MAX]),
        json!([1.0, "x"]),
        json!([[1.0]]),
        json!([null]),
        json!({"not": "a vector", "b": [1, 2.0]}),
        json!("text with \"quotes\" and ünïcode"),
        json!(""),
        json!(null),
        json!(false),
        json!(1),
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
fn damaged_bytes_are_refused() {
    let floats = StoredVector::pack(json!([0.5, 1.5])).to_bytes();
    let marked = StoredVector::pack(json!([1, 1.5])).to_bytes();
    let text = StoredVector::pack(json!({"a": 1})).to_bytes();
    for (what, bytes) in [
        ("nothing", Vec::new()),
        ("an unknown form", vec![9, 0, 0]),
        ("numbers cut short", floats[..floats.len() - 1].to_vec()),
        (
            "marked numbers cut short",
            marked[..marked.len() - 3].to_vec(),
        ),
        // The length of a word of marks and no number.
        ("marks alone", marked[..9].to_vec()),
        ("text cut short", text[..text.len() - 1].to_vec()),
        ("text that is not UTF-8", vec![text[0], 0xff]),
        (
            "a number that JSON cannot hold",
            [&floats[..1], &f64::NAN.to_le_bytes()].concat(),
        ),
    ] {
        assert!(StoredVector::from_bytes(&bytes).is_err(), "{what}");
    }
}
