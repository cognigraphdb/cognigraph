//! The per-query memory budget.
//!
//! The meter counts the approximate memory of what a query builds: see
//! [`weight`]. It has two counters. `retained` holds what the query keeps: values bound by LET,
//! rows produced by a join, COLLECT and SORT keys, and results. `transient`
//! holds what the expression being evaluated has read so far, and starts
//! again with every top-level expression. A query fails as soon as the two
//! together pass the limit, which is before the next value is copied.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

use super::{Binding, Env, ExecutionError};

/// One JSON value: a scalar, or the fixed part of a string or container.
const VALUE: u64 = 32;
/// The bookkeeping and rounding of one heap allocation.
const ALLOCATION: u64 = 16;
/// One node of an object's field map. A node is allocated whole, however few
/// fields it holds; it has room for eleven and is counted per six.
const OBJECT_NODE: u64 = 640;
const FIELDS_PER_NODE: u64 = 6;
/// One variable of a row: its slot in the row's table and its share of the
/// table, besides the name and the value.
const BINDING: u64 = 160;

/// The most one result of a function may take where no budget applies: enough
/// for any that is meant, and less than ends the process.
pub(super) const UNBUDGETED_RESULT: u64 = 1 << 30;

#[derive(Clone)]
pub(super) struct MemoryMeter {
    max: Option<u64>,
    retained: Arc<AtomicU64>,
    transient: Arc<AtomicU64>,
}

impl MemoryMeter {
    pub fn new(max: Option<u64>) -> Self {
        Self {
            max,
            retained: Arc::new(AtomicU64::new(0)),
            transient: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn enabled(&self) -> bool {
        self.max.is_some()
    }

    /// Start one top-level expression evaluation.
    pub fn begin(&self) {
        if self.max.is_some() {
            self.transient.store(0, Ordering::Relaxed);
        }
    }

    /// Count bytes the current expression is about to copy or has produced.
    pub fn read(&self, bytes: u64) -> Result<(), ExecutionError> {
        let Some(max) = self.max else {
            return Ok(());
        };
        let transient = self
            .transient
            .fetch_add(bytes, Ordering::Relaxed)
            .saturating_add(bytes);
        if self
            .retained
            .load(Ordering::Relaxed)
            .saturating_add(transient)
            > max
        {
            return Err(ExecutionError::MemoryBudgetExceeded(max));
        }
        Ok(())
    }

    /// Count the value an expression is about to copy.
    pub fn read_value(&self, value: &Value) -> Result<(), ExecutionError> {
        match value {
            // Scalars are bounded by the row and expression counts.
            Value::Null | Value::Bool(_) | Value::Number(_) => Ok(()),
            _ if self.max.is_none() => Ok(()),
            _ => self.read(weight(value)),
        }
    }

    /// The error every over-budget path reports.
    pub fn exceeded(&self) -> ExecutionError {
        ExecutionError::MemoryBudgetExceeded(self.max.unwrap_or(u64::MAX))
    }

    /// Bytes the current expression may still produce.
    pub fn remaining(&self) -> u64 {
        match self.max {
            None => u64::MAX,
            Some(max) => max
                .saturating_sub(self.retained.load(Ordering::Relaxed))
                .saturating_sub(self.transient.load(Ordering::Relaxed)),
        }
    }

    /// Count bytes the query keeps.
    pub fn retain(&self, bytes: u64) -> Result<(), ExecutionError> {
        let Some(max) = self.max else {
            return Ok(());
        };
        let retained = self
            .retained
            .fetch_add(bytes, Ordering::Relaxed)
            .saturating_add(bytes);
        if retained > max {
            return Err(ExecutionError::MemoryBudgetExceeded(max));
        }
        Ok(())
    }

    /// Count a value the query keeps. Returns what was counted.
    pub fn retain_value(&self, value: &Value) -> Result<u64, ExecutionError> {
        if self.max.is_none() {
            return Ok(0);
        }
        let bytes = weight(value);
        self.retain(bytes)?;
        Ok(bytes)
    }

    /// Give back bytes that are no longer held.
    pub fn release(&self, bytes: u64) {
        if self.max.is_some() && bytes > 0 {
            self.retained
                .update(Ordering::Relaxed, Ordering::Relaxed, |held| {
                    held.saturating_sub(bytes)
                });
        }
    }

    /// The retained count, to hand back to [`Self::release_to`].
    pub fn mark(&self) -> u64 {
        self.retained.load(Ordering::Relaxed)
    }

    /// Drop everything retained since `mark`: the rows of a finished subquery.
    pub fn release_to(&self, mark: u64) {
        if self.max.is_some() {
            self.retained.store(mark, Ordering::Relaxed);
        }
    }
}

/// Approximate memory of a value, modelled on how the engine holds JSON:
/// 32 bytes per value; a string its length plus 16; an array 16 plus its
/// elements; an object 640 bytes per six fields (rounded up) plus, per field,
/// the key's length, 16, and whatever the value holds beyond its 32 bytes.
/// It is a deterministic estimate, not an allocator measurement.
pub fn weight(value: &Value) -> u64 {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => VALUE,
        Value::String(text) => VALUE + ALLOCATION + text.len() as u64,
        Value::Array(items) if items.is_empty() => VALUE,
        Value::Array(items) => items.iter().fold(VALUE + ALLOCATION, |total, item| {
            total.saturating_add(weight(item))
        }),
        Value::Object(fields) => fields_weight(fields.iter()),
    }
}

/// What `value` adds to the weight of the value that holds it, its own members
/// left out: summed over a value and everything in it, this is its [`weight`].
/// For a value that is counted while it is built.
pub fn own_weight(value: &Value) -> u64 {
    match value {
        Value::Object(fields) => {
            let names: u64 = fields.keys().map(|name| name.len() as u64).sum();
            let count = fields.len() as u64;
            // A node has room for its values, which count themselves.
            VALUE + names + count.div_ceil(FIELDS_PER_NODE) * OBJECT_NODE + count * ALLOCATION
                - count * VALUE
        }
        Value::Array(items) if !items.is_empty() => VALUE + ALLOCATION,
        scalar => weight(scalar),
    }
}

/// The weight of a list with room for `len` elements, whatever they hold.
pub(super) fn list_weight(len: usize) -> u64 {
    (len as u64).saturating_mul(VALUE) + VALUE + ALLOCATION
}

/// The weight of an object that holds `fields`.
fn fields_weight<'a>(fields: impl Iterator<Item = (&'a String, &'a Value)>) -> u64 {
    let (count, held) = fields.fold((0u64, VALUE), |(count, total), (name, item)| {
        let held = total
            .saturating_add(ALLOCATION + name.len() as u64)
            // The value's own 32 bytes are part of the node.
            .saturating_add(weight(item) - VALUE);
        (count + 1, held)
    });
    held.saturating_add(count.div_ceil(FIELDS_PER_NODE) * OBJECT_NODE)
}

/// The weight of `base` once an update has set the fields of `patch` on it,
/// without building that document. A `base` or `patch` that is no object
/// merges nothing. An update may retain its stored identity fields. For a
/// proposed identity change, reserve the larger value since the backend can
/// retain the old identity or accept the patch value.
pub(super) fn merged_weight(base: &Value, patch: &Value) -> u64 {
    match (base, patch) {
        (Value::Object(base), Value::Object(patch)) => fields_weight(
            base.iter()
                .filter(|(name, _)| !patch.contains_key(*name))
                .chain(patch.iter().map(|(name, value)| {
                    let effective = match name.as_str() {
                        "_id" | "_key" => base
                            .get(name)
                            .filter(|stored| weight(stored) > weight(value))
                            .unwrap_or(value),
                        _ => value,
                    };
                    (name, effective)
                })),
        ),
        _ => weight(base),
    }
}

/// Approximate memory of one row: per variable 160 bytes, its name's length
/// plus 16, and whatever the value holds beyond its 32 bytes. A value held by
/// pointer (one shared by every row, or one a join shares between the rows it
/// builds from a row) is held once and counted where it was made, not here. A
/// row with no variables weighs nothing.
pub(super) fn env_weight(env: &Env) -> u64 {
    env.iter().fold(0, |total, (name, binding)| {
        let held = match binding {
            Binding::Owned(value) => weight(value) - VALUE,
            Binding::Shared(_) | Binding::Row(_) => 0,
        };
        total
            .saturating_add(binding_weight(name))
            .saturating_add(held)
    })
}

/// Approximate memory of one variable named `name` whose value is held by
/// pointer: its slot in the row and its name, nothing of the value.
pub(super) fn binding_weight(name: &str) -> u64 {
    BINDING + ALLOCATION + name.len() as u64
}

#[cfg(test)]
#[path = "memory_tests.rs"]
mod tests;
