//! What a caller needs of the documents it visits.

use cognigraph_core::{EMBEDDING, IndexDef, VECTOR_MARKER};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Form {
    /// The document as it was written, with its vector.
    Stored,
    /// The document as reads return it.
    Read,
}

impl Form {
    /// What the entries of `defs` are made from. An index over the vector or
    /// its marker needs the whole document; the others read the same either
    /// way.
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
}

#[cfg(test)]
#[path = "row_form_tests.rs"]
mod tests;
