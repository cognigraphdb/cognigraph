//! What a query may ask of the documents of a filter without wanting one of
//! them, and the answer an index gives.

use serde_json::Value;

use super::IndexLookup;

/// One result over all the documents of a filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Summary {
    /// How many there are.
    Count,
    /// The least value of a field in the order of [`super::value_order`],
    /// which `null` and a missing field are not. Of equal values it is the
    /// one of the document with the first key; without any it is `null`.
    Min(Vec<String>),
    /// The greatest value, under the same rules.
    Max(Vec<String>),
}

/// The value of a [`Summary`], and the index it is known from.
#[derive(Debug, Clone, PartialEq)]
pub struct Summarized {
    pub value: Value,
    pub by: IndexLookup,
}
