//! A stored row as a read returns it: without its vector, whose dimension the
//! read marker gives. The numbers of a vector are most of a row's text and
//! most of the time it takes to parse one, so they are cut out of the text
//! before it is parsed.

use std::sync::LazyLock;

use cognigraph_core::{
    EMBEDDING, IndexDef, Result, VECTOR_MARKER, json_text_len, split_vector, vector_marker,
};
use memchr::{memchr, memchr_iter, memchr2, memmem::Finder};
use serde_json::Value;

use crate::storage::parse_stored;

/// How the start of a vector is stored; [`EMBEDDING`] is the name in it.
const VECTOR: &str = "\"embedding\":[";
static FIND_VECTOR: LazyLock<Finder> = LazyLock::new(|| Finder::new(VECTOR));

/// What a caller needs of the rows it visits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Form {
    /// The row as it is stored, with its vector.
    Stored,
    /// The row as reads return it.
    Read,
}

impl Form {
    /// What the entries of `defs` are made from. An index over the vector or
    /// its marker needs the stored row; the others read the same either way.
    pub(crate) fn for_indexes<'a>(defs: impl IntoIterator<Item = &'a IndexDef>) -> Self {
        let mut fields = defs.into_iter().flat_map(|def| &def.fields);
        let over_vector = fields.any(|field| {
            let first = field.split('.').next();
            first == Some(EMBEDDING) || first == Some(VECTOR_MARKER)
        });
        if over_vector {
            Self::Stored
        } else {
            Self::Read
        }
    }

    /// Parses the row `composite`, whose stored text is `json`.
    pub(crate) fn parse(self, composite: &str, json: &str) -> Result<Value> {
        match self {
            Self::Stored => parse_stored(composite, json),
            Self::Read => Ok(parse_read(composite, json)?.0),
        }
    }
}

/// The row as reads return it, and the length of that as JSON text.
pub(crate) fn parse_read_sized(composite: &str, json: &str) -> Result<(Value, usize)> {
    let (doc, is_as_stored) = parse_read(composite, json)?;
    let size = if is_as_stored {
        json.len()
    } else {
        json_text_len(&doc)
    };
    Ok((doc, size))
}

/// The row as reads return it, and whether it is stored just so.
fn parse_read(composite: &str, json: &str) -> Result<(Value, bool)> {
    let Some((rest, dimension)) = cut_vector(json) else {
        let doc = parse_stored(composite, json)?;
        if doc.get(EMBEDDING).is_none() && doc.get(VECTOR_MARKER).is_none() {
            return Ok((doc, true));
        }
        return Ok((split_vector(doc).0, false));
    };
    let (mut doc, _) = split_vector(parse_stored(composite, &rest)?);
    if dimension > 0
        && let Value::Object(fields) = &mut doc
    {
        fields.insert(VECTOR_MARKER.to_string(), vector_marker(dimension));
    }
    Ok((doc, false))
}

/// The text of a stored row with `null` for its vector, and how many numbers
/// that had. `None` when there is no such text to cut: no vector, or an
/// `embedding` that is not a flat array of numbers. The numbers are not
/// checked further here; a search that ranks the row parses them.
fn cut_vector(json: &str) -> Option<(String, usize)> {
    let text = json.as_bytes();
    let mut from = 0;
    let mut place = Place::default();
    // Further in, the same text can belong to a nested object.
    let start = loop {
        let found = from + FIND_VECTOR.find(&text[from..])?;
        if place.is_field_of_row(text, found) {
            break found + VECTOR.len();
        }
        from = found + 1;
    };
    let end = start + memchr(b']', &text[start..])?;
    let numbers = &text[start..end];
    if !numbers.iter().fold(true, |all, &b| all & in_number(b)) {
        return None;
    }
    let dimension = match numbers {
        [] => 0,
        _ => memchr_iter(b',', numbers).count() + 1,
    };
    let (before, after) = (&json[..start - 1], &json[end + 1..]);
    let mut rest = String::with_capacity(before.len() + 4 + after.len());
    rest.push_str(before);
    rest.push_str("null");
    rest.push_str(after);
    Some((rest, dimension))
}

/// Whether `byte` occurs in a list of JSON numbers. Without branches, so that
/// the compiler can check many bytes at a time.
fn in_number(byte: u8) -> bool {
    byte.is_ascii_digit()
        | (byte == b',')
        | (byte == b'.')
        | (byte == b'-')
        | (byte == b'+')
        | (byte | 0x20 == b'e')
}

/// How far the text of a row was read, and how deep in its objects and lists
/// that is.
#[derive(Default)]
struct Place {
    at: usize,
    depth: usize,
}

impl Place {
    /// Whether a field of the row itself begins at `found`: not one of an object
    /// inside of it, and not text inside of a string. Goes on from the place
    /// before, so that a row with many vectors in its objects is read once and
    /// not once for each.
    fn is_field_of_row(&mut self, text: &[u8], found: usize) -> bool {
        #[cfg(test)]
        let from = self.at;
        while self.at < found {
            self.at += 1;
            match text[self.at - 1] {
                b'{' | b'[' => self.depth += 1,
                b'}' | b']' => self.depth = self.depth.saturating_sub(1),
                b'"' => self.skip_string(text),
                _ => {}
            }
        }
        #[cfg(test)]
        tests::PASSED.set(tests::PASSED.get() + self.at - from);
        // Past it when it is inside of a string.
        self.at == found && self.depth == 1
    }

    fn skip_string(&mut self, text: &[u8]) {
        while let Some(rest) = text.get(self.at..) {
            let Some(next) = memchr2(b'"', b'\\', rest) else {
                self.at = text.len();
                return;
            };
            self.at += next + 1;
            if text[self.at - 1] == b'"' {
                return;
            }
            // The byte after a backslash.
            self.at += 1;
        }
    }
}

#[cfg(test)]
#[path = "row_form_tests.rs"]
mod tests;
