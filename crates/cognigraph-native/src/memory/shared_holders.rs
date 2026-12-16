//! Values that more than one stored row holds under a unique index.
//!
//! A unique index records one holder per value. A store written before
//! unique indexes over `embedding` read the stored vectors can hold rows
//! that share such a value; opening it records every holder of each shared
//! value here (`stored_rows.rs`). The value stays reserved until its last
//! holder leaves: a holder that leaves hands the entry to one that remains,
//! a holder may rewrite its own value, and no other row may take it.
//!
//! Only the resident maps carry this. The stored entries of those indexes
//! are rebuilt from the rows at every open, so the one a shared value keeps
//! on disk may name any holder, or none once the recorded one has left.

use std::collections::{BTreeSet, HashMap};

use super::NativeState;

/// collection -> index -> value key -> every holder (two or more).
pub(super) type SharedHolders = HashMap<String, HashMap<String, HashMap<String, BTreeSet<String>>>>;

/// Every row that holds `value_key` under `index`: the recorded holder, or
/// all of them when the value is shared.
pub(super) fn holders(
    state: &NativeState,
    collection: &str,
    index: &str,
    value_key: &str,
) -> BTreeSet<String> {
    if let Some(shared) = state
        .shared
        .get(collection)
        .and_then(|per_index| per_index.get(index))
        .and_then(|values| values.get(value_key))
    {
        return shared.clone();
    }
    state
        .unique
        .get(collection)
        .and_then(|per_index| per_index.get(index))
        .and_then(|entries| entries.get(value_key))
        .cloned()
        .into_iter()
        .collect()
}

/// Whether `value_key` under `index` is shared by more than one row.
pub(super) fn is_shared(
    state: &NativeState,
    collection: &str,
    index: &str,
    value_key: &str,
) -> bool {
    state
        .shared
        .get(collection)
        .and_then(|per_index| per_index.get(index))
        .is_some_and(|values| values.contains_key(value_key))
}

/// `key` no longer holds `value_key`: drop it from the shared holders, and
/// when it was the recorded holder hand the entry to one that remains, or
/// free the value when none does.
pub(super) fn release(
    state: &mut NativeState,
    collection: &str,
    index: &str,
    value_key: &str,
    key: &str,
) {
    let mut successor = None;
    if let Some(values) = state
        .shared
        .get_mut(collection)
        .and_then(|per_index| per_index.get_mut(index))
        && let Some(shared) = values.get_mut(value_key)
    {
        shared.remove(key);
        successor = shared.first().cloned();
        if shared.len() < 2 {
            values.remove(value_key);
        }
    }
    if let Some(entries) = state
        .unique
        .get_mut(collection)
        .and_then(|per_index| per_index.get_mut(index))
        && entries.get(value_key).is_some_and(|holder| holder == key)
    {
        match successor {
            Some(next) => {
                entries.insert(value_key.to_string(), next);
            }
            None => {
                entries.remove(value_key);
            }
        }
    }
}
