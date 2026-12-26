//! The hash index an equality join looks its inner rows up in.

use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::Arc;

use serde_json::Value;

use crate::functions::write_canonical;

use super::depth::check_depth;
use super::{Deadline, ExecutionError};

/// Positions of a site's documents by the value at one attribute path.
///
/// Values meet when their canonical encodings do, which is when `==` holds:
/// numbers by exact value, a missing field as null, arrays and objects by
/// content. Only a hash of the encoding is kept, so a long key costs no more
/// than a short one. Two values whose hashes collide share a bucket; the
/// `FILTER` the lookup came from still runs and tells them apart. The index
/// narrows the candidates, it never decides.
#[derive(Clone)]
pub(super) struct JoinIndex {
    path: Vec<String>,
    hasher: RandomState,
    buckets: HashMap<u64, Vec<usize>>,
}

impl JoinIndex {
    pub fn build(
        docs: &[Arc<Value>],
        path: &[String],
        deadline: &Deadline,
    ) -> Result<Self, ExecutionError> {
        let hasher = RandomState::new();
        let mut buckets: HashMap<u64, Vec<usize>> = HashMap::new();
        let mut encoded = Vec::new();
        let mut ticks = 0u32;
        for (at, doc) in docs.iter().enumerate() {
            deadline.check_every(&mut ticks)?;
            let key = value_at(doc, path);
            // Too deep to read, so it joins nothing. Reading it here would
            // recurse as deep as it goes.
            if check_depth(key).is_err() {
                continue;
            }
            encoded.clear();
            write_canonical(key, &mut encoded);
            buckets
                .entry(hasher.hash_one(&encoded))
                .or_default()
                .push(at);
        }
        Ok(Self {
            path: path.to_vec(),
            hasher,
            buckets,
        })
    }

    pub fn is_on(&self, path: &[String]) -> bool {
        self.path == path
    }

    /// Positions, in document order, of every document whose value may equal
    /// `key`, a value the evaluator has read and so bounded in depth.
    pub fn candidates(&self, key: &Value) -> &[usize] {
        let mut encoded = Vec::new();
        write_canonical(key, &mut encoded);
        self.buckets
            .get(&self.hasher.hash_one(&encoded))
            .map_or(&[], Vec::as_slice)
    }
}

/// The value at `path`; one that is missing reads as null, as it does in an
/// expression.
pub(super) fn value_at<'a>(doc: &'a Value, path: &[String]) -> &'a Value {
    let mut value = doc;
    for part in path {
        match value.get(part) {
            Some(next) => value = next,
            None => return &Value::Null,
        }
    }
    value
}
