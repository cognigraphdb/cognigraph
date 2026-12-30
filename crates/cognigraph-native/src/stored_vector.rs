//! An `embedding` as memory and the store hold it: one `f64` for each number
//! instead of a JSON value or its text.
//!
//! The packing is exact: a component written as a JSON integer is put back
//! as one, and an `embedding` that is not an array of numbers each exactly
//! representable as an `f64` is held as written.

use std::borrow::Cow;
use std::io::Write;

use cognigraph_core::vector_dimension;
use serde_json::{Number, Value};

/// Integers above this magnitude are not all representable as `f64`.
const EXACT_INTEGER: u64 = 1 << 53;

/// The first byte of a stored vector tells how the rest holds it.
///
/// `FLOATS`: the numbers, eight bytes each, the lowest first.
const FLOATS: u8 = 1;
/// The marks of the whole numbers, in words of eight bytes, then the numbers
/// as in [`FLOATS`].
const MARKED: u8 = 2;
/// Anything else, as JSON text.
const TEXT: u8 = 3;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum StoredVector {
    /// Numbers, one `f64` each; `integers` marks, one bit per component,
    /// those written as JSON integers (absent when there are none).
    Packed {
        values: Box<[f64]>,
        integers: Option<Box<[u64]>>,
    },
    /// Anything else, as written.
    Other(Value),
}

impl StoredVector {
    pub(crate) fn pack(value: Value) -> Self {
        Self::packed(&value).unwrap_or(Self::Other(value))
    }

    /// The numbers of `value` when they can be packed.
    fn packed(value: &Value) -> Option<Self> {
        let items = value.as_array()?;
        let mut values = Vec::with_capacity(items.len());
        let mut integers: Option<Vec<u64>> = None;
        for (position, item) in items.iter().enumerate() {
            let Value::Number(number) = item else {
                return None;
            };
            let component = if let Some(unsigned) = number.as_u64() {
                (unsigned <= EXACT_INTEGER).then_some(unsigned as f64)?
            } else if let Some(signed) = number.as_i64() {
                (signed.unsigned_abs() <= EXACT_INTEGER).then_some(signed as f64)?
            } else {
                number.as_f64()?
            };
            if !number.is_f64() {
                let words = integers.get_or_insert_with(|| vec![0; items.len().div_ceil(64)]);
                words[position / 64] |= 1 << (position % 64);
            }
            values.push(component);
        }
        Some(Self::Packed {
            values: values.into(),
            integers: integers.map(Vec::into_boxed_slice),
        })
    }

    /// The bytes a store keeps of `value`, which is not copied for it.
    pub(crate) fn bytes_of(value: &Value) -> Vec<u8> {
        match Self::packed(value) {
            Some(packed) => packed.to_bytes(),
            None => text_bytes(value),
        }
    }

    pub(crate) fn to_bytes(&self) -> Vec<u8> {
        let (values, integers) = match self {
            Self::Other(value) => return text_bytes(value),
            Self::Packed { values, integers } => (values, integers.as_deref()),
        };
        let marks = integers.unwrap_or_default();
        let mut bytes = Vec::with_capacity(1 + (marks.len() + values.len()) * 8);
        bytes.push(if integers.is_some() { MARKED } else { FLOATS });
        bytes.extend(marks.iter().flat_map(|word| word.to_le_bytes()));
        bytes.extend(values.iter().flat_map(|value| value.to_le_bytes()));
        bytes
    }

    /// Reads what [`Self::to_bytes`] wrote, or says what is wrong with it.
    pub(crate) fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let (&form, rest) = bytes.split_first().ok_or("it is empty")?;
        if form == TEXT {
            let value = serde_json::from_slice(rest).map_err(|error| error.to_string())?;
            return Ok(Self::Other(value));
        }
        let (words, cut) = rest.as_chunks::<8>();
        let marks = match form {
            FLOATS => 0,
            // Each 64 numbers, and what is left after them, have a word.
            MARKED if words.len() % 65 != 1 => words.len().div_ceil(65),
            MARKED => return Err("it is cut short".into()),
            other => return Err(format!("its form {other} is unknown")),
        };
        if !cut.is_empty() {
            return Err("it is cut short".into());
        }
        let (marks, numbers) = words.split_at(marks);
        let values: Box<[f64]> = numbers
            .iter()
            .map(|word| f64::from_le_bytes(*word))
            .collect();
        if !values.iter().all(|value| value.is_finite()) {
            return Err("it holds a number that is not finite".into());
        }
        Ok(Self::Packed {
            values,
            integers: (form == MARKED)
                .then(|| marks.iter().map(|word| u64::from_le_bytes(*word)).collect()),
        })
    }

    /// The value as it was written.
    pub(crate) fn to_value(&self) -> Value {
        match self {
            Self::Other(value) => value.clone(),
            Self::Packed { values, integers } => {
                let numbers = numbers(values, integers.as_deref());
                Value::Array(
                    numbers
                        .map(|n| n.map_or(Value::Null, Value::Number))
                        .collect(),
                )
            }
        }
    }

    /// Appends the value as it was written, as JSON text.
    pub(crate) fn write_json(&self, out: &mut Vec<u8>) -> serde_json::Result<()> {
        match self {
            Self::Other(value) => serde_json::to_writer(out, value),
            Self::Packed { values, integers } => {
                out.push(b'[');
                for (position, number) in numbers(values, integers.as_deref()).enumerate() {
                    if position > 0 {
                        out.push(b',');
                    }
                    match number {
                        Some(number) => write!(out, "{number}").map_err(serde_json::Error::io)?,
                        None => out.extend_from_slice(b"null"),
                    }
                }
                out.push(b']');
                Ok(())
            }
        }
    }

    /// How many numbers it has, when it is a vector of a read marker.
    pub(crate) fn dimension(&self) -> Option<usize> {
        match self {
            Self::Packed { values, .. } => (!values.is_empty()).then_some(values.len()),
            Self::Other(value) => vector_dimension(value),
        }
    }

    /// The components a search scores, when every one is a number.
    pub(crate) fn numbers(&self) -> Option<Cow<'_, [f64]>> {
        match self {
            Self::Packed { values, .. } => Some(Cow::Borrowed(values)),
            Self::Other(value) => value
                .as_array()?
                .iter()
                .map(Value::as_f64)
                .collect::<Option<Vec<_>>>()
                .map(Cow::Owned),
        }
    }
}

fn text_bytes(value: &Value) -> Vec<u8> {
    let mut bytes = vec![TEXT];
    serde_json::to_writer(&mut bytes, value).expect("a JSON value is written to memory");
    bytes
}

/// The JSON numbers of a packed vector, in order.
fn numbers<'a>(
    values: &'a [f64],
    integers: Option<&'a [u64]>,
) -> impl Iterator<Item = Option<Number>> + 'a {
    values
        .iter()
        .enumerate()
        .map(move |(position, &component)| {
            let integer =
                integers.is_some_and(|words| words[position / 64] & (1 << (position % 64)) != 0);
            if !integer {
                Number::from_f64(component)
            } else if component < 0.0 {
                Some(Number::from(component as i64))
            } else {
                Some(Number::from(component as u64))
            }
        })
}

#[cfg(test)]
#[path = "stored_vector_tests.rs"]
mod tests;
