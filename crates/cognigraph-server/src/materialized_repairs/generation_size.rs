//! Generation size.

use super::*;

pub(super) fn require_canonical_generation_byte_bound(bytes: u64) -> Result<(), CogniGraphError> {
    if bytes > MAX_M26_CANONICAL_GENERATION_BYTES as u64 {
        return Err(capacity(format!(
            "M26 canonical generation has {bytes} bytes, exceeding {MAX_M26_CANONICAL_GENERATION_BYTES}"
        )));
    }
    Ok(())
}
pub(super) fn stabilize_generation_record_size(
    record: &mut SemanticRepairGenerationRecord,
) -> Result<(), CogniGraphError> {
    // A digest always has the same length, so the record's canonical length
    // changes only with the digits of its own byte count: one measurement
    // gives every other length.
    record.semantic_repair_generation_digest = format!("sha256:{}", "0".repeat(64));
    let measured = canonical_json_bytes(record)?.len() as u64;
    let base = measured - decimal_digits(record.canonical_record_bytes);
    let bytes = settle_byte_length(base, record.canonical_record_bytes).ok_or_else(|| {
        conflict("M26 canonical generation byte-length binding did not stabilize")
    })?;
    record.canonical_record_bytes = bytes;
    record.semantic_repair_generation_digest =
        record_digest(record, "semantic_repair_generation_digest")?;
    require_canonical_generation_byte_bound(bytes)
}

/// The byte count a record settles on when it is measured and rewritten up
/// to eight times from `start`: `base` is its canonical length without the
/// digits of the count itself.
pub(super) fn settle_byte_length(base: u64, start: u64) -> Option<u64> {
    let mut current = start;
    for _ in 0..8 {
        let length = base + decimal_digits(current);
        if length == current {
            return Some(current);
        }
        current = length;
    }
    None
}

pub(super) fn decimal_digits(value: u64) -> u64 {
    u64::from(value.checked_ilog10().unwrap_or(0)) + 1
}

#[cfg(test)]
#[path = "generation_size_tests.rs"]
mod tests;
