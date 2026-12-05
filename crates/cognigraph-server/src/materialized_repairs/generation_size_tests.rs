use serde::Serialize;

use super::*;

/// A record whose canonical length is set by its padding.
#[derive(Serialize)]
struct Padded {
    padding: String,
    canonical_record_bytes: u64,
    digest: String,
}

/// The rounds the byte count went through before: measure, set, repeat.
fn measured_rounds(padding: usize, start: u64) -> Option<u64> {
    let mut record = Padded {
        padding: "x".repeat(padding),
        canonical_record_bytes: start,
        digest: format!("sha256:{}", "0".repeat(64)),
    };
    for _ in 0..8 {
        let bytes = canonical_json_bytes(&record).unwrap().len() as u64;
        if bytes == record.canonical_record_bytes {
            return Some(bytes);
        }
        record.canonical_record_bytes = bytes;
    }
    None
}

#[test]
fn the_settled_length_is_the_one_the_rounds_reach() {
    let empty = Padded {
        padding: String::new(),
        canonical_record_bytes: 0,
        digest: format!("sha256:{}", "0".repeat(64)),
    };
    let overhead = canonical_json_bytes(&empty).unwrap().len() as u64 - 1;
    // Around every digit boundary up to five digits, including the paddings
    // where two byte counts are both self-consistent.
    for boundary in [10_u64, 100, 1_000, 10_000, 100_000] {
        for target in boundary.saturating_sub(12)..boundary + 12 {
            let Some(padding) = target.checked_sub(overhead + 8) else {
                continue;
            };
            for start in [0, 7, target, boundary - 1, boundary] {
                let base = overhead + padding;
                assert_eq!(
                    settle_byte_length(base, start),
                    measured_rounds(padding as usize, start),
                    "padding {padding}, starting at {start}"
                );
            }
        }
    }
}

#[test]
fn digits_are_counted_in_decimal() {
    for (value, digits) in [(0, 1), (9, 1), (10, 2), (99, 2), (100, 3), (u64::MAX, 20)] {
        assert_eq!(decimal_digits(value), digits, "{value}");
    }
}
