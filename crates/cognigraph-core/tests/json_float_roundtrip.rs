//! JSON numbers keep their exact double value: parsing the shortest text of
//! a double gives back that double, so a value written and read back prints
//! the same digits.

use serde_json::Value;

const DOUBLES: &str = include_str!("../../../fixtures/doubles.json");

#[test]
fn every_double_parses_back_to_itself() {
    // xorshift64*, fixed seed: about one in ten of these doubles lost its
    // last digit when parsing was not correctly rounded.
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut changed = Vec::new();
    for _ in 0..2_000 {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        let bits = state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11;
        let value = bits as f64 / (1u64 << 53) as f64 * 1000.0;
        let text = serde_json::to_string(&value).unwrap();
        let parsed: f64 = serde_json::from_str(&text).unwrap();
        if parsed.to_bits() != value.to_bits() {
            changed.push(text);
        }
    }
    assert!(
        changed.is_empty(),
        "{} of 2,000 changed, first: {:?}",
        changed.len(),
        &changed[..changed.len().min(5)]
    );
}

#[test]
fn the_fixture_prints_back_byte_for_byte() {
    let parsed: Value = serde_json::from_str(DOUBLES).unwrap();
    assert_eq!(serde_json::to_string(&parsed).unwrap(), DOUBLES.trim());
}
